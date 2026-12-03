"""The manifest rules ported from addon/crates/manifest-rules, held equal by its fixture."""

import json
from pathlib import Path
from typing import Any

import pytest

from custom_components.app_builder import owned, rules
from custom_components.app_builder.rules import (
    Catalogue,
    ServiceInfo,
    access_errors,
    call_plan,
    call_refusal,
    catalogue_spec,
    covered,
    covered_runtime,
    domain_of,
    entity_id_arg,
    entity_needs_grant,
    expand_members,
    grant_errors,
    has_grant,
    is_host,
    is_slug,
    markup_ok,
    no_target_allowed,
    owned_prefix,
    owns_errors,
    parse_entity,
    parse_sel,
    prefix_conflict,
    read_matches,
    required_sensitive,
    requires_errors,
    resolving,
    service_fields,
    service_needs_grant,
    service_reasons,
    target_fits,
    target_ids,
    target_ok,
)

FIXTURE = Path(__file__).parent / "fixtures" / "manifest_rules.json"
DATA: dict[str, Any] = json.loads(FIXTURE.read_text(encoding="utf-8"))


def catalogue_of(data: dict[str, Any]) -> Catalogue:
    """The fixture's catalogue; an absent `target` is no target, `[]` any entity."""
    return Catalogue(
        ha_version=data["ha_version"],
        platforms=list(data["platforms"]),
        device_classes={k: list(v) for k, v in data["device_classes"].items()},
        services={
            name: ServiceInfo(
                list(spec["fields"]),
                spec.get("target"),
                dict(spec.get("selectors", {})),
                response=spec.get("response"),
            )
            for name, spec in data["services"].items()
        },
    )


def sel_of(sel: Any) -> dict[str, Any] | None:
    if sel is None:
        return None
    if sel.kind == "all":
        return {"kind": "all"}
    if sel.kind == "domain":
        return {"kind": "domain", "domain": sel.domain, "class": sel.detail}
    return {"kind": "entity", "domain": sel.domain, "object": sel.detail}


def verdict(reason: str | None) -> dict[str, Any]:
    return {"ok": True} if reason is None else {"ok": False, "error": reason}


def class_lookup(inp: dict[str, Any]) -> Any:
    live = inp.get("classes")
    return (lambda entity_id: live.get(entity_id)) if live is not None else None


def member_lookup(inp: dict[str, Any]) -> Any:
    held = inp.get("members", {})
    return lambda entity_id: held.get(entity_id, [])


def sibling_lookup(inp: dict[str, Any]) -> Any:
    held = inp.get("siblings", {})
    return lambda entity_id: held.get(entity_id, [])


def entity_lookup(inp: dict[str, Any]) -> Any:
    held = inp.get("siblings", {})
    return lambda domain: [e for e in held if e.split(".", 1)[0] == domain]


def grant_lookup(inp: dict[str, Any]) -> Any:
    held = set(inp.get("granted", []))
    return lambda item: item in held


def description_of(cat: Catalogue, inp: dict[str, Any]) -> Any:
    """The input's description; null means none, absent means the catalogue's."""
    if "description" in inp:
        return inp["description"]
    info = cat.services.get(inp["service"])
    return None if info is None else info.description()


def outcome(call: Any) -> dict[str, Any]:
    try:
        return {"ok": call()}
    except ValueError as err:
        return {"error": str(err)}


def plan_of(plan: Any) -> dict[str, Any]:
    return {
        "targets": plan.targets,
        "sensitive": plan.sensitive,
        "expects_entities": plan.expects_entities,
    }


