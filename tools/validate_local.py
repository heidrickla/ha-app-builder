"""Local stand-in for the checks CI runs, and the cross-file checks nothing else makes.

hassfest and the HACS action approximate what they can without a network; this
adds what neither checks: the quality scale against the current rule list, the
translations against the config flow and the code that raises, the versions
against each other, and the shipped tree against "running code only".

    python tools/validate_local.py            # every gate, exit 1 on a failure
    python tools/validate_local.py --release  # also requires the documentation sections

The documentation sections (README.md and docs/guide.md) are checked only with
--release, because they are written before a release, not before each commit.

It reads the package as text and syntax trees and imports nothing from Home
Assistant, so it runs on a bare workstation and under 3.12 as well as 3.14.
"""

from __future__ import annotations

import ast
import json
import re
import struct
import sys
import tomllib
import urllib.parse
from pathlib import Path
from typing import Any

import yaml

ROOT = Path(__file__).resolve().parent.parent
DOMAIN = "app_builder"
PKG = ROOT / "custom_components" / DOMAIN

# The current integration quality scale: 54 rules. Read 2026-10-26 from
# core 2026.10.4 script/hassfest/quality_scale.py ALL_RULES and from
# developers.home-assistant.io/docs/core/integration-quality-scale/. Pinned here
# so a quality_scale.yaml that omits a rule fails instead of reading complete.
ALL_RULES = {
    # Bronze
    "action-setup",
    "appropriate-polling",
    "brands",
    "common-modules",
    "config-flow",
    "config-flow-test-coverage",
    "dependency-transparency",
    "docs-actions",
    "docs-conditions",
    "docs-high-level-description",
    "docs-installation-instructions",
    "docs-removal-instructions",
    "docs-triggers",
    "entity-event-setup",
    "entity-unique-id",
    "has-entity-name",
    "runtime-data",
    "test-before-configure",
    "test-before-setup",
    "unique-config-entry",
    # Silver
    "action-exceptions",
    "config-entry-unloading",
    "docs-configuration-parameters",
    "docs-installation-parameters",
    "entity-unavailable",
    "integration-owner",
    "log-when-unavailable",
    "parallel-updates",
    "reauthentication-flow",
    "test-coverage",
    # Gold
    "devices",
    "diagnostics",
    "discovery",
    "discovery-update-info",
    "docs-data-update",
    "docs-examples",
    "docs-known-limitations",
    "docs-supported-devices",
    "docs-supported-functions",
    "docs-troubleshooting",
    "docs-use-cases",
    "dynamic-devices",
    "entity-category",
    "entity-device-class",
    "entity-disabled-by-default",
    "entity-translations",
    "exception-translations",
    "icon-translations",
    "reconfiguration-flow",
    "repair-issues",
    "stale-devices",
    # Platinum
    "async-dependency",
    "inject-websession",
    "strict-typing",
}

REQUIRED_MANIFEST = (
    "domain",
    "name",
    "codeowners",
    "documentation",
    "integration_type",
    "iot_class",
    "issue_tracker",
    "version",
)
VALID_IOT_CLASS = {
    "assumed_state",
    "calculated",
    "cloud_polling",
    "cloud_push",
    "local_polling",
    "local_push",
}
# A key hassfest of Home Assistant 2026.10 refuses (ha-hacs.md, Marketplace rules).
FORBIDDEN_MANIFEST = ("quality_scale", "categories")

# Running code only: nothing else is allowed under custom_components/app_builder.
ALLOWED_SUFFIXES = {".py", ".json", ".yaml", ".png", ".js", ".css", ".html", ".svg"}
IGNORED_PARTS = {"__pycache__"}

# Sections of README.md and docs/guide.md that back the quality scale's documentation
# rules; heading regex per rule. Checked only with --release.
DOC_FILES = ("README.md", "docs/guide.md")
DOC_SECTIONS = {
    "docs-installation-instructions": r"install",
    "docs-removal-instructions": r"remov",
    "docs-installation-parameters": r"configuration",
    "docs-known-limitations": r"known limitations",
    "docs-troubleshooting": r"troubleshooting",
    "docs-use-cases": r"use cases|what people build|examples",
}

# A published tree names no machine of the person who wrote it.
PRIVATE_ADDRESS = re.compile(
    r"(?<![\d.])(?:10\.\d{1,3}|192\.168|172\.(?:1[6-9]|2\d|3[01]))\.\d{1,3}\.\d{1,3}(?![\d.])"
)

