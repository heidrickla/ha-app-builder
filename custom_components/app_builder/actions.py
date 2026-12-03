"""The actions a helper, an owned script or an owned automation may run (architecture section 5).

A helper such as a template switch acts through action steps kept in its options, and an
owned script or automation through the steps of its own configuration. The steps are found
by Home Assistant's own recogniser, and each is one of three things: a service call, which
is judged by the same rules as a direct call (`rules.service_reasons`); a step that runs
nothing of its own or only holds other steps (a condition, a delay, `choose`, `if`,
`repeat`), whose nested steps are judged in turn; or any other kind (an event, a scene, a
device action), which is off the list. A helper follows a service call only in the shape
below; a helper that has a step off the list counts as sensitive and needs a grant, and an
owned configuration with one is refused at publish.

`split_step` is the one judge of a call step's form. A helper's step may render a template
only as the value of a data field that names no entity: what the template reads
(`templates.analyze`) is then followed like an entity the step names, so acting on the
helper is judged by it. A template in the service, the target, an entity field or a data
key puts the step off the list. An owned configuration is judged by `owned.py` instead.
"""

from __future__ import annotations

from collections.abc import Callable, Iterator, Mapping
from dataclasses import dataclass, field
from typing import Any, Final

from homeassistant.core import valid_entity_id
from homeassistant.helpers import config_validation as cv

from . import rules
from .templates import has_template

Descriptions = Mapping[str, Mapping[str, Mapping[str, Any]]]
# The entities a template can read, or None when they have no bound.
TemplateReads = Callable[[str], set[str] | None]

CALL: Final = cv.SCRIPT_ACTION_CALL_SERVICE
# Steps that hold other steps: choose, if, parallel, repeat and a bare sequence.
CONTAINERS: Final = frozenset(
    {
        cv.SCRIPT_ACTION_CHOOSE,
        cv.SCRIPT_ACTION_IF,
        cv.SCRIPT_ACTION_PARALLEL,
        cv.SCRIPT_ACTION_REPEAT,
        cv.SCRIPT_ACTION_SEQUENCE,
    }
)
# Steps that run no service: they test, wait, set a variable or end the run.
INERT: Final = frozenset(
    {
        cv.SCRIPT_ACTION_CHECK_CONDITION,
        cv.SCRIPT_ACTION_DELAY,
        cv.SCRIPT_ACTION_WAIT_FOR_TRIGGER,
        cv.SCRIPT_ACTION_WAIT_TEMPLATE,
        cv.SCRIPT_ACTION_VARIABLES,
        cv.SCRIPT_ACTION_STOP,
        cv.SCRIPT_ACTION_SET_CONVERSATION_RESPONSE,
    }
)
# The keys of a service step on the list. A key outside them (data_template,
# response_variable, service_template, and every other form) is off the list.
STEP_KEYS: Final = frozenset(
    {
        "action",
        "service",
        "target",
        "entity_id",
        "data",
        "alias",
        "enabled",
        "continue_on_error",
        "metadata",
    }
)


@dataclass
class Scan:
    """What the steps of one config entry's options come to."""

    # The plain entity ids the allowed steps act on.
    entity_ids: set[str] = field(default_factory=set)
    # A step is off the list, so what the entry does cannot be followed.
    closed: bool = False


def holds_template(value: Any) -> bool:
    """Whether any text in the value, or any mapping key, would be rendered as a template."""
    if isinstance(value, str):
        return has_template(value)
    if isinstance(value, Mapping):
        return any(holds_template(k) or holds_template(v) for k, v in value.items())
    if isinstance(value, list | tuple):
        return any(holds_template(v) for v in value)
    return False


def plain_ids(value: Any) -> set[str] | None:
    """The ids of one entity id or a non-empty list of them; None for anything else.

    `all`, `none`, a registry id, a joined list, upper case and a template are not plain.
    """
    items = value if isinstance(value, list) else [value]
    if not items or not all(
        isinstance(i, str) and valid_entity_id(i) and not has_template(i) for i in items
    ):
        return None
    return set(items)


def step_kind(value: Mapping[str, Any]) -> str | None:
    """The kind of action the script engine runs for the mapping; None when it is no step.

    A mapping that names two kinds is `ambiguous`: the engine picks one by its own order,
    so neither is trusted.
    """
    try:
        kind = cv.determine_script_action(dict(value))
    except ValueError:
        return None
    kinds = {cv.ACTIONS_MAP[key] for key in cv.ACTIONS_SET.intersection(value)}
    return "ambiguous" if len(kinds) > 1 else kind


def steps(value: Any, *, root: bool = False) -> Iterator[tuple[str, Mapping[str, Any]]]:
    """Every step that must be judged, as (kind, step): a service call, or one off the list.

    A step that only holds other steps, or runs nothing, is walked through and judged by
    what is inside it. The root mapping is not a step (a helper's options hold a
    `device_id` of their own).
    """
    if isinstance(value, Mapping):
        kind = None if root else step_kind(value)
        if kind == CALL or (kind is not None and kind not in CONTAINERS | INERT):
            yield kind, value
            return
        for inner in value.values():
            yield from steps(inner)
    elif isinstance(value, list | tuple):
        for inner in value:
            yield from steps(inner)


