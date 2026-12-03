"""What an owned automation or script reads and does, and whether it may (architecture section 5).

An owned configuration runs without a user, on the app's authority, for the app's whole
audience. It is read as Home Assistant validated it, blueprint inputs substituted, into one
`Analysis`: what it reads (its triggers, conditions and every template, through
`templates.analyze`), what it does (each step as an `Effect`), the grant items only an owned
configuration can need, and what the answer depends on. `judge` decides it with the one read
rule for every read and `check_call` for every call, whose data, templates included, goes to
Home Assistant as written; an effect off the list needs a grant, it is never refused
outright.

Grant items an owned configuration can need, besides the access rows:
  `*`                        it reads every state (an unbounded template or trigger)
  `trigger:conversation`     a conversation trigger (every one, until shown disjoint)
  `trigger:event:call_service`  an event trigger on service calls
  `trigger:<platform>`       a trigger platform the table below has not reviewed
  `event:<type>`             it fires an event of this type (never rendered)
  `device:<device id>`       it runs a device action
  `step:<kind>`              a step kind the walk does not know
  `step:computed-service`    a call step whose service is rendered from a template
  `step:computed-target`     a call step whose target, or an entity field of its data, is
                             rendered from a template
"""

from __future__ import annotations

import hashlib
import json
from collections.abc import Callable, Collection, Iterator, Mapping
from dataclasses import dataclass, field, replace
from typing import Any, Final

import probatio as vol
from homeassistant.components.automation.config import (
    async_validate_config_item as validate_automation,
)
from homeassistant.components.script.config import (
    async_validate_config_item as validate_script,
)
from homeassistant.core import HomeAssistant, valid_entity_id
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers import config_validation as cv
from homeassistant.helpers import entity_registry as er
from homeassistant.helpers import target as target_helpers
from homeassistant.helpers.script_variables import ScriptVariables
from homeassistant.helpers.template import Template

from . import rules, templates
from .descriptions import home_descriptions
from .enforce import (
    check_call,
    check_service,
    effective_access,
    granted_items,
    read_needs,
    read_refusal,
)
from .errors import AppError
from .reads import dependency_keys, expand_reads, source_keys

PROXY_SERVICE: Final = "app_builder.call"
# The grant item of a call step whose service is rendered from a template.
COMPUTED_SERVICE: Final = "step:computed-service"
# The grant item of a call step whose target is rendered from a template: the step's service
# may act on any entity it takes.
COMPUTED_TARGET: Final = "step:computed-target"
OWNED_ITEM_PREFIXES: Final = ("trigger:", "event:", "device:", "step:")
# Trigger platforms whose reads the walk knows, by how they are read.
TRIGGER_PLATFORMS: Final[Mapping[str, str]] = {
    "state": "entities",
    "numeric_state": "numeric",
    "template": "template",
    "event": "event",
    "homeassistant": "none",
    "time": "time",
    "time_pattern": "none",
    "sun": "none",
    "zone": "zone",
    "geo_location": "geo_location",
    "device": "device",
    "calendar": "calendar",
    "conversation": "grant",
    "persistent_notification": "none",
    "tag": "none",
    "mqtt": "none",
}
# Condition types whose reads the walk knows; a template anywhere is read through M2.
CONDITION_TYPES: Final[Mapping[str, str]] = {
    "and": "nested",
    "or": "nested",
    "not": "nested",
    "state": "entities",
    "numeric_state": "numeric",
    "template": "none",
    "time": "time",
    "sun": "none",
    "zone": "zone",
    "trigger": "none",
    "device": "device",
}
# Events that carry states in their data.
STATE_EVENTS: Final = frozenset({"state_changed", "state_reported", "*"})
# Steps that only test, wait, hold other steps, set variables or end the run.
CONTROL_STEPS: Final = frozenset(
    {
        cv.SCRIPT_ACTION_CHECK_CONDITION,
        cv.SCRIPT_ACTION_DELAY,
        cv.SCRIPT_ACTION_WAIT_TEMPLATE,
        cv.SCRIPT_ACTION_WAIT_FOR_TRIGGER,
        cv.SCRIPT_ACTION_VARIABLES,
        cv.SCRIPT_ACTION_STOP,
        cv.SCRIPT_ACTION_CHOOSE,
        cv.SCRIPT_ACTION_IF,
        cv.SCRIPT_ACTION_PARALLEL,
        cv.SCRIPT_ACTION_REPEAT,
        cv.SCRIPT_ACTION_SEQUENCE,
    }
)