failures: list[str] = []
notes: list[str] = []


def check(condition: bool, message: str) -> None:
    if not condition:
        failures.append(message)


def read_json(path: Path) -> Any:
    return json.loads(path.read_text(encoding="utf-8"))


def package_files() -> list[Path]:
    return sorted(
        p
        for p in PKG.rglob("*")
        if p.is_file() and not IGNORED_PARTS.intersection(p.relative_to(PKG).parts)
    )


def constants(path: Path) -> dict[str, str]:
    """Module-level NAME = "text" assignments, including annotated ones."""
    found: dict[str, str] = {}
    for node in ast.parse(path.read_text(encoding="utf-8")).body:
        target, value = None, None
        if isinstance(node, ast.Assign) and len(node.targets) == 1:
            target, value = node.targets[0], node.value
        elif isinstance(node, ast.AnnAssign):
            target, value = node.target, node.value
        if (
            isinstance(target, ast.Name)
            and isinstance(value, ast.Constant)
            and isinstance(value.value, str)
        ):
            found[target.id] = value.value
    return found


def string_of(node: ast.AST, names: dict[str, str]) -> str | None:
    if isinstance(node, ast.Constant) and isinstance(node.value, str):
        return node.value
    if isinstance(node, ast.Name):
        return names.get(node.id)
    return None


def call_name(node: ast.Call) -> str:
    func = node.func
    if isinstance(func, ast.Attribute):
        return func.attr
    if isinstance(func, ast.Name):
        return func.id
    return ""


def check_manifest() -> dict[str, Any]:
    manifest = read_json(PKG / "manifest.json")
    for key in REQUIRED_MANIFEST:
        check(bool(manifest.get(key)), f"manifest.json: missing {key}")
    check(manifest.get("domain") == DOMAIN, "manifest.json: domain is not app_builder")
    for key in FORBIDDEN_MANIFEST:
        check(key not in manifest, f"manifest.json: must not carry {key}")
    check(
        manifest.get("iot_class") in VALID_IOT_CLASS,
        f"manifest.json: iot_class {manifest.get('iot_class')!r} is not valid",
    )
    check(manifest.get("requirements") == [], "manifest.json: requirements must be []")
    check(
        manifest.get("config_flow") is True, "manifest.json: config_flow must be true"
    )
    check(
        all(str(c).startswith("@") for c in manifest.get("codeowners", [])),
        "manifest.json: codeowners must be @names",
    )
    for key in ("documentation", "issue_tracker"):
        url = urllib.parse.urlsplit(str(manifest.get(key, "")))
        check(
            url.scheme == "https" and bool(url.hostname),
            f"manifest.json: {key} must be an https URL",
        )
    check(
        re.fullmatch(r"\d+\.\d+\.\d+", str(manifest.get("version", ""))) is not None,
        "manifest.json: version must be x.y.z",
    )
    keys = list(manifest)
    check(
        keys[:2] == ["domain", "name"] and keys[2:] == sorted(keys[2:]),
        "manifest.json: keys must be domain, name, then alphabetical",
    )
    return manifest  # type: ignore[no-any-return]


def check_versions(manifest: dict[str, Any]) -> None:
    version = manifest.get("version")
    const = constants(PKG / "const.py").get("INTEGRATION_VERSION")
    check(
        const == version, f"const.INTEGRATION_VERSION {const!r} != manifest {version!r}"
    )
    pyproject = (ROOT / "pyproject.toml").read_text(encoding="utf-8")
    match = re.search(r'^version = "([^"]+)"', pyproject, re.MULTILINE)
    check(
        match is not None and match.group(1) == version,
        "pyproject.toml version differs from the manifest",
    )
    # The add-on: config.yaml, the three binaries the image ships, and the agents
    # crate, whose version the builder's MCP server reports to the agent.
    addon = ROOT / "addon"
    config = yaml.safe_load((addon / "config.yaml").read_text(encoding="utf-8"))
    workspace = tomllib.loads((addon / "Cargo.toml").read_text(encoding="utf-8"))
    cargo_version = workspace.get("workspace", {}).get("package", {}).get("version")
    check(
        str(config.get("version")) == cargo_version,
        f"addon/config.yaml version {config.get('version')!r} != addon/Cargo.toml {cargo_version!r}",
    )
    for crate in ("builder", "warden", "broker", "agents"):
        package = tomllib.loads(
            (addon / "crates" / crate / "Cargo.toml").read_text(encoding="utf-8")
        )["package"]
        check(
            package.get("version") == {"workspace": True},
            f"addon/crates/{crate} must take the add-on version from the workspace",
        )
    mcp = (addon / "crates" / "agents" / "src" / "mcp.rs").read_text(encoding="utf-8")
    handler = re.search(r"#\[tool_handler\(([^)]*)\)\]", mcp)
    check(
        handler is not None and "version" not in handler.group(1),
        "addon/crates/agents/src/mcp.rs: tool_handler must not name a version; rmcp then reports the crate's",
    )


