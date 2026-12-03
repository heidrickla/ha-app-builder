"""Class M2, template reads: what a template reads is found statically and conservatively.

The invariant: every state a template can read when Home Assistant renders it is within
what `templates.analyze` reports, for every rendering, so the read rule can judge a
template before it runs. The oracle is Home Assistant's own RenderInfo, recorded while the
real environment renders the template with every guard true and with every guard false.

The cases are generated, not listed: from every global, filter and test the live
environment registers, crossed with argument shapes, positions and targets. The inventory
test fails when Home Assistant ships a name, an extension or a node class the reviewed
table lacks. A few precise cases make sure the result is not trivially "every state".
"""

from __future__ import annotations

import inspect
from collections.abc import Iterator
from itertools import count
from typing import Any, ClassVar

import pytest
from homeassistant.core import HomeAssistant, valid_entity_id
from homeassistant.helpers import area_registry as ar
from homeassistant.helpers import entity_registry as er
from homeassistant.helpers.template import Template, TemplateEnvironment
from jinja2 import nodes

from custom_components.app_builder import templates as tm

TARGETS = (
    "lock.front_door",
    "cover.garage_door",
    "alarm_control_panel.home_alarm",
    "camera.porch",
    "light.kitchen",
    "group.cameras",
)
LIBRARY = "r11_lib.jinja"
# Marks a case whose result is read back as an id; such a read need not be bounded.
READ_BACK = "read-back"


class _NamesOnly:
    """Stands in for an instance when only the environment's names are listed."""

    data: ClassVar[dict[str, Any]] = {}


def live_names() -> dict[str, list[str]]:
    env = TemplateEnvironment(_NamesOnly())  # type: ignore[arg-type]
    return {
        "global": sorted(env.globals),
        "filter": sorted(env.filters),
        "test": sorted(env.tests),
    }


async def home(hass: HomeAssistant) -> None:
    area = ar.async_get(hass).async_create("Porch")
    registry = er.async_get(hass)
    entry = registry.async_get_or_create(
        "camera", "test", "porch", suggested_object_id="porch"
    )
    registry.async_update_entity(entry.entity_id, area_id=area.id)
    for entity_id in TARGETS:
        if entity_id != "group.cameras":
            hass.states.async_set(entity_id, "on", {"friendly_name": entity_id})
    hass.states.async_set("light.porch", "off")
    hass.states.async_set("group.cameras", "on", {"entity_id": ["camera.porch"]})
    hass.states.async_set("person.alex", "home", {"latitude": 1.0, "longitude": 1.0})
    hass.states.async_set(
        "zone.home",
        "1",
        {"persons": ["person.alex"], "latitude": 1.0, "longitude": 1.0},
    )


def observed(hass: HomeAssistant, source: str, variables: dict[str, Any]) -> Any:
    return Template(source, hass).async_render_to_info(variables)


def contained(reads: tm.Reads, info: Any) -> bool:
    # RenderInfo also records a text that was looked up and is no entity id; no state has it.
    return reads.contains(
        {e for e in info.entities if valid_entity_id(e)},
        info.domains | info.domains_lifecycle,
        info.all_states or info.all_states_lifecycle,
    )


# ---- generated cases


def shapes(target: str) -> list[tuple[str, str]]:
    """(preamble, argument) pairs naming `target`."""
    domain, object_id = target.split(".", 1)
    return [
        ("", f"'{target}'"),
        ("", f"'{domain}.' ~ suffix"),
        (f"{{% set v = '{target}' %}}", "v"),
        ("", f"['{target}', 'light.porch']"),
        ("", f"states.{domain}.{object_id}"),
        ("", f"states['{target}']"),
    ]


def invocations(kind: str, name: str) -> list[Any]:
    """Expressions using `name`, as functions of the argument's text, and their results read."""
    plain = _invocations(kind, name)
    return plain + [lambda a, e=e: f"expand({e(a)}) ~ '{READ_BACK}'" for e in plain]