def decide(name: str, inp: Any, cat: Catalogue) -> Any:
    """What this port answers for one fixture input."""
    match name:
        case "is_slug":
            return is_slug(inp)
        case "parse_sel":
            return sel_of(parse_sel(inp))
        case "parse_entity":
            parsed = parse_entity(inp)
            return None if parsed is None else list(parsed)
        case "is_host":
            return is_host(inp)
        case "markup_ok":
            return markup_ok(inp)
        case "domain_of":
            return domain_of(inp)
        case "service_fields":
            return service_fields(cat, inp)
        case "covered":
            return covered(inp["access"], inp["entity"])
        case "target_ok":
            return verdict(target_ok(cat, inp["access"], inp["call"], inp["target"]))
        case "target_fits":
            return verdict(target_fits(cat, inp["call"], inp["target"]))
        case "required_sensitive":
            if "access" in inp:
                found = required_sensitive(
                    cat,
                    inp["access"],
                    class_lookup(inp),
                    member_lookup(inp),
                    sibling_lookup(inp),
                    entity_lookup(inp),
                )
            else:
                found = required_sensitive(cat, inp)
            return sorted(found)
        case "access_errors":
            return access_errors(
                cat,
                inp["access"],
                inp["requires"],
                class_lookup(inp),
                member_lookup(inp),
                sibling_lookup(inp),
                entity_lookup(inp),
                inp.get("needed_elsewhere", ()),
            )
        case "owned_prefix":
            return owned_prefix(inp)
        case "prefix_conflict":
            return prefix_conflict(inp["a"], inp["b"])
        case "owns_errors":
            return owns_errors(inp["app_id"], inp["owns"], inp["others"])
        case "grant_errors":
            return grant_errors(inp["access"], inp["grant"])
        case "requires_errors":
            return requires_errors(cat, inp)
        case "Service.description":
            info = cat.services.get(inp)
            return None if info is None else info.description()
        case "catalogue_spec":
            return catalogue_spec(inp) or None
        case "resolving":
            return resolving(inp)
        case "target_ids":
            return outcome(lambda: target_ids(inp["key"], inp["value"]))
        case "entity_id_arg":
            return outcome(lambda: entity_id_arg(inp))
        case "no_target_allowed":
            return no_target_allowed(inp)
        case "service_reasons":
            return service_reasons(inp["service"], description_of(cat, inp))
        case "acts_indirectly":
            return rules.acts_indirectly(
                inp["service"],
                description_of(cat, inp),
                inp["entity"],
                lambda s: s in cat.services,
            )
        case "call_plan":
            return outcome(
                lambda: plan_of(
                    call_plan(inp["service"], description_of(cat, inp), inp["data"])
                )
            )
        case "expand_members":
            return outcome(
                lambda: sorted(expand_members(set(inp["ids"]), member_lookup(inp)))
            )
        case "read_matches":
            return read_matches(inp["read"], inp["entity"], class_lookup(inp))
        case "covered_runtime":
            return covered_runtime(
                inp["access"],
                inp["entity"],
                class_lookup(inp),
                grant_lookup(inp),
                camera_needs_grant=inp["camera_needs_grant"],
            )
        case "entity_needs_grant":
            return entity_needs_grant(
                inp["access"], inp["entity"], class_lookup(inp), sibling_lookup(inp)
            )
        case "has_grant":
            return has_grant(
                inp["access"], inp["entity"], class_lookup(inp), grant_lookup(inp)
            )
        case "call_refusal":
            plan = rules.CallPlan(
                inp["plan"]["targets"],
                inp["plan"]["sensitive"],
                inp["plan"]["expects_entities"],
            )
            refusal = call_refusal(
                inp["access"],
                inp["service"],
                plan,
                set(inp["reached"]),
                class_lookup(inp),
                grant_lookup(inp),
                sibling_lookup(inp),
            )
            return (
                None if refusal is None else {"code": refusal[0], "message": refusal[1]}
            )
        case "service_needs_grant":
            return service_needs_grant(cat, inp)
        case "Catalogue.is_entity_domain":
            return cat.is_entity_domain(inp)
        case "Catalogue.is_core_domain":
            return cat.is_core_domain(inp)
    raise AssertionError(f"no port for {name}")


def disagreements(data: dict[str, Any]) -> list[str]:
    """Where this port differs from a fixture: the function, the input, both answers."""
    cat = catalogue_of(data["catalogue"])
    bad: list[str] = []
    for name, cases in data["functions"].items():
        for case in cases:
            got = decide(name, case["input"], cat)
            if got != case["output"]:
                bad.append(f"{name}({case['input']}): {got} != {case['output']}")
    return bad