def check_hacs() -> None:
    hacs = read_json(ROOT / "hacs.json")
    check(bool(hacs.get("name")), "hacs.json: name is required")
    check(
        re.fullmatch(r"\d{4}\.\d+\.\d+", str(hacs.get("homeassistant", "")))
        is not None,
        "hacs.json: homeassistant must be a Home Assistant version",
    )


def check_quality_scale(manifest: dict[str, Any]) -> None:
    rules = yaml.safe_load((PKG / "quality_scale.yaml").read_text(encoding="utf-8"))[
        "rules"
    ]
    check(
        not set(rules) - ALL_RULES,
        f"quality_scale: unknown {sorted(set(rules) - ALL_RULES)}",
    )
    check(
        not ALL_RULES - set(rules),
        f"quality_scale: missing {sorted(ALL_RULES - set(rules))}",
    )
    for name, value in rules.items():
        status = value if isinstance(value, str) else value.get("status")
        comment = (
            "" if isinstance(value, str) else str(value.get("comment", "")).strip()
        )
        check(status in {"done", "exempt"}, f"quality_scale: {name} is {status!r}")
        if status == "exempt":
            check(bool(comment), f"quality_scale: {name} is exempt with no reason")
    check(
        "quality_scale" not in manifest,
        "manifest.json: a custom integration does not claim a tier",
    )
    notes.append(f"quality scale: {len(rules)} of {len(ALL_RULES)} rules, none todo")


def _schema_fields(fn: ast.AST, names: dict[str, str]) -> tuple[set[str], set[str]]:
    """Fields and section names a function's schema dicts declare."""
    plain: set[str] = set()
    sections: set[str] = set()
    for node in ast.walk(fn):
        if not isinstance(node, ast.Dict):
            continue
        for key, value in zip(node.keys, node.values, strict=True):
            if not (
                isinstance(key, ast.Call)
                and call_name(key) in {"Optional", "Required"}
                and key.args
            ):
                continue
            field = string_of(key.args[0], names)
            if not field:
                continue
            if isinstance(value, ast.Call) and call_name(value) == "section":
                sections.add(field)
            else:
                plain.add(field)
    return plain, sections