@dataclass
class Effect:
    """One thing a step does: a call, a call through `app_builder.call`, or an effect off the list."""

    kind: str  # "call", "computed", "proxy", "response" or "grant"
    path: str
    service: str | None = None
    data: Mapping[str, Any] = field(default_factory=dict)
    target: Mapping[str, Any] = field(default_factory=dict)
    item: str | None = None
    step_id: str | None = None


@dataclass
class Analysis:
    """What one owned configuration reads and does."""

    domain: str
    unique_id: str
    entity_id: str
    reads: templates.Reads = field(default_factory=templates.Reads)
    effects: list[Effect] = field(default_factory=list)
    needs: set[str] = field(default_factory=set)
    problems: list[str] = field(default_factory=list)
    # The app_builder.call steps it holds: step id, then the service it was reviewed for.
    steps: dict[str, str] = field(default_factory=dict)
    fingerprint: str = ""

    @property
    def needed_items(self) -> set[str]:
        """Every grant item this configuration needs beyond the access rows."""
        items = set(self.needs)
        items |= {e.item for e in self.effects if e.kind == "grant" and e.item}
        if self.reads.all_states:
            items.add("*")
        return items


def fingerprint(entity: Any) -> str:
    """What identifies the configuration an entity runs: its loaded config and blueprint inputs."""
    blob = json.dumps(
        [
            getattr(entity, "raw_config", None),
            getattr(entity, "_blueprint_inputs", None),
        ],
        sort_keys=True,
        default=str,
    )
    return hashlib.sha256(blob.encode()).hexdigest()


def loaded_entity(hass: HomeAssistant, domain: str, unique_id: str) -> Any:
    """The automation or script entity Home Assistant loaded with this unique id."""
    component = hass.data.get(domain)
    for entity in getattr(component, "entities", ()):
        if entity.unique_id == unique_id:
            return entity
    return None


async def analyze_entity(hass: HomeAssistant, domain: str, entity: Any) -> Analysis:
    """Validate the configuration an entity loaded and analyse it."""
    raw = getattr(entity, "raw_config", None)
    if not isinstance(raw, Mapping) or not getattr(entity, "available", True):
        analysis = Analysis(domain, str(entity.unique_id), entity.entity_id)
        analysis.problems.append(f"`{entity.entity_id}` has no valid configuration")
    else:
        analysis = await analyze_config(
            hass, domain, str(entity.unique_id), entity.entity_id, raw
        )
    analysis.fingerprint = fingerprint(entity)
    return analysis


async def analyze_config(
    hass: HomeAssistant,
    domain: str,
    unique_id: str,
    entity_id: str,
    raw: Mapping[str, Any],
) -> Analysis:
    """Validate a configuration as Home Assistant loads it and analyse it."""
    analysis = Analysis(domain, unique_id, entity_id)
    validated: Mapping[str, Any] | None
    try:
        if domain == "automation":
            validated = await validate_automation(hass, analysis.unique_id, dict(raw))
        else:
            validated = await validate_script(hass, analysis.unique_id, dict(raw))
    except (vol.Invalid, HomeAssistantError, ValueError) as err:
        analysis.problems.append(f"`{entity_id}` does not validate: {err}")
        return analysis
    if validated is None:
        analysis.problems.append(f"`{entity_id}` does not validate")
        return analysis
    _Walker(hass, analysis).config(dict(validated))
    return analysis


# ---- the walk


def _text(value: Any) -> Any:
    """A validated value with static templates as their text."""
    if isinstance(value, Template):
        return value.template
    if isinstance(value, Mapping):
        return {_text(k): _text(v) for k, v in value.items()}
    if isinstance(value, list | tuple):
        return [_text(v) for v in value]
    return value


def _dynamic(value: Any) -> bool:
    """Whether a validated value holds a template Home Assistant renders."""
    if isinstance(value, Template):
        return not value.is_static
    if isinstance(value, ScriptVariables):
        return _dynamic(value.variables)
    if isinstance(value, Mapping):
        return any(_dynamic(k) or _dynamic(v) for k, v in value.items())
    if isinstance(value, list | tuple):
        return any(_dynamic(v) for v in value)
    return False