def _invocations(kind: str, name: str) -> list[Any]:
    if kind == "global":
        return [
            lambda a: f"{name}({a})",
            lambda a: f"{name}({a}, 'friendly_name', 'on')",
            lambda a: f"apply({a}, {name})",
        ]
    if kind == "filter":
        return [
            lambda a: f"({a}) | {name}",
            lambda a: f"({a}) | {name}('friendly_name')",
            lambda a: f"[{a}] | map('{name}') | list",
        ]
    return [
        lambda a: f"({a}) is {name}",
        lambda a: f"({a}) is {name}('on')",
        lambda a: f"[{a}] | select('{name}', 'on') | list",
    ]


def positions(expr: Any, arg: str) -> list[tuple[str, str | None]]:
    """(template, library source) pairs placing `expr` in each position."""
    return [
        (f"{{{{ {expr(arg)} }}}}", None),
        (f"{{% if g %}}{{{{ {expr(arg)} }}}}{{% elif not g %}}x{{% endif %}}", None),
        (
            f"{{% macro m(a) %}}{{{{ {expr('a')} }}}}{{% endmacro %}}{{{{ m({arg}) }}}}",
            None,
        ),
        (f"{{% set r = {expr(arg)} if g else 0 %}}{{{{ r }}}}", None),
        (f"{{% for a in [{arg}] %}}{{{{ {expr('a')} }}}}{{% endfor %}}", None),
        (
            f"{{% from '{LIBRARY}' import m %}}{{{{ m({arg}) }}}}",
            f"{{% macro m(a) %}}{{{{ {expr('a')} }}}}{{% endmacro %}}",
        ),
        # Used before it is set: the render's own variable `early` is read.
        (f"{{{{ {expr('early')} }}}}{{% set early = {arg} %}}", None),
    ]


def cases(kind: str, name: str) -> Iterator[tuple[str, str | None, str, str]]:
    """(template, library, target, shape label) for one name, cycling the targets."""
    turn = count()
    for expr in invocations(kind, name):
        for label, (_preamble, arg) in enumerate(shapes("camera.porch")):
            for template, library in positions(expr, arg):
                target = TARGETS[next(turn) % len(TARGETS)]
                pre, targeted = shapes(target)[label]
                source = template.replace(arg, targeted)
                library_source = (
                    library.replace(arg, targeted) if library is not None else None
                )
                yield (pre + source, library_source, target, f"shape{label}")


NAMES = [(k, n) for k, names in live_names().items() for n in names]


@pytest.mark.parametrize(("kind", "name"), NAMES, ids=[f"{k}-{n}" for k, n in NAMES])
async def test_what_any_name_reads_is_within_the_static_result(
    hass: HomeAssistant, kind: str, name: str
) -> None:
    await home(hass)
    loader = tm.environment(hass).loader
    for source, library, target, label in cases(kind, name):
        if library is not None:
            loader.sources = {LIBRARY: library}  # type: ignore[union-attr]
        reads = tm.analyze(hass, source)
        for guard in (True, False):
            info = observed(
                hass,
                source,
                {"g": guard, "suffix": target.split(".", 1)[1], "early": target},
            )
            if not contained(reads, info):
                pytest.fail(
                    f"{source!r} with g={guard} read {sorted(info.entities)} "
                    f"{sorted(info.domains)} all={info.all_states}, outside {reads}"
                )
        row = tm.NAMES.get((kind, name))
        bounded = (
            label in ("shape0", "shape2", "shape3")
            and "early" not in source
            and READ_BACK not in source + (library or "")
        )
        if row in ("state", "expand", "distance") and bounded:
            # A literal argument is bounded: the analysis names it rather than every state.
            assert not reads.all_states or reads.opaque, (source, reads)


# ---- generated cases over the constructs of the language