def flow_facts() -> dict[str, Any]:
    """Step ids, abort reasons, error keys and schema fields in config_flow.py.

    `step_fields` maps each step id to the fields and sections its step method
    shows, through the helpers it calls.
    """
    path = PKG / "config_flow.py"
    names = {**constants(PKG / "const.py"), **constants(path)}
    tree = ast.parse(path.read_text(encoding="utf-8"))
    funcs = {
        node.name: node
        for node in ast.walk(tree)
        if isinstance(node, ast.FunctionDef | ast.AsyncFunctionDef)
    }
    params = {
        name: [a.arg for a in fn.args.args if a.arg != "self"]
        for name, fn in funcs.items()
    }
    facts: dict[str, Any] = {
        "steps": set(),
        "aborts": set(),
        "errors": set(),
        "fields": set(),
        "step_fields": {},
    }
    for node in ast.walk(tree):
        if isinstance(node, ast.Call):
            name = call_name(node)
            for kw in node.keywords:
                value = string_of(kw.value, names)
                if value is None:
                    continue
                if kw.arg == "step_id":
                    facts["steps"].add(value)
                elif kw.arg == "reason" or kw.arg == "error":
                    facts["aborts"].add(value)
            # A step id passed by position to a helper whose parameter is step_id.
            for param, arg in zip(params.get(name, []), node.args, strict=False):
                if param == "step_id" and (value := string_of(arg, names)):
                    facts["steps"].add(value)
            if name == "_abort_if_unique_id_configured":
                facts["aborts"].add("already_configured")
            if name == "_abort_if_unique_id_mismatch":
                facts["aborts"].add("unique_id_mismatch")
            if name == "async_update_reload_and_abort" and not any(
                kw.arg == "reason" for kw in node.keywords
            ):
                facts["aborts"].add("reconfigure_successful")
            if name in {"Optional", "Required"} and node.args:
                field = string_of(node.args[0], names)
                if field:
                    facts["fields"].add(field)
        if isinstance(node, ast.Assign):
            for target in node.targets:
                if isinstance(target, ast.Subscript) and (
                    value := string_of(node.value, names)
                ):
                    facts["errors"].add(value)
    # Error dicts written as literals: every key is "base" or a field.
    error_keys = {"base"} | facts["fields"]
    for node in ast.walk(tree):
        if isinstance(node, ast.Dict) and node.keys:
            keys = [string_of(k, names) if k is not None else None for k in node.keys]
            values = [string_of(v, names) for v in node.values]
            if all(k in error_keys for k in keys) and all(values):
                facts["errors"].update(v for v in values if v)

    def reach(name: str) -> set[str]:
        seen: set[str] = set()
        todo = [name]
        while todo:
            current = todo.pop()
            if current in seen or current not in funcs:
                continue
            seen.add(current)
            todo.extend(
                call_name(n)
                for n in ast.walk(funcs[current])
                if isinstance(n, ast.Call)
            )
        return seen

    for name in funcs:
        if not name.startswith("async_step_"):
            continue
        plain: set[str] = set()
        sections: set[str] = set()
        for fn in reach(name):
            more_plain, more_sections = _schema_fields(funcs[fn], names)
            plain |= more_plain
            sections |= more_sections
        facts["step_fields"][name.removeprefix("async_step_")] = (
            plain - sections,
            sections,
        )
    return facts


def check_translations(manifest: dict[str, Any]) -> None:
    check(
        not (PKG / "strings.json").exists(),
        "strings.json must not ship; use translations/en.json",
    )
    path = PKG / "translations" / "en.json"
    check(path.exists(), "translations/en.json is missing")
    if not path.exists():
        return
    text = path.read_text(encoding="utf-8")
    check(
        "[%key:" not in text,
        "en.json holds a [%key:...%] reference; custom integrations ship literal text",
    )
    en = json.loads(text)
    config = en.get("config", {})
    facts = flow_facts()

    steps = config.get("step", {})
    for step in sorted(facts["steps"]):
        check(step in steps, f"en.json: config.step.{step} is missing")
        block = steps.get(step, {})
        check(bool(block.get("title")), f"en.json: config.step.{step}.title is missing")
        check(
            bool(block.get("description")),
            f"en.json: config.step.{step}.description is missing",
        )
    for step in sorted(set(steps) - facts["steps"]):
        check(False, f"en.json: config.step.{step} has no step in config_flow.py")
    for step in sorted(facts["steps"]):
        block = steps.get(step, {})
        plain, sections = facts["step_fields"].get(step, (set(), set()))
        shown = block.get("sections", {})
        for name in sorted(sections):
            check(
                bool(shown.get(name, {}).get("name")),
                f"en.json: config.step.{step}.sections.{name}.name is missing",
            )
        blocks = [block, *(shown.get(name, {}) for name in sections)]
        for field in sorted(plain):
            check(
                any(field in b.get("data", {}) for b in blocks),
                f"en.json: config.step.{step}.data.{field} is missing",
            )
            check(
                any(field in b.get("data_description", {}) for b in blocks),
                f"en.json: config.step.{step}.data_description.{field} is missing",
            )
    for step in ("user", "reconfigure"):
        check(
            bool(facts["step_fields"].get(step, (set(), set()))[0]),
            f"config_flow.py: the {step} step shows no field this check can see",
        )

    aborts = set(facts["aborts"])
    if manifest.get("single_config_entry"):
        aborts.add("single_instance_allowed")
    check(
        aborts <= set(config.get("abort", {})),
        f"en.json: config.abort lacks {sorted(aborts - set(config.get('abort', {})))}",
    )
    check(
        facts["errors"] <= set(config.get("error", {})),
        f"en.json: config.error lacks {sorted(facts['errors'] - set(config.get('error', {})))}",
    )
    for key in sorted(set(config.get("error", {})) - facts["errors"]):
        check(False, f"en.json: config.error.{key} is never raised")

    exceptions, issues = check_translation_keys()
    declared = set(en.get("exceptions", {}))
    check(
        exceptions <= declared,
        f"en.json: exceptions lacks {sorted(exceptions - declared)}",
    )
    check(
        declared <= exceptions,
        f"en.json: exceptions {sorted(declared - exceptions)} are never raised",
    )
    for key in sorted(issues):
        check(key in en.get("issues", {}), f"en.json: issues.{key} is missing")
    for key, issue in en.get("issues", {}).items():
        check(bool(issue.get("title")), f"en.json: issues.{key}.title is missing")
        init = issue.get("fix_flow", {}).get("step", {}).get("confirm", {})
        check(
            bool(init.get("title")) and bool(init.get("description")),
            f"en.json: issues.{key}.fix_flow.step.confirm needs a title and description",
        )