def _templates_in(value: Any) -> Iterator[Template]:
    if isinstance(value, Template):
        if not value.is_static:
            yield value
    elif isinstance(value, ScriptVariables):
        yield from _templates_in(value.variables)
    elif isinstance(value, Mapping):
        for k, v in value.items():
            yield from _templates_in(k)
            yield from _templates_in(v)
    elif isinstance(value, list | tuple):
        for v in value:
            yield from _templates_in(v)


def _ids(value: Any) -> list[str]:
    items = value if isinstance(value, list | tuple) else [value]
    return [
        i.lower() for i in items if isinstance(i, str) and valid_entity_id(i.lower())
    ]


def _flat(part: Mapping[str, Any]) -> Mapping[str, Any]:
    """A trigger or condition with its `options` at the top, where older forms keep them.

    Home Assistant moves a legacy zone, sun or calendar part's fields into `options`.
    """
    options = part.get("options")
    return {**part, **options} if isinstance(options, Mapping) else part


def _option_ids(value: Any) -> set[str]:
    """Every entity id in the options of a target trigger or condition, at any depth."""
    if isinstance(value, Mapping):
        return {i for inner in value.values() for i in _option_ids(_text(inner))}
    if isinstance(value, list | tuple):
        return {i for inner in value for i in _option_ids(_text(inner))}
    return set(_ids(_text(value)))