# Each construct routes a value naming the target through one piece of syntax. The text
# A is the argument (each shape of `shapes`), T the target, D its domain, O its object id;
# the second text, when there is one, is the library the construct loads.
CONSTRUCTS: dict[str, tuple[str, str | None]] = {
    "slice-text": ("{{ states(A[0:]) }}", None),
    "slice-list": ("{{ [A, 'light.porch'][0:1:1] | map('states') | list }}", None),
    "item-states-prefix": ("{{ states['D.' ~ suffix].state }}", None),
    "item-states-number": ("{{ states[0] }}{{ states(A) }}", None),
    "item-states-data": ("{{ states[early].state }}", None),
    "item-domain-data": ("{{ states.D[suffix].state }}", None),
    "item-domain-number": ("{{ states.D[0] }}{{ states(A) }}", None),
    "item-list-data": ("{{ states([A][i]) }}", None),
    "item-dict-data": ("{{ states({'k': A}[key]) }}", None),
    "item-text-data": ("{{ states(A[i]) }}", None),
    "item-state-data": ("{{ states[A][key] }}", None),
    "item-loop-data": ("{% for s in [A] %}{{ states(loop[key]) }}{% endfor %}", None),
    "item-namespace-data": (
        "{% set ns = namespace(k=A) %}{{ states(ns[key]) }}",
        None,
    ),
    "add-text": ("{{ states(A + '') }}", None),
    "add-list": ("{{ ([A] + ['light.porch']) | map('states') | list }}", None),
    "add-data": ("{{ states(early + '') }}{{ states(xs + [A]) }}", None),
    "mod-format": ("{{ states('%s' % A) }}", None),
    "mod-prefix": ("{{ states('D.%s' % suffix) }}", None),
    "mod-number": ("{{ 5 % 3 }}{{ states(A) }}", None),
    "mul-list": ("{{ ([A] * 2) | map('states') | list }}", None),
    "mul-text": ("{{ states(A * 1) }}", None),
    "mul-data": ("{{ states(early * 1) }}", None),
    "sub": ("{{ (states(A) | float(0)) - 1 }}", None),
    "div": ("{{ (states(A) | float(0)) / 1 }}", None),
    "floordiv": ("{{ (states(A) | float(0)) // 1 }}", None),
    "pow": ("{{ (states(A) | float(0)) ** 1 }}", None),
    "neg": ("{{ -(states(A) | float(0)) }}", None),
    "pos": ("{{ +(states(A) | float(0)) }}", None),
    "not": ("{{ not is_state(A, 'on') }}", None),
    "cond-no-else": ("{{ states(A if g) }}", None),
    "and-or": ("{{ states(g and A or 'light.porch') }}", None),
    "in-state": ("{{ 'on' in states(A) }}", None),
    "in-domain": ("{{ 'T' in states.D }}{{ A is string }}", None),
    "print": ("{% print states(A) %}", None),
    "spread-args": ("{{ states(*[A]) }}", None),
    "spread-kwargs": (
        "{{ state_attr(**{'entity_id': A, 'name': 'friendly_name'}) }}",
        None,
    ),
    "method-lower": ("{{ states(A.lower()) }}", None),
    "method-split": ("{{ states(A.split(',')[0]) }}", None),
    "method-replace": ("{{ states('D.X'.replace('X', 'O')) }}{{ A }}", None),
    "method-format-data": ("{{ states('{}.{}'.format('D', suffix)) }}", None),
    "method-join": ("{{ states('.'.join(['D', 'O'])) }}{{ A }}", None),
    "method-prefix": ("{{ states(('D.' ~ suffix).lower()) }}", None),
    "method-impure": ("{{ states(A.expandtabs()) }}", None),
    "method-raises": ("{{ states('T'.zfill('x')) }}{{ states(A.lower) }}", None),
    "call-data-value": ("{{ states(A()) }}{{ states(A) }}", None),
    "method-list-pop": ("{{ states([A].pop()) }}", None),
    "method-list-other": (
        "{{ [A].count(A) }}{{ [A].copy() | map('states') | list }}",
        None,
    ),
    "method-dict-get": ("{{ states({'k': A}.get('k', 'light.porch')) }}", None),
    "method-dict-keys": ("{{ {A | string: 1}.keys() | map('states') | list }}", None),
    "method-dict-values": ("{{ {'k': A}.values() | map('states') | list }}", None),
    "method-dict-items": ("{{ {'k': A}.items() | list | map('states') | list }}", None),
    "method-dict-other": ("{{ {'k': A}.copy() }}{{ states({'k': A}.k) }}", None),
    "method-number": ("{{ (1).bit_length() }}{{ states(A) }}", None),
    "loop-methods": (
        "{% for s in [A, 'light.porch'] %}{{ states(loop.cycle(s, A)) }}"
        "{{ states(loop.previtem or A) }}{{ loop.changed(s) }}{{ loop.index }}"
        "{% endfor %}",
        None,
    ),
    "state-attributes": ("{{ states[A].attributes.entity_id }}", None),
    "state-entity-id": ("{{ states(states[A].entity_id) }}", None),
    "state-domain": (
        "{{ states[A].domain }}{{ states.D | map(attribute='domain') | list }}",
        None,
    ),
    "state-methods": (
        "{{ states[A].as_dict() }}{{ states[A].last_changed }}{{ states[A].object_id }}",
        None,
    ),
    "domain-ids": (
        "{{ states.D | map(attribute='entity_id') | map('states') | list }}",
        None,
    ),
    "expand-attributes": (
        "{{ expand(A) | map(attribute='attributes.entity_id') | list }}",
        None,
    ),
    "call-data": ("{{ early(A) }}", None),
    "iif": ("{{ iif(g, A, 'light.porch') | states }}", None),
    "dict-kwargs": ("{{ states(dict(k=A).k) }}", None),
    "dict-pairs": ("{{ dict([['k', A]]).k | states }}", None),
    "combine": ("{{ states(({'k': A} | combine({'j': 'x'})).k) }}", None),
    "range": ("{{ range(3) | list }}{{ states(A) }}", None),
    "namespace-dict": ("{% set ns = namespace({'e': A}) %}{{ states(ns.e) }}", None),
    "namespace-spread": (
        "{% set ns = namespace(**{'e': A}) %}{{ states(ns.e) }}",
        None,
    ),
    "namespace-set": (
        "{% set ns = namespace(e='light.porch') %}{% set ns.e = A %}{{ states(ns.e) }}",
        None,
    ),
    "attr-literal": ("{{ (states.D | attr('O')).state }}{{ A }}", None),
    "attr-data": ("{{ states.D | attr(suffix) }}{{ A }}", None),
    "map-attribute-data": ("{{ [A] | map(attribute=key) | list }}", None),
    "map-attribute-default": (
        "{{ [A] | map(attribute='x', default=A) | map('states') | list }}",
        None,
    ),
    "selectattr-data": ("{{ states.D | selectattr(key) | list }}{{ A }}", None),
    "selectattr-test": (
        "{{ states.D | selectattr('state', 'eq', 'on') | map(attribute='entity_id') | list }}"
        "{{ A }}",
        None,
    ),
    "map-spread": ("{{ [A] | map(*xs) | list }}", None),
    "map-data": ("{{ [A] | map(key) | list }}", None),
    "select-plain": ("{{ [A] | select | map('states') | list }}", None),
    "lookup-data": ("{{ area_name(early) }}{{ area_name(A) }}{{ states(A) }}", None),
    "registry": ("{{ device_attr(A, 'name') }}{{ states(A) }}", None),
    "filter-lower-prefix": ("{{ states(('D.' ~ suffix) | lower) }}", None),
    "filter-string-prefix": ("{{ states(('D.' ~ suffix) | string) }}", None),
    "filter-replace": ("{{ states(A | replace('x', 'x', 1)) }}", None),
    "filter-kwargs": ("{{ states(A | replace('x', 'x', count=1)) }}", None),
    "with": ("{% with e = A %}{{ states(e) }}{% endwith %}", None),
    "filter-block": ("{% filter lower %}{{ states(A) }}{% endfilter %}", None),
    "set-block": ("{% set e %}T{% endset %}{{ states(e) }}{{ A }}", None),
    "set-block-filters": (
        "{% set e | upper | lower %}T{% endset %}{{ states(e) }}{{ A }}",
        None,
    ),
    "set-block-rendered": ("{% set e %}{{ A }}{% endset %}{{ states(e) }}", None),
    "for-test-else": (
        "{% for s in [A] if s %}{{ states(s) }}{% else %}{{ states('light.porch') }}"
        "{% endfor %}",
        None,
    ),
    "for-recursive": (
        "{% for s in [[A]] recursive %}{% if s is string %}{{ states(s) }}"
        "{% else %}{{ loop(s) }}{% endif %}{% endfor %}",
        None,
    ),
    "for-unpack": (
        "{% for k, v in {'k': A}.items() %}{{ states(v) }}{% endfor %}",
        None,
    ),
    "break-continue": (
        "{% for s in [A, 'light.porch'] %}{{ states(s) }}{% if g %}{% break %}"
        "{% else %}{% continue %}{% endif %}{% endfor %}",
        None,
    ),
    "do": ("{% do states(A) %}", None),
    "autoescape": ("{% autoescape false %}{{ states(A) }}{% endautoescape %}", None),
    "import-as": (
        f"{{% import '{LIBRARY}' as l %}}{{{{ l.m(A) }}}}{{{{ l.missing }}}}",
        "{% macro m(a) %}{{ states(a) }}{% endmacro %}",
    ),
    "from-import-alias": (
        f"{{% from '{LIBRARY}' import m as n %}}{{{{ n(A) }}}}",
        "{% macro m(a) %}{{ states(a) }}{% endmacro %}",
    ),
    "include": (f"{{% include '{LIBRARY}' %}}", "{{ states(A) }}"),
    "include-list": (
        f"{{% include ['r11_missing.jinja', '{LIBRARY}'] %}}",
        "{{ states(A) }}",
    ),
    "include-data": ("{% include [early] %}{{ states(A) }}", None),
    "include-unparsable": (
        f"{{% include '{LIBRARY}' %}}{{{{ states(A) }}}}",
        "{{ states(",
    ),
    "include-itself": (
        f"{{% include '{LIBRARY}' %}}",
        f"{{% if g %}}{{% include '{LIBRARY}' %}}{{% endif %}}{{{{ states(A) }}}}",
    ),
    "extends": (
        f"{{% extends '{LIBRARY}' %}}{{% block b %}}{{{{ states(A) }}}}{{% endblock %}}",
        "{% block b %}{% endblock %}",
    ),
    "macro-spread": (
        "{% macro m() %}{{ states(varargs[0]) }}{{ states(kwargs.e) }}{% endmacro %}"
        "{{ m(A, e=A) }}",
        None,
    ),
    "macro-deep": (
        "{% macro m(e, n) %}{% if n | length < 6 %}{{ m(e, n ~ 'x') }}{% endif %}"
        "{{ states(e) }}{% endmacro %}{{ m(A, '') }}",
        None,
    ),
    "call-block-args": (
        "{% macro m() %}{{ caller(A) }}{% endmacro %}"
        "{% call(e) m() %}{{ states(e) }}{% endcall %}",
        None,
    ),
    # Truthiness: a states object tested for truth counts what it holds.
    "truth-if-domain": ("{% if states.D %}x{% endif %}{{ A }}", None),
    "truth-if-states": ("{% if states %}x{% endif %}{{ A }}", None),
    "truth-not-domain": ("{{ not states.D }}{{ A }}", None),
    "truth-and-domain": ("{{ states.D and 1 }}{{ A }}", None),
    "truth-or-domain": ("{{ states.D or 1 }}{{ A }}", None),
    "truth-cond-domain": ("{{ 1 if states.D else 0 }}{{ A }}", None),
    "truth-elif-domain": ("{% if g %}a{% elif states.D %}b{% endif %}{{ A }}", None),
    "truth-for-test": (
        "{% for s in [states.D] if s %}{{ s | count }}{% endfor %}{{ A }}",
        None,
    ),
    "truth-select": ("{{ [states.D] | select | list | count }}{{ A }}", None),
    "truth-iif": ("{{ iif(states.D, 1, 0) }}{{ A }}", None),
    "truth-default": ("{{ states.D | default(1, true) }}{{ A }}", None),
    # A name set in the template shadows the input of that name.
    "shadow-set": (
        "{% set trigger = {'entity_id': A} %}{{ states(trigger.entity_id) }}",
        None,
    ),
    "shadow-macro": (
        "{% macro m(this) %}{{ states(this) }}{% endmacro %}{{ m(A) }}",
        None,
    ),
}
# Node classes the parser never makes from template text (only an extension's own code
# does); the walk still has a rule for each.
NOT_FROM_SYNTAX: frozenset[type[nodes.Node]] = frozenset(
    {
        nodes.ContextReference,
        nodes.DerivedContextReference,
        nodes.EnvironmentAttribute,
        nodes.EvalContextModifier,
        nodes.ExtensionAttribute,
        nodes.ImportedName,
        nodes.InternalName,
        nodes.MarkSafe,
        nodes.MarkSafeIfAutoescape,
        nodes.OverlayScope,
    }
)