def test_the_fixture_is_the_shape_this_port_reads() -> None:
    assert DATA["schema"] == 1
    assert len(DATA["functions"]) >= 33
    assert sum(len(c) for c in DATA["functions"].values()) > 150


def test_every_function_of_the_fixture_has_a_port() -> None:
    for name, cases in DATA["functions"].items():
        decide(name, cases[0]["input"], catalogue_of(DATA["catalogue"]))


def test_the_port_agrees_with_every_decision_of_the_rust_crate() -> None:
    assert disagreements(DATA) == []


def test_the_constants_equal_the_rust_constants() -> None:
    # The owned check's trigger table lives beside the walk that reads it.
    elsewhere = {"OWNED_TRIGGER_PLATFORMS": dict(owned.TRIGGER_PLATFORMS)}
    for name, value in DATA["constants"].items():
        mine = elsewhere[name] if name in elsewhere else getattr(rules, name)
        assert (list(mine) if isinstance(mine, tuple) else mine) == value, name


def test_the_parity_check_flags_a_wrong_answer() -> None:
    wrong = json.loads(json.dumps(DATA))
    wrong["functions"]["is_host"][0]["output"] = False
    wrong["functions"]["access_errors"][1]["output"] = []
    wrong["functions"]["parse_sel"][0]["output"] = None
    assert len(disagreements(wrong)) == 3


# ---- what the fixture does not hold


def test_class_of_decides_a_cover_by_its_live_class() -> None:
    cat = catalogue_of(DATA["catalogue"])
    access = {"calls": ["cover.open_cover"], "reads": ["cover.main_door"]}
    live = {"cover.main_door": "garage", "cover.hall": "blind"}
    assert required_sensitive(cat, access, live.get) == {"cover.main_door"}
    assert required_sensitive(cat, access, {"cover.main_door": "blind"}.get) == set()
    assert required_sensitive(cat, access) == set()
    by_name = {"calls": ["cover.open_cover"], "reads": ["cover.garage_side"]}
    assert required_sensitive(cat, by_name, {}.get) == {"cover.garage_side"}
    assert required_sensitive(cat, by_name, {"cover.garage_side": "blind"}.get) == set()


def test_class_of_decides_the_nothing_makes_it_sensitive_error() -> None:
    cat = catalogue_of(DATA["catalogue"])
    access = {
        "calls": ["cover.open_cover"],
        "reads": ["cover.main_door"],
        "sensitive": ["cover.main_door"],
    }
    assert access_errors(cat, access, []) == [
        "`cover.main_door` is in access.sensitive but nothing here makes it sensitive"
    ]
    assert access_errors(cat, access, [], {"cover.main_door": "garage"}.get) == []
    unlisted = {"calls": access["calls"], "reads": access["reads"]}
    assert access_errors(cat, unlisted, [], {"cover.main_door": "garage"}.get) == [
        "`cover.main_door` is sensitive: list it in access.sensitive"
    ]


def test_a_store_name_is_measured_in_bytes() -> None:
    cat = catalogue_of(DATA["catalogue"])
    long_ = {"stores": [{"what": "é" * 21, "scope": "user"}]}
    assert access_errors(cat, long_, []) == ["a store's `what` is 1 to 40 characters"]


def test_is_kebab() -> None:
    assert rules.is_kebab("a-b1")
    for bad in ("", "a--b", "-a", "A"):
        assert not rules.is_kebab(bad)


def test_a_resolving_target_with_exclusions_is_refused() -> None:
    description = {"fields": {"destination": {"selector": {"target": {}}}}}
    with pytest.raises(ValueError, match="target exclusions"):
        call_plan(
            "example.send",
            description,
            {
                "destination": {
                    "entity_id": ["light.kitchen"],
                    "exclude": {"entity_id": ["light.porch"]},
                }
            },
        )