class _Walker:
    """Fills one `Analysis` from a validated configuration."""

    def __init__(self, hass: HomeAssistant, analysis: Analysis) -> None:
        self.hass = hass
        self.out = analysis
        self.reads = analysis.reads
        # The entity ids `trigger` and `wait.trigger` can carry; None when unbounded.
        self.trigger_ids: set[str] | None = set()
        self.wait_ids: set[str] | None = set()
        self.trigger_reads = templates.Reads()
        self.numeric: set[str] = set()
        # Every name the configuration sets (variables, response variables, script
        # fields), with the values it can be set to.
        self.assigned: dict[str, templates.Val] = {}

    def config(self, config: dict[str, Any]) -> None:
        domain = self.out.domain
        if domain == "automation":
            for index, trigger in enumerate(config.get("triggers", [])):
                self.trigger(trigger, f"triggers.{index}", wait=False)
            for index, condition in enumerate(config.get("conditions", [])):
                self.condition(condition, f"conditions.{index}")
            actions = config.get("actions", [])
        else:
            actions = config.get("sequence", [])
        for key in ("variables", "trigger_variables"):
            self.assign_variables(config.get(key))
        if isinstance(fields := config.get("fields"), Mapping):
            for name in fields:
                self.assign(str(name), templates.V_DATA)  # the caller's values
        self.actions(actions, "actions")
        self.read_templates(config)

    # ---- reads

    def entity(self, entity_id: str) -> None:
        self.reads.entities.add(entity_id)

    def device_entities(self, device_id: Any) -> set[str]:
        if not isinstance(device_id, str):
            self.reads.all_states = True
            self.reads.opaque.add("a device named by a template")
            return set()
        self.reads.deps.add(f"device:{device_id}")
        entries = er.async_entries_for_device(
            er.async_get(self.hass), device_id, include_disabled_entities=True
        )
        found = {e.entity_id for e in entries}
        self.reads.entities |= found
        return found

    def target_entities(self, target: Any) -> set[str]:
        """The entities a target names, resolved now; a templated target reads every state."""
        if not isinstance(target, Mapping) or _dynamic(target):
            self.reads.all_states = True
            self.reads.opaque.add("a target named by a template")
            return set()
        self.reads.deps.add("registry")
        plain = _text(target)
        if "exclude" in plain:
            self.out.problems.append(
                f"`{self.out.entity_id}` has a target with exclusions, which App Builder cannot check"
            )
            return set()
        selection = target_helpers.TargetSelection(
            {k: v if isinstance(v, list) else [v] for k, v in plain.items()}
        )
        referenced = target_helpers.async_extract_referenced_entity_ids(
            self.hass, selection, True
        )
        found = {*_ids(plain.get("entity_id", [])), *referenced.referenced}
        found |= referenced.indirectly_referenced
        found = {e for e in found if isinstance(e, str) and valid_entity_id(e)}
        self.reads.entities |= found
        return found

    def carried(self, ids: set[str] | None, *, wait: bool) -> None:
        current = self.wait_ids if wait else self.trigger_ids
        merged = None if ids is None or current is None else current | ids
        if wait:
            self.wait_ids = merged
        else:
            self.trigger_ids = merged

    def trigger(self, trigger: Mapping[str, Any], path: str, *, wait: bool) -> None:
        platform = str(trigger.get("platform", trigger.get("trigger", "")))
        how = TRIGGER_PLATFORMS.get(platform)
        if how is None and "." in platform and "target" in trigger:
            how = "target"
        if how != "target":
            trigger = _flat(trigger)
        match how:
            case "entities" | "numeric":
                ids = set(_ids(trigger.get("entity_id")))
                self.reads.entities |= ids
                if how == "numeric":
                    self.numeric |= ids
                    for key in ("above", "below"):
                        self.reads.entities |= set(_ids(trigger.get(key)))
                self.carried(ids, wait=wait)
            case "template":
                template = trigger.get("value_template")
                if isinstance(template, Template):
                    read = templates.analyze(self.hass, template.template)
                    self.trigger_reads.merge(read)
                    self.carried(
                        None if read.all_states else expand_reads(self.hass, read),
                        wait=wait,
                    )
            case "event":
                self.event_trigger(trigger, wait=wait)
            case "time":
                for at in (
                    trigger.get("at", [])
                    if isinstance(trigger.get("at"), list)
                    else [trigger.get("at")]
                ):
                    if isinstance(at, Mapping):
                        at = at.get("entity_id")
                    self.reads.entities |= set(_ids(at))
            case "zone" | "geo_location":
                self.reads.entities |= set(_ids(trigger.get("zone")))
                if how == "zone":
                    ids = set(_ids(trigger.get("entity_id")))
                    self.reads.entities |= ids
                    self.carried(ids, wait=wait)
                else:
                    self.reads.domains.add("geo_location")
                    self.carried(None, wait=wait)
            case "device":
                found = self.device_entities(trigger.get("device_id"))
                if (entity := trigger.get("entity_id")) is not None:
                    resolved = er.async_resolve_entity_id(
                        er.async_get(self.hass), entity
                    )
                    found |= {resolved} if resolved else set()
                    self.reads.entities |= found
                self.carried(found, wait=wait)
            case "calendar":
                self.reads.entities |= set(_ids(trigger.get("entity_id")))
            case "target":
                found = self.target_entities(trigger.get("target"))
                self.reads.entities |= _option_ids(trigger.get("options"))
                self.carried(found, wait=wait)
            case "grant":
                self.out.needs.add(f"trigger:{platform}")
            case "none":
                pass
            case _:
                self.out.needs.add(f"trigger:{platform}")
                self.reads.all_states = True
                self.reads.opaque.add(
                    f"the `{platform}` trigger, which is not reviewed"
                )
                self.carried(None, wait=wait)

    def event_trigger(self, trigger: Mapping[str, Any], *, wait: bool) -> None:
        types: set[str] = set()
        for value in trigger.get("event_type", []):
            if isinstance(value, Template) and not value.is_static:
                types.add("*")
            else:
                types.add(str(_text(value)))
        data = trigger.get("event_data") or {}
        if "call_service" in types or "*" in types:
            self.out.needs.add("trigger:event:call_service")
        if types & STATE_EVENTS:
            bound = set(_ids(data.get("entity_id"))) if not _dynamic(data) else set()
            if bound:
                # The trigger filters on event_data before it delivers the event.
                self.reads.entities |= bound
                self.carried(bound, wait=wait)
            else:
                self.reads.all_states = True
                self.reads.opaque.add("an event trigger on every state change")
                self.carried(None, wait=wait)

    def condition(self, condition: Any, path: str) -> None:
        if isinstance(condition, Template):
            return  # read with every other template
        if not isinstance(condition, Mapping):
            self.reads.all_states = True
            self.reads.opaque.add(f"a condition at {path} the walk does not know")
            return
        kind = str(condition.get("condition", ""))
        how = CONDITION_TYPES.get(kind)
        if how is None and "." in kind and "target" in condition:
            self.target_entities(condition.get("target"))
            self.reads.entities |= _option_ids(condition.get("options"))
            return
        condition = _flat(condition)
        match how:
            case "nested":
                for index, inner in enumerate(condition.get("conditions", [])):
                    self.condition(inner, f"{path}.conditions.{index}")
            case "entities" | "numeric":
                ids = set(_ids(condition.get("entity_id")))
                self.reads.entities |= ids
                if how == "numeric":
                    self.numeric |= ids
                    for key in ("above", "below"):
                        self.reads.entities |= set(_ids(condition.get(key)))
            case "time":
                for key in ("after", "before"):
                    self.reads.entities |= set(_ids(condition.get(key)))
            case "zone":
                for key in ("entity_id", "zone"):
                    self.reads.entities |= set(_ids(condition.get(key)))
            case "device":
                self.device_entities(condition.get("device_id"))
                if (entity := condition.get("entity_id")) is not None:
                    resolved = er.async_resolve_entity_id(
                        er.async_get(self.hass), entity
                    )
                    if resolved:
                        self.entity(resolved)
            case "none":
                pass
            case _:
                self.reads.all_states = True
                self.reads.opaque.add(f"the `{kind}` condition, which is not reviewed")

    # ---- steps

    def actions(self, actions: Any, path: str) -> None:
        for index, step in enumerate(
            actions if isinstance(actions, list) else [actions]
        ):
            self.step(step, f"{path}.{index}")

    def step(self, step: Any, path: str) -> None:
        if not isinstance(step, Mapping):
            self.grant(path, "step:unknown")
            return
        try:
            kind = cv.determine_script_action(dict(step))
        except ValueError:
            self.grant(path, "step:unknown")
            return
        match kind:
            case cv.SCRIPT_ACTION_CALL_SERVICE:
                self.call(step, path)
            case cv.SCRIPT_ACTION_ACTIVATE_SCENE:
                scene = _text(step.get("scene"))
                self.out.effects.append(
                    Effect("call", path, "scene.turn_on", {}, {"entity_id": scene})
                )
            case cv.SCRIPT_ACTION_FIRE_EVENT:
                # The event type is plain text; Home Assistant never renders it.
                self.grant(path, f"event:{_text(step.get('event'))}")
            case cv.SCRIPT_ACTION_DEVICE_AUTOMATION:
                device = step.get("device_id")
                self.device_entities(device)
                self.grant(path, f"device:{device if isinstance(device, str) else '*'}")
            case cv.SCRIPT_ACTION_SET_CONVERSATION_RESPONSE:
                self.out.effects.append(Effect("response", path))
            case cv.SCRIPT_ACTION_CHECK_CONDITION:
                self.condition(step, path)
            case cv.SCRIPT_ACTION_WAIT_FOR_TRIGGER:
                for index, trigger in enumerate(step.get("wait_for_trigger", [])):
                    self.trigger(trigger, f"{path}.wait_for_trigger.{index}", wait=True)
            case cv.SCRIPT_ACTION_CHOOSE:
                for index, option in enumerate(step.get("choose", [])):
                    for c, condition in enumerate(option.get("conditions", [])):
                        self.condition(
                            condition, f"{path}.choose.{index}.conditions.{c}"
                        )
                    self.actions(option.get("sequence", []), f"{path}.choose.{index}")
                if "default" in step:
                    self.actions(step["default"], f"{path}.default")
            case cv.SCRIPT_ACTION_IF:
                for c, condition in enumerate(step.get("if", [])):
                    self.condition(condition, f"{path}.if.{c}")
                for key in ("then", "else"):
                    if key in step:
                        self.actions(step[key], f"{path}.{key}")
            case cv.SCRIPT_ACTION_REPEAT:
                repeat = step.get("repeat", {})
                for key in ("while", "until"):
                    for c, condition in enumerate(repeat.get(key, [])):
                        self.condition(condition, f"{path}.repeat.{key}.{c}")
                self.actions(repeat.get("sequence", []), f"{path}.repeat")
            case cv.SCRIPT_ACTION_PARALLEL:
                for index, branch in enumerate(step.get("parallel", [])):
                    inner = (
                        branch.get("sequence", branch)
                        if isinstance(branch, Mapping)
                        else branch
                    )
                    self.actions(inner, f"{path}.parallel.{index}")
            case cv.SCRIPT_ACTION_SEQUENCE:
                self.actions(step.get("sequence", []), f"{path}.sequence")
            case cv.SCRIPT_ACTION_VARIABLES:
                self.assign_variables(step.get("variables"))
            case _ if kind in CONTROL_STEPS:
                pass
            case _:
                self.grant(path, f"step:{kind}")

    def grant(self, path: str, item: str) -> None:
        self.out.effects.append(Effect("grant", path, item=item))

    def assign(self, name: str, value: templates.Val) -> None:
        self.assigned[name] = self.assigned.get(name, templates.EMPTY) | value

    def assign_variables(self, value: Any) -> None:
        """A variables block: each name may hold its value, or what a caller passed."""
        if not isinstance(value, ScriptVariables):
            return
        for name, inner in value.variables.items():
            self.assign(
                str(name),
                templates.V_DATA
                | (
                    templates.EMPTY
                    if _dynamic(inner)
                    else templates.const(_text(inner))
                ),
            )

    def call(self, step: Mapping[str, Any], path: str) -> None:
        if (response := step.get("response_variable")) is not None:
            # What a service answers is any data, never a state object.
            self.assign(str(response), templates.V_DATA)
        service = step.get("action", step.get("service"))
        if isinstance(service, Template) and not service.is_static:
            # Any service at all, so no check can bound it: only the grant covers it.
            self.grant(path, COMPUTED_SERVICE)
            return
        service = str(_text(service))
        raw_data, raw_target = step.get("data") or {}, step.get("target") or {}
        whole = isinstance(raw_data, Mapping) and isinstance(raw_target, Mapping)
        data = dict(raw_data) if isinstance(raw_data, Mapping) else {}
        if "entity_id" in step:
            data["entity_id"] = step["entity_id"]
        if service == PROXY_SERVICE:
            if whole:
                self.proxy(data, path)
            else:
                self.out.problems.append(
                    f"`{self.out.entity_id}` step {path}: the data of an "
                    f"`{PROXY_SERVICE}` step is a mapping"
                )
            return
        if (
            not whole
            or "data_template" in step
            or _dynamic(raw_target)
            or any(
                _dynamic(k) or (k in rules.TARGET_KEYS and _dynamic(v))
                for k, v in data.items()
            )
        ):
            # A template picks what the step acts on: only the grant covers it.
            self.out.effects.append(Effect("computed", path, service))
            return
        self.out.effects.append(
            Effect("call", path, service, _text(data), _text(raw_target))
        )

    def proxy(self, data: Mapping[str, Any], path: str) -> None:
        """An `app_builder.call` step: its service and step id are plain, its values may render."""
        step_id, service = data.get("step_id"), data.get("service")
        if _dynamic(step_id) or _dynamic(service) or _dynamic(data.get("app_id")):
            self.out.problems.append(
                f"`{self.out.entity_id}` step {path}: `app_id`, `step_id` and `service` "
                "of an app_builder.call step are plain text"
            )
            return
        step_id, service = str(_text(step_id)), str(_text(service))
        if step_id in self.out.steps:
            self.out.problems.append(
                f"`{self.out.entity_id}` has two app_builder.call steps with id `{step_id}`"
            )
            return
        self.out.steps[step_id] = service
        self.out.effects.append(
            Effect(
                "proxy",
                path,
                service,
                _text(data.get("data") or {}),
                _text(data.get("target") or {}),
                step_id=step_id,
                item=str(_text(data.get("app_id"))),
            )
        )

    # ---- templates

    def read_templates(self, config: Mapping[str, Any]) -> None:
        """Every template the configuration renders, read through `templates.analyze`.

        A name nothing here sets may still be handed in when the run starts (a script's
        caller, a newer Home Assistant), so it is any plain data.
        """
        inputs = self.inputs()
        seen: set[int] = set()
        for template in _templates_in(config):
            if id(template) in seen:
                continue
            seen.add(id(template))
            self.reads.merge(
                templates.analyze(self.hass, template.template, inputs, open_names=True)
            )
        self.reads.merge(self.trigger_reads)

    def inputs(self) -> dict[str, templates.InputSpec]:
        """The variables Home Assistant gives the configuration's templates."""
        data = templates.InputSpec(value=templates.V_DATA)

        def carrying(ids: set[str] | None) -> templates.InputSpec:
            return templates.InputSpec(
                ids=frozenset(ids) if ids is not None else None,
                reads=self.trigger_reads,
            )

        inputs: dict[str, templates.InputSpec] = {
            "trigger": carrying(self.trigger_ids),
            "wait": carrying(self.wait_ids),
            "this": templates.InputSpec(
                value=frozenset({templates.StateOf(entity=self.out.entity_id)})
            ),
            "state": templates.InputSpec(
                value=frozenset(templates.StateOf(entity=e) for e in self.numeric)
            ),
            "context": data,
            "repeat": data,
            "value": data,
            "value_json": data,
        }
        # A set name holds what Home Assistant gives it until it is set, then its value.
        for name, value in self.assigned.items():
            given = inputs.get(name)
            if given is None:
                inputs[name] = templates.InputSpec(value=value)
            else:
                held = (
                    given.value
                    if given.value is not None
                    else frozenset({templates.Input(name)})
                )
                inputs[name] = replace(given, value=held | value)
        return inputs