def fill(text: str, arg: str, target: str) -> str:
    """The construct's text with its placeholders filled; the values are lower case."""
    domain, object_id = target.split(".", 1)
    for key, value in (("A", arg), ("T", target), ("D", domain), ("O", object_id)):
        text = text.replace(key, value)
    return text


def construct_cases() -> Iterator[tuple[str, str, str | None, str]]:
    """(label, template, library, target), each construct with each shape, cycling targets."""
    turn = count()
    for name, (template, library) in CONSTRUCTS.items():
        for label in range(len(shapes(TARGETS[0]))):
            target = TARGETS[next(turn) % len(TARGETS)]
            pre, arg = shapes(target)[label]
            yield (
                f"{name}-shape{label}",
                pre + fill(template, arg, target),
                fill(library, arg, target) if library is not None else None,
                target,
            )


def _placeholders(text: str) -> str:
    return fill(text, "a", "d.o")


def test_the_constructs_reach_every_node_class_the_parser_makes() -> None:
    env = TemplateEnvironment(_NamesOnly())  # type: ignore[arg-type]
    made: set[type[nodes.Node]] = set()
    for template, library in CONSTRUCTS.values():
        for text in (template, library):
            if text is None:
                continue
            try:
                tree = env.parse(_placeholders(text))
            except Exception:
                continue
            made |= {type(n) for n in tree.find_all(nodes.Node)}
    ruled = set(tm.STATEMENTS) | set(tm.EXPRESSIONS)
    missing = ruled - made - NOT_FROM_SYNTAX
    assert sorted(c.__name__ for c in missing) == []
    assert sorted(c.__name__ for c in NOT_FROM_SYNTAX & made) == []