def check_translation_keys() -> tuple[set[str], set[str]]:
    """Translation keys the code uses: exceptions raised, and issues created."""
    exceptions: set[str] = set()
    issues: set[str] = set()
    for path in sorted(PKG.glob("*.py")):
        names = {**constants(PKG / "const.py"), **constants(path)}
        for node in ast.walk(ast.parse(path.read_text(encoding="utf-8"))):
            if not isinstance(node, ast.Call):
                continue
            name = call_name(node)
            if name == "async_create_builder_issue" and len(node.args) >= 2:
                key = string_of(node.args[1], names)
                if key:
                    issues.add(key)
                continue
            for kw in node.keywords:
                if kw.arg != "translation_key":
                    continue
                key = string_of(kw.value, names)
                if key is None:
                    continue
                (issues if name == "async_create_issue" else exceptions).add(key)
    # AppError passes its code on as its translation key, so every code is raised.
    errors_py = PKG / "errors.py"
    if "translation_key=code" in errors_py.read_text(encoding="utf-8"):
        exceptions |= set(constants(errors_py).values()) - {DOMAIN}
    return exceptions, issues


def check_services() -> None:
    """Actions registered in code, services.yaml and en.json agree."""
    registered: set[str] = set()
    for path in sorted(PKG.glob("*.py")):
        names = {**constants(PKG / "const.py"), **constants(path)}
        for node in ast.walk(ast.parse(path.read_text(encoding="utf-8"))):
            if isinstance(node, ast.Call) and call_name(node) in {
                "async_register",
                "async_register_admin_service",
            }:
                strings = [s for a in node.args if (s := string_of(a, names))]
                if len(strings) >= 2:
                    registered.add(strings[1])
    described = set()
    services_yaml = PKG / "services.yaml"
    if services_yaml.exists():
        described = set(yaml.safe_load(services_yaml.read_text(encoding="utf-8")) or {})
    translated = set(read_json(PKG / "translations" / "en.json").get("services", {}))
    check(
        registered == described,
        f"services.yaml {sorted(described)} != registered {sorted(registered)}",
    )
    check(
        registered == translated,
        f"en.json services {sorted(translated)} != registered {sorted(registered)}",
    )


def check_brand() -> None:
    expected = {
        "icon.png": (256, 256),
        "icon@2x.png": (512, 512),
        "logo.png": None,
        "logo@2x.png": None,
    }
    for name, size in expected.items():
        path = PKG / "brand" / name
        if not path.exists():
            check(False, f"brand/{name} is missing")
            continue
        data = path.read_bytes()
        if data[:8] != b"\x89PNG\r\n\x1a\n":
            check(False, f"brand/{name} is not a PNG")
            continue
        width, height = struct.unpack(">II", data[16:24])
        if size is not None:
            check(
                (width, height) == size,
                f"brand/{name} is {width}x{height}, need {size[0]}x{size[1]}",
            )
        else:
            short = min(width, height)
            low, high = (256, 512) if "@2x" in name else (128, 256)
            check(
                low <= short <= high,
                f"brand/{name} shortest side {short} is outside {low}-{high}",
            )


def check_shipped_tree() -> None:
    for path in package_files():
        relative = path.relative_to(PKG)
        check(
            path.suffix in ALLOWED_SUFFIXES,
            f"custom_components/app_builder/{relative.as_posix()}: only running code ships here",
        )