# ---- the judge


async def audience(
    hass: HomeAssistant,
    record: Mapping[str, Any],
    may_open: Callable[[Mapping[str, Any], Any], bool],
) -> frozenset[str]:
    """Every user who may open the app: an owned run acts for all of them."""
    return frozenset(
        u.id for u in await hass.auth.async_get_users() if may_open(record, u)
    )


def is_owned_item(item: str) -> bool:
    return item == "*" or item.startswith(OWNED_ITEM_PREFIXES)


@dataclass
class Verdict:
    """Why a configuration may not run (empty when it may), and what that rests on.

    `deps` are the gate's keys (`gate.py`): a change with one of them makes it stale.
    """

    problems: list[str] = field(default_factory=list)
    deps: frozenset[str] = frozenset({"*"})
    # What a grant would cover for every problem, found by the checks that raised them; None
    # when a problem is one no grant clears.
    needs: rules.Needs | None = field(default_factory=rules.Needs)


async def judge(
    hass: HomeAssistant,
    record: Mapping[str, Any],
    analysis: Analysis,
    users: Collection[str],
) -> list[str]:
    """Why the configuration may not run for these users; empty when it may."""
    return (await verdict(hass, record, analysis, users)).problems


async def verdict(
    hass: HomeAssistant,
    record: Mapping[str, Any],
    analysis: Analysis,
    users: Collection[str],
) -> Verdict:
    """The judgement of one configuration for these users, with what it rests on and what a
    grant would cover."""
    problems = list(analysis.problems)
    found: rules.Needs | None = None if problems else rules.Needs()
    name = analysis.entity_id
    access = effective_access(hass, record)
    granted = granted_items(record, users)
    reads = analysis.reads
    deps = {f"entity:{o['entity_id']}" for o in record.get("owned", [])}
    deps |= dependency_keys(reads.deps)

    def needs_grant(item: str) -> bool:
        return not (item in access.get("sensitive", []) and item in granted)

    def need(more: rules.Needs | None) -> None:
        nonlocal found
        if found is not None and more is not None:
            found.merge(more)
        else:
            found = None

    def read(entity_id: str, why: str) -> None:
        if (
            refusal := read_refusal(hass, record, entity_id, users, access)
        ) is not None:
            problems.append(f"{why}: {refusal[1]}")
            need(read_needs(hass, record, entity_id, users, access))

    for entity_id in sorted(reads.entities):
        deps |= source_keys(hass, entity_id)
        read(entity_id, f"`{name}` reads `{entity_id}`")
    for domain in sorted(reads.domains):
        deps.add(f"domain:{domain}")
        if not any(
            (sel := rules.parse_sel(r)) is not None
            and (
                sel.kind == "all"
                or (
                    sel.kind == "domain" and sel.domain == domain and sel.detail is None
                )
            )
            for r in access.get("reads", [])
        ):
            problems.append(
                f"`{name}` reads every `{domain}` entity: add `{domain}.*` to the reads"
            )
            # With `domain.*` read, each entity still needs what a read of it needs.
            with_domain = {**access, "reads": [*access.get("reads", []), f"{domain}.*"]}
            need(rules.Needs(reads={f"{domain}.*"}))
            for entity_id in sorted(hass.states.async_entity_ids(domain)):
                need(read_needs(hass, record, entity_id, users, with_domain))
            continue
        for entity_id in sorted(hass.states.async_entity_ids(domain)):
            deps |= source_keys(hass, entity_id)
            if (
                refusal := read_refusal(hass, record, entity_id, users, access)
            ) is not None:
                problems.append(f"`{name}` reads every `{domain}` entity: {refusal[1]}")
                need(read_needs(hass, record, entity_id, users, access))
    if reads.all_states:
        why = "; ".join(sorted(reads.opaque)) or "a read with no bound"
        if "*" not in access.get("reads", []) or needs_grant("*"):
            problems.append(
                f"`{name}` reads every state ({why}): that needs the `*` read and an "
                "admin grant on `*`"
            )
            need(rules.Needs(reads={"*"}, sensitive={"*"}))
    for item in sorted(analysis.needs):
        if needs_grant(item):
            problems.append(f"`{name}` needs an admin grant on `{item}`")
            need(rules.Needs(sensitive={item}))
    for effect in analysis.effects:
        refused, rests, more = await _judge_effect(
            hass, record, analysis, effect, users, needs_grant
        )
        problems += refused
        deps |= rests
        if refused:
            need(more)
    return Verdict(problems, frozenset(deps), found if problems else rules.Needs())