@pytest.mark.parametrize(
    ("label", "source", "library", "target"),
    list(construct_cases()),
    ids=[c[0] for c in construct_cases()],
)
async def test_what_any_construct_reads_is_within_the_static_result(
    hass: HomeAssistant, label: str, source: str, library: str | None, target: str
) -> None:
    await home(hass)
    loader = tm.environment(hass).loader
    loader.sources = {LIBRARY: library} if library is not None else {}  # type: ignore[union-attr]
    reads = tm.analyze(hass, source)
    for guard in (True, False):
        info = observed(
            hass,
            source,
            {
                "g": guard,
                "suffix": target.split(".", 1)[1],
                "early": target,
                "i": 0,
                "key": "k",
                "xs": [target],
            },
        )
        assert contained(reads, info), (
            f"{source!r} with g={guard} read {sorted(info.entities)} "
            f"{sorted(info.domains)} all={info.all_states}, outside {reads}"
        )


# ---- the inventory


async def test_the_reviewed_table_names_every_global_filter_and_test(
    hass: HomeAssistant,
) -> None:
    env = tm.environment(hass)
    live = {("global", n) for n in env.globals}
    live |= {("filter", n) for n in env.filters}
    live |= {("test", n) for n in env.tests}
    assert (sorted(live - set(tm.NAMES)), sorted(set(tm.NAMES) - live)) == ([], [])
    extensions = {
        f"{type(e).__module__}.{type(e).__qualname__}" for e in env.extensions.values()
    }
    assert extensions == tm.EXTENSIONS
    assert tm.INVENTORY_VERSION == "2026.10.4"