@dataclass(frozen=True)
class Call:
    """A service step as the script engine merges it."""

    service: str
    data: Mapping[str, Any]
    target: Mapping[str, Any]


TEMPLATE_REASON: Final = "it holds a template, which Home Assistant would render"


def _templates_only_in_data_values(step: Mapping[str, Any]) -> bool:
    data = step.get("data")
    if not isinstance(data, Mapping) or any(holds_template(k) for k in data):
        return False
    return not any(
        holds_template(k) or holds_template(v) for k, v in step.items() if k != "data"
    )


def split_step(step: Mapping[str, Any], *, value_templates: bool = False) -> Call | str:
    """The call a service step makes, or the reason the step is off the list.

    This is the one judge of a step's form. A template puts the step off the list in any
    position (a key or a value, in the data, the target, the service name or an option of
    the step), except, with `value_templates`, a value in the data, which the caller judges.
    """
    if holds_template(step) and not (
        value_templates and _templates_only_in_data_values(step)
    ):
        return TEMPLATE_REASON
    if extra := sorted(set(step) - STEP_KEYS):
        return (
            f"it has `{rules.shorten(str(extra[0]))}`, which is not a field of a call"
        )
    if ("action" in step) == ("service" in step):
        return "it names its service in `action` or `service`, not both or neither"
    name = step.get("action", step.get("service"))
    if not isinstance(name, str) or rules.parse_entity(name) is None:
        return "its service is not a plain `domain.service` name"
    if not all(
        isinstance(step.get(k, True), bool) for k in ("enabled", "continue_on_error")
    ):
        return "`enabled` and `continue_on_error` are true or false"
    data, target = step.get("data"), step.get("target")
    if data is not None and not isinstance(data, Mapping):
        return "its `data` is not a mapping"
    if target is not None and not isinstance(target, Mapping):
        return "its `target` is not a mapping"
    merged = dict(data or {})
    if "entity_id" in step:
        merged["entity_id"] = step["entity_id"]
    return Call(name, merged, dict(target or {}))


def _template_ids(value: Any, template_reads: TemplateReads | None) -> set[str] | None:
    """What the templates in a value read; None when one has no bound."""
    if template_reads is None:
        return None
    if isinstance(value, str):
        return template_reads(value) if has_template(value) else set()
    if isinstance(value, list | tuple):
        ids: set[str] = set()
        for inner in value:
            if (found := _template_ids(inner, template_reads)) is None:
                return None
            ids |= found
        return ids
    if isinstance(value, Mapping):
        return _template_ids([*value.values()], template_reads)
    return set()


def _data_ids(
    desc: Mapping[str, Any],
    data: Mapping[str, Any],
    template_reads: TemplateReads | None = None,
) -> set[str] | None:
    """The entity ids a helper step's data names, with what its templates read; None when a
    field names entities in a shape the helper cannot be followed through.

    An `entity_id` or entity field holds plain ids; a field of another resolving selector
    (a device, an area, a whole target) or a template in a field that names entities is off
    the list. Any other field passes as Home Assistant takes it, and what a template in it
    reads is followed like a named entity.
    """
    kinds = rules.flat_fields(desc)
    ids: set[str] = set()
    for key, value in data.items():
        how = "entity" if key == "entity_id" else rules.resolving(kinds.get(key))
        if how == "entity" and not holds_template(value):
            if (found := plain_ids(value)) is None:
                return None
            ids |= found
        elif how is not None:
            return None
        elif holds_template(value):
            if (found := _template_ids(value, template_reads)) is None:
                return None
            ids |= found
    return ids


def _target_ids(target: Mapping[str, Any]) -> set[str] | None:
    """The ids of a step's target: only `entity_id`, plain."""
    if not target:
        return set()
    if set(target) != {"entity_id"}:
        return None
    return plain_ids(target["entity_id"])


def step_ids(
    descriptions: Descriptions,
    step: Mapping[str, Any],
    template_reads: TemplateReads | None = None,
) -> set[str] | None:
    """The plain entity ids a helper follows a service step to; None when it is off the list.

    The step is judged first by `rules.service_reasons`, the decision a direct call gets: a
    step whose service needs a grant of its own is not followed. Its entities are then
    followed when the target and every field that names entities are plain ids, with what
    the templates of its other fields read.
    """
    call = split_step(step, value_templates=template_reads is not None)
    if isinstance(call, str):
        return None
    domain, name = rules.parse_entity(call.service) or ("", "")
    if domain in rules.PROXY_DOMAINS:
        return None
    desc = descriptions.get(domain, {}).get(name)
    if desc is None or rules.service_reasons(call.service, desc):
        return None
    ids: set[str] = set()
    for found in (_target_ids(call.target), _data_ids(desc, call.data, template_reads)):
        if found is None:
            return None
        ids |= found
    return ids or None


def scan_actions(
    descriptions: Descriptions,
    options: Mapping[str, Any],
    template_reads: TemplateReads | None = None,
) -> Scan:
    """Every action step in a helper's options, followed or marked closed."""
    scan = Scan()
    for kind, step in steps(options, root=True):
        found = step_ids(descriptions, step, template_reads) if kind == CALL else None
        if found is None:
            scan.closed = True
        else:
            scan.entity_ids |= found
    return scan