async def _judge_effect(
    hass: HomeAssistant,
    record: Mapping[str, Any],
    analysis: Analysis,
    effect: Effect,
    users: Collection[str],
    needs_grant: Callable[[str], bool],
) -> tuple[list[str], frozenset[str], rules.Needs | None]:
    """Why one effect may not run, what the answer rests on, and what a grant would cover
    (None when no grant would let it run)."""
    name = analysis.entity_id
    none: frozenset[str] = frozenset()
    if effect.kind == "grant":
        assert effect.item is not None
        if needs_grant(effect.item):
            return (
                [
                    f"`{name}` step {effect.path} needs an admin grant on `{effect.item}`"
                ],
                none,
                rules.Needs(sensitive={effect.item}),
            )
        return [], none, rules.Needs()
    if effect.kind == "response":
        return [], none, rules.Needs()
    assert effect.service is not None
    if effect.kind == "proxy":
        if effect.item != record["app_id"]:
            return (
                [
                    f"`{name}` step {effect.path} calls for another app (`{effect.item}`)"
                ],
                none,
                None,
            )
        if effect.service not in record["manifest"]["access"].get("calls", []):
            return (
                [
                    f"`{name}` step {effect.path}: `{effect.service}` is not in the app's calls"
                ],
                none,
                rules.Needs(calls={effect.service}),
            )
        if _dynamic_text(effect.data) or _dynamic_text(effect.target):
            return [], none, rules.Needs()  # checked by the proxy service once rendered
    parsed = rules.parse_entity(effect.service)
    if parsed is None:
        return (
            [f"`{name}` step {effect.path}: `{effect.service}` is not a service"],
            none,
            None,
        )
    if effect.kind == "computed" or await _renders_target(hass, effect, parsed):
        return await _judge_computed(hass, record, name, effect, users, needs_grant)
    rests: set[str] = set()
    try:
        await check_call(
            hass,
            record,
            parsed[0],
            parsed[1],
            effect.data,
            effect.target,
            [],
            users=users,
            deps=rests,
        )
    except AppError as err:
        return (
            [f"`{name}` step `{effect.service}`: {err.message}"],
            frozenset(rests),
            err.needs,
        )
    return [], frozenset(rests), rules.Needs()