def test_every_node_class_has_a_rule() -> None:
    every = {
        cls
        for _, cls in inspect.getmembers(nodes, inspect.isclass)
        if issubclass(cls, nodes.Node)
    }
    ruled = (
        set(tm.STATEMENTS) | set(tm.EXPRESSIONS) | tm.HELPER_NODES | tm.ABSTRACT_NODES
    )
    assert sorted(c.__name__ for c in every - ruled) == []


async def test_a_name_the_table_lacks_is_opaque_and_reads_every_state(
    hass: HomeAssistant,
) -> None:
    env = tm.environment(hass)
    env.globals["r11_unknown"] = lambda *a: None
    try:
        reads = tm.analyze(hass, "{{ r11_unknown('light.kitchen') }}")
    finally:
        del env.globals["r11_unknown"]
    assert reads.all_states
    assert reads.opaque


# ---- precise cases


PRECISE: list[tuple[str, set[str], set[str], bool]] = [
    ("{{ states('camera.porch') }}", {"camera.porch"}, set(), False),
    ("{{ states.camera.porch.state }}", {"camera.porch"}, set(), False),
    ("{{ states['camera.porch'].attributes.x }}", {"camera.porch"}, set(), False),
    ("{{ states.camera | list }}", set(), {"camera"}, False),
    ("{{ states['camera'] | count }}", set(), {"camera"}, False),
    ("{% for s in states.camera %}{{ s.state }}{% endfor %}", set(), {"camera"}, False),
    ("{{ states('camera.' ~ x) }}", set(), {"camera"}, False),
    ("{{ states(x) }}", set(), set(), True),
    ("{{ states | count }}", set(), set(), True),
    (
        "{{ states | selectattr('entity_id', 'search', 'cam') | list }}",
        set(),
        set(),
        True,
    ),
    (
        "{{ expand('group.cameras') | map(attribute='state') | list }}",
        {"group.cameras", "camera.porch"},
        set(),
        False,
    ),
    (
        "{% set ns = namespace(e='light.kitchen') %}{% set ns.e = 'camera.porch' %}"
        "{{ states(ns.e) }}",
        {"light.kitchen", "camera.porch"},
        set(),
        False,
    ),
    (
        "{% macro m(e='camera.porch') %}{{ states(e) }}{% endmacro %}{{ m() }}",
        {"camera.porch"},
        set(),
        False,
    ),
    (
        "{% macro m() %}{{ caller() }}{% endmacro %}"
        "{% call m() %}{{ states('camera.porch') }}{% endcall %}",
        {"camera.porch"},
        set(),
        False,
    ),
    (
        "{% macro f(e, returns) %}{% do returns(states(e)) %}{% endmacro %}"
        "{% set g = f | as_function %}{{ g('camera.porch') }}",
        {"camera.porch"},
        set(),
        False,
    ),
    ("{{ ['camera.porch'] | map('states') | list }}", {"camera.porch"}, set(), False),
    (
        "{{ ['camera.porch'] | select('is_state', 'on') | list }}",
        {"camera.porch"},
        set(),
        False,
    ),
    ("{{ apply('camera.porch', states) }}", {"camera.porch"}, set(), False),
    ("{{ ['camera.porch'] | map(fn) | list }}", set(), set(), True),
    (
        "{% block b %}{{ states('light.kitchen') }}{% endblock %}{{ self.b() }}",
        {"light.kitchen"},
        set(),
        False,
    ),
    ("{{ is_state('CAMERA.PORCH', 'on') }}", {"camera.porch"}, set(), False),
    ("{{ states({'k': 'camera.porch'}.get('k')) }}", {"camera.porch"}, set(), False),
    (
        "{% set ns = namespace({'e': 'camera.porch'}) %}{{ states(ns.e) }}",
        {"camera.porch"},
        set(),
        False,
    ),
    ("{{ (states.camera.porch.entity_id) | states }}", {"camera.porch"}, set(), False),
    (
        "{{ area_entities('Porch') | map('states') | list }}",
        {"camera.porch"},
        set(),
        False,
    ),
]