def check_code() -> None:
    for path in sorted(PKG.glob("*.py")):
        text = path.read_text(encoding="utf-8")
        tree = ast.parse(text)
        label = f"custom_components/app_builder/{path.name}"
        check(
            "hass.data[DOMAIN]" not in text,
            f"{label}: use entry.runtime_data, not hass.data[DOMAIN]",
        )
        for node in ast.walk(tree):
            if isinstance(node, ast.Import):
                for alias in node.names:
                    check(
                        alias.name != "voluptuous",
                        f"{label}: import probatio, not voluptuous",
                    )
            if isinstance(node, ast.ImportFrom):
                check(
                    node.module != "voluptuous",
                    f"{label}: import probatio, not voluptuous",
                )
            if isinstance(node, ast.Call) and call_name(node) == "async_register":
                check(
                    False,
                    f"{label}:{node.lineno}: hass.services.async_register needs an everyday-user "
                    "reason; use async_register_admin_service otherwise",
                )


def check_public_tree() -> None:
    roots = [
        PKG,
        ROOT / "tests",
        ROOT / "tools",
        ROOT / "hacs.json",
        ROOT / "pyproject.toml",
    ]
    for root in roots:
        files = [root] if root.is_file() else sorted(root.rglob("*"))
        for path in files:
            if (
                not path.is_file()
                or IGNORED_PARTS.intersection(path.parts)
                or path.suffix in {".png", ".pyc"}
                or path.name == "validate_local.py"
                or path.name == "manifest_rules.json"  # generated inputs for is_host
            ):
                continue
            for number, line in enumerate(
                path.read_text(encoding="utf-8").splitlines(), 1
            ):
                if PRIVATE_ADDRESS.search(line):
                    check(
                        False,
                        f"{path.relative_to(ROOT).as_posix()}:{number}: private network address",
                    )


COMMAND_TYPE = re.compile(r'"(app_builder/(?:app|admin)/[a-z_/]+)"')


def check_commands_tested() -> None:
    """Every websocket command type in the integration is named by some test."""
    declared = set(COMMAND_TYPE.findall((PKG / "websocket.py").read_text("utf-8")))
    check(bool(declared), "websocket.py: no command types found")
    tested = "\n".join(
        path.read_text("utf-8") for path in sorted((ROOT / "tests").glob("test_*.py"))
    )
    for command in sorted(declared):
        check(
            f'"{command}"' in tested or command.split("/", 1)[1] in tested,
            f"tests: no test names the command {command}",
        )


def check_doc_sections(release: bool) -> None:
    headings = [
        m.lower()
        for doc in (ROOT / name for name in DOC_FILES)
        if doc.exists()
        for m in re.findall(
            r"^#+\s+(.+)$", doc.read_text(encoding="utf-8"), re.MULTILINE
        )
    ]
    rules = yaml.safe_load((PKG / "quality_scale.yaml").read_text(encoding="utf-8"))[
        "rules"
    ]
    missing = []
    for rule, pattern in DOC_SECTIONS.items():
        value = rules.get(rule)
        status = value if isinstance(value, str) else (value or {}).get("status")
        if status == "done" and not any(re.search(pattern, h) for h in headings):
            missing.append(rule)
    if release:
        check(not missing, f"the documentation lacks the sections for {missing}")
    elif missing:
        notes.append(
            f"documentation sections not yet written (required by --release): {', '.join(missing)}"
        )


def check_syntax() -> None:
    for path in [*PKG.glob("*.py"), *(ROOT / "tests").glob("*.py"), Path(__file__)]:
        try:
            ast.parse(path.read_text(encoding="utf-8"))
        except SyntaxError as err:
            check(False, f"{path.name}: {err}")


def main() -> int:
    release = "--release" in sys.argv[1:]
    manifest = check_manifest()
    check_versions(manifest)
    check_hacs()
    check_quality_scale(manifest)
    check_translations(manifest)
    check_services()
    check_brand()
    check_shipped_tree()
    check_code()
    check_public_tree()
    check_commands_tested()
    check_doc_sections(release)
    check_syntax()

    print(f"manifest {manifest.get('domain')} {manifest.get('version')}")
    for note in notes:
        print(f"note: {note}")
    if failures:
        print(f"\n{len(failures)} failure(s):")
        for failure in failures:
            print(f"  FAIL {failure}")
        return 1
    print("validate_local: all checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