async def _renders_target(
    hass: HomeAssistant, effect: Effect, parsed: tuple[str, str]
) -> bool:
    """Whether a template renders a field of the step's data that names entities."""
    desc = (await home_descriptions(hass)).get(parsed[0], {}).get(parsed[1])
    kinds = rules.flat_fields(desc) if desc is not None else {}
    return any(
        rules.resolving(kinds.get(key)) is not None and _dynamic_text(value)
        for key, value in effect.data.items()
    )


async def _judge_computed(
    hass: HomeAssistant,
    record: Mapping[str, Any],
    name: str,
    effect: Effect,
    users: Collection[str],
    needs_grant: Callable[[str], bool],
) -> tuple[list[str], frozenset[str], rules.Needs | None]:
    """A step whose target a template picks: its service is checked as any call's is, and
    the grant on `step:computed-target` covers whatever it acts on."""
    assert effect.service is not None
    problems: list[str] = []
    found: rules.Needs | None = rules.Needs()
    if needs_grant(COMPUTED_TARGET):
        problems.append(
            f"`{name}` step {effect.path} renders the target of `{effect.service}` from "
            f"a template: that needs an admin grant on `{COMPUTED_TARGET}`"
        )
        found = rules.Needs(sensitive={COMPUTED_TARGET})
    try:
        await check_service(hass, record, effect.service, users=users)
    except AppError as err:
        problems.append(f"`{name}` step `{effect.service}`: {err.message}")
        if found is not None and err.needs is not None:
            found.merge(err.needs)
        else:
            found = None
    return problems, frozenset(), found


def _dynamic_text(value: Any) -> bool:
    if isinstance(value, str):
        return "{{" in value or "{%" in value or "{#" in value
    if isinstance(value, Mapping):
        return any(_dynamic_text(k) or _dynamic_text(v) for k, v in value.items())
    if isinstance(value, list | tuple):
        return any(_dynamic_text(v) for v in value)
    return False