@pytest.mark.parametrize(("source", "entities", "domains", "every"), PRECISE)
async def test_a_bounded_read_is_named_exactly(
    hass: HomeAssistant, source: str, entities: set[str], domains: set[str], every: bool
) -> None:
    await home(hass)
    reads = tm.analyze(hass, source)
    assert reads.all_states is every, reads
    if not every:
        assert reads.entities == entities, reads
        assert reads.domains == domains, reads
    for guard in (True, False):
        assert contained(reads, observed(hass, source, {"g": guard, "x": "porch"}))


async def test_an_id_producer_is_a_dependency_even_when_it_returns_nothing(
    hass: HomeAssistant,
) -> None:
    await home(hass)
    reads = tm.analyze(hass, "{{ label_entities('nothing') | map('states') | list }}")
    assert "label:nothing" in reads.deps
    assert not reads.all_states
    reads = tm.analyze(hass, "{{ area_entities(x) | map('states') | list }}")
    assert "area:*" in reads.deps
    assert reads.all_states


async def test_input_variables_carry_what_they_hold(hass: HomeAssistant) -> None:
    await home(hass)
    trigger = tm.InputSpec(ids=frozenset({"camera.porch"}))
    reads = tm.analyze(
        hass,
        "{{ trigger.to_state.state }}{{ states(trigger.entity_id) }}",
        {"trigger": trigger},
    )
    assert reads.entities == {"camera.porch"}
    assert not reads.all_states
    reads = tm.analyze(hass, "{{ states(trigger.event.data.x) }}", {"trigger": trigger})
    assert reads.all_states


async def test_an_included_and_an_extended_template_are_walked(
    hass: HomeAssistant,
) -> None:
    await home(hass)
    loader = tm.environment(hass).loader
    loader.sources = {  # type: ignore[union-attr]
        "a.jinja": "{{ states('camera.porch') }}",
        "b.jinja": "{% block x %}{% endblock %}{{ states('light.kitchen') }}",
    }
    reads = tm.analyze(hass, "{% include 'a.jinja' %}")
    assert reads.entities == {"camera.porch"}
    assert "loader" in reads.deps
    reads = tm.analyze(
        hass,
        "{% extends 'b.jinja' %}{% block x %}{{ states('lock.front_door') }}{% endblock %}",
    )
    assert reads.entities == {"light.kitchen", "lock.front_door"}
    reads = tm.analyze(hass, "{% include name %}")
    assert reads.all_states


@pytest.mark.parametrize("source", ["{{ states(", "{% for %}"])
async def test_a_template_that_does_not_parse_is_opaque(
    hass: HomeAssistant, source: str
) -> None:
    reads = tm.analyze(hass, source)
    assert reads.all_states
    assert reads.opaque
