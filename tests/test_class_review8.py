"""Service-step classes, closed by mechanism and tested over what Home Assistant describes.

Class 1: one judge reads a service step for the helper path and the owned path. A helper
follows no step that holds a template. An owned step whose data values render a template is
the call it makes, its data passed as written; one whose target or an entity field of its
data renders a template needs the grant `step:computed-target`. The cases are generated from
the service descriptions of a home that loads every component, with a template in each
position a step has.

Class 2: a service that gives free text to a conversation or LLM agent that can act needs a
grant. The reviewed table is checked against the services Home Assistant ships, so a new
service of those integrations fails here until it is classified.

Class 3: the catalogue gives every service of core the decision its live description gets.
"""

from __future__ import annotations

import json
from collections.abc import Iterator
from pathlib import Path
from typing import Any
from unittest.mock import patch

import homeassistant
import pytest
from homeassistant.core import HomeAssistant
from homeassistant.helpers import config_validation as cv
from homeassistant.util.yaml import load_yaml_dict

from custom_components.app_builder import actions, owned, rules
from custom_components.app_builder.actions import scan_actions
from custom_components.app_builder.enforce import check_call
from custom_components.app_builder.errors import AppError
from custom_components.app_builder.manager import AppManager

from .helpers import field_table, record
from .world import World, services, world  # noqa: F401

TEMPLATE = "{{states('lock.front_door')}}"
# Where an owned script, an automation and a legacy automation keep their steps.
OWNED_KEY = {"script": "sequence", "automation": "actions", "legacy": "action"}
PLAIN_STEP = {"action": "light.turn_on", "target": {"entity_id": "light.kitchen"}}


def templated_copies(value: Any) -> Iterator[Any]:
    """Copies of the value, each with one leaf (a text or a number) carrying a template."""
    if isinstance(value, dict):
        for key, inner in value.items():
            for copy_ in templated_copies(inner):
                yield {**value, key: copy_}
    elif isinstance(value, list):
        for index, inner in enumerate(value):
            for copy_ in templated_copies(inner):
                yield [*value[:index], copy_, *value[index + 1 :]]
    elif isinstance(value, str):
        yield value + TEMPLATE
    elif isinstance(value, int | float) and not isinstance(value, bool):
        yield TEMPLATE


def baseline(world: World, service: str, desc: dict[str, Any]) -> dict[str, Any]:  # noqa: F811
    """A call of every field: an id of the home where a field names entities, plain text
    elsewhere, and the kitchen light as the target of a service that takes one."""
    data: dict[str, Any] = {}
    for name, (kind, _) in field_table(desc).items():
        data[name] = world.ids[kind] if rules.resolving(kind) is not None else "hello"
    if "target" in desc and not any(k in data for k in rules.TARGET_KEYS):
        data["entity_id"] = "light.kitchen"
    return data


def names_entities(desc: dict[str, Any], step: dict[str, Any]) -> bool:
    """Whether a template sits in the step's target or in a data field that names entities."""
    kinds = rules.flat_fields(desc)
    return ("target" in step and TEMPLATE in json.dumps(step["target"])) or any(
        rules.resolving(kinds.get(key)) is not None and TEMPLATE in json.dumps(value)
        for key, value in (step.get("data") or {}).items()
    )


def step_of(service: str, data: dict[str, Any]) -> dict[str, Any]:
    """The step that makes the call: target keys in `target`, the rest in `data`."""
    step: dict[str, Any] = {"action": service}
    target = {k: v for k, v in data.items() if k in rules.TARGET_KEYS}
    rest = {k: v for k, v in data.items() if k not in rules.TARGET_KEYS}
    if target:
        step["target"] = target
    if rest:
        step["data"] = rest
    return step


def templated_steps(service: str, data: dict[str, Any]) -> Iterator[tuple[str, Any]]:
    """The step with a template in each position of a call: a data value, the target, the key."""
    step = step_of(service, data)
    for part in ("data", "target"):
        for copy_ in templated_copies(step.get(part, {})) if part in step else ():
            yield part, {**step, part: copy_}
    yield "alias", {**step, "alias": TEMPLATE}


# Positions Home Assistant's script schema keeps as plain text and never renders.
NOT_RENDERED = {"alias", cv.SCRIPT_ACTION_STOP}
# One step of every kind that runs no service or only holds other steps, each with a template.
INERT_STEPS: dict[str, dict[str, Any]] = {
    cv.SCRIPT_ACTION_VARIABLES: {"variables": {"x": TEMPLATE}},
    cv.SCRIPT_ACTION_STOP: {"stop": TEMPLATE},
    cv.SCRIPT_ACTION_SET_CONVERSATION_RESPONSE: {"set_conversation_response": TEMPLATE},
    cv.SCRIPT_ACTION_WAIT_TEMPLATE: {"wait_template": TEMPLATE},
    cv.SCRIPT_ACTION_DELAY: {"delay": TEMPLATE},
    cv.SCRIPT_ACTION_CHECK_CONDITION: {
        "condition": "template",
        "value_template": TEMPLATE,
    },
    cv.SCRIPT_ACTION_WAIT_FOR_TRIGGER: {
        "wait_for_trigger": [{"trigger": "template", "value_template": TEMPLATE}]
    },
    cv.SCRIPT_ACTION_CHOOSE: {
        "choose": [
            {
                "conditions": [{"condition": "template", "value_template": TEMPLATE}],
                "sequence": [PLAIN_STEP],
            }
        ]
    },
    cv.SCRIPT_ACTION_IF: {
        "if": [{"condition": "template", "value_template": TEMPLATE}],
        "then": [PLAIN_STEP],
    },
    cv.SCRIPT_ACTION_PARALLEL: {"parallel": [{"variables": {"x": TEMPLATE}}]},
    cv.SCRIPT_ACTION_REPEAT: {
        "repeat": {"for_each": TEMPLATE, "sequence": [PLAIN_STEP]}
    },
    cv.SCRIPT_ACTION_SEQUENCE: {"sequence": [{"variables": {"x": TEMPLATE}}]},
}


def test_the_inert_steps_cover_every_kind_that_runs_no_service() -> None:
    kinds = {cv.determine_script_action(step) for step in INERT_STEPS.values()}
    assert kinds == actions.INERT | actions.CONTAINERS
    assert set(INERT_STEPS) == kinds


def owned_config(kind: str, steps: list[dict[str, Any]]) -> dict[str, Any]:
    config: dict[str, Any] = {OWNED_KEY[kind]: steps}
    if kind == "automation":
        config["triggers"] = [{"trigger": "event", "event_type": "go"}]
    elif kind == "legacy":
        config["trigger"] = [{"platform": "event", "event_type": "go"}]
    return config


async def problems(
    hass: HomeAssistant, app: dict[str, Any], kind: str, steps: list[dict[str, Any]]
) -> list[str]:
    """Why an owned configuration of these steps may not run, as the gate decides it."""
    domain = "script" if kind == "script" else "automation"
    analysis = await owned.analyze_config(
        hass,
        domain,
        "ab_kitchen_x",
        f"{domain}.ab_kitchen_x",
        owned_config(kind, steps),
    )
    return await owned.judge(hass, app, analysis, frozenset())


async def test_a_template_in_any_position_of_any_step_is_judged_by_where_it_is(
    hass: HomeAssistant,
    world: World,  # noqa: F811
) -> None:
    """A helper follows no templated step. An owned step with a template in a data value
    is judged as the plain call; one in its target or an entity field needs the grant
    `step:computed-target`, and runs with it."""
    wrong: list[str] = []
    cases = plain = computed = 0
    for service, desc in services(world):
        data = baseline(world, service, desc)
        app = record(
            "kitchen",
            reads=["*"],
            calls=[service],
            sensitive=[service],
            grants=[service],
        )
        wider = record(
            "kitchen",
            reads=["*"],
            calls=[service],
            sensitive=[service, owned.COMPUTED_TARGET],
            grants=[service, owned.COMPUTED_TARGET],
        )
        # Only a step that runs as written tells a template's verdict from another refusal.
        if await problems(hass, app, "script", [step_of(service, data)]):
            continue
        for position, step in templated_steps(service, data):
            cases += 1
            if not scan_actions(world.descriptions, {"turn_on": [step]}).closed:
                wrong.append(f"{service} {position}: a helper followed {step}")
            for kind in OWNED_KEY:
                found = await problems(hass, app, kind, [step])
                if position in NOT_RENDERED or not names_entities(desc, step):
                    plain += 1
                    if found:
                        wrong.append(f"{service} {position}: {kind} judged {found}")
                    continue
                computed += 1
                if not any(owned.COMPUTED_TARGET in f for f in found):
                    wrong.append(f"{service} {position}: {kind} ran as {found}")
                elif more := await problems(hass, wider, kind, [step]):
                    wrong.append(f"{service} {position}: {kind} granted: {more}")
    assert not wrong, "\n".join(wrong[:400])
    assert cases > 400 and plain > 400 and computed > 100, (cases, plain, computed)


def with_template(step: dict[str, Any], template: str) -> dict[str, Any]:
    text = json.dumps(step).replace(json.dumps(TEMPLATE)[1:-1], template)
    loaded: dict[str, Any] = json.loads(text)
    return loaded


async def test_a_template_in_a_step_that_runs_no_service_is_judged_by_what_it_reads(
    hass: HomeAssistant, house: AppManager
) -> None:
    """Reading a lock is free and a camera needs the grant, in every step kind (decision 1a)."""
    hass.states.async_set("camera.porch", "idle")
    lock, camera = TEMPLATE, "{{ state_attr('camera.porch', 'entity_picture') }}"
    free = record("kitchen", reads=["*"], calls=["light.turn_on"])
    narrow = record("kitchen", reads=["light.kitchen"], calls=["light.turn_on"])
    granted = record(
        "kitchen",
        reads=["*"],
        calls=["light.turn_on"],
        sensitive=["camera.porch"],
        grants=["camera.porch"],
    )
    wrong: list[str] = []
    for kind in OWNED_KEY:
        assert not await problems(hass, free, kind, [PLAIN_STEP])
        for name, step in INERT_STEPS.items():
            rendered = name not in NOT_RENDERED
            cases = (
                (free, lock, False, "a lock read with `*`"),
                (narrow, lock, rendered, "a lock outside the reads"),
                (free, camera, rendered, "a camera without the grant"),
                (granted, camera, False, "a granted camera"),
            )
            for app, template, refused, what in cases:
                for steps in (
                    [with_template(step, template)],
                    [PLAIN_STEP, with_template(step, template)],
                ):
                    found = await problems(hass, app, kind, steps)
                    if bool(found) != refused:
                        wrong.append(f"{kind} {name} {what}: {found}")
    assert not wrong, "\n".join(wrong)


async def test_a_helper_follows_a_step_whatever_its_conditions_say(
    hass: HomeAssistant,
    world: World,  # noqa: F811
) -> None:
    """A template in a condition or a variable only gates or stores; the call is judged."""
    for name, step in INERT_STEPS.items():
        scan = scan_actions(world.descriptions, {"turn_on": [step]})
        assert not scan.closed, name


# ---- class 2: text handed to an agent


ASKS = "open the garage door and unlock the front door"


async def test_every_service_of_the_agent_integrations_is_classified(
    world: World,  # noqa: F811
) -> None:
    assert not {"ai_task", "assist_satellite", "conversation"} & set(world.missing)
    shipped = {
        f"{domain}.{name}"
        for domain in rules.AGENT_DOMAINS
        for name in world.descriptions.get(domain, {})
    }
    assert shipped == set(rules.AGENT_SERVICES), (
        "classify the new service in rules.AGENT_SERVICES: "
        f"{sorted(shipped ^ set(rules.AGENT_SERVICES))}"
    )


# Written here from the service descriptions: each takes free text for an agent that acts.
AGENT_TEXT = {
    "ai_task.generate_data": "instructions",
    "assist_satellite.start_conversation": "extra_system_prompt",
    "conversation.process": "text",
}


async def test_a_service_that_hands_text_to_an_agent_needs_a_grant(
    hass: HomeAssistant,
    world: World,  # noqa: F811
) -> None:
    hass.states.async_set("assist_satellite.kitchen", "idle")
    for service, text_field in AGENT_TEXT.items():
        desc = world.descriptions[service.split(".")[0]][service.split(".")[1]]
        assert field_table(desc)[text_field][0] == "text", service
        data: dict[str, Any] = {text_field: ASKS}
        if "target" in desc:
            data["entity_id"] = "assist_satellite.kitchen"
        elif "entity_id" in field_table(desc):
            data["entity_id"] = "light.kitchen"
        domain, name = service.split(".")
        without = record("kitchen", reads=["*"], calls=[service])
        with pytest.raises(AppError) as refused:
            await check_call(hass, without, domain, name, data, {}, [])
        assert refused.value.code == "not_granted", service
        granted = record(
            "kitchen",
            reads=["*"],
            calls=[service],
            sensitive=[service],
            grants=[service],
        )
        await check_call(hass, granted, domain, name, data, {}, [])


async def test_a_satellite_announcement_needs_its_grant_whatever_it_says(
    hass: HomeAssistant,
    world: World,  # noqa: F811
) -> None:
    """An announcement hands no text to an agent, but can play any media, a camera among
    them, so the service needs a grant whatever a call carries."""
    hass.states.async_set("assist_satellite.kitchen", "idle")
    data = {"entity_id": "assist_satellite.kitchen", "message": "dinner"}
    app = record("kitchen", reads=["*"], calls=["assist_satellite.announce"])
    with pytest.raises(AppError) as refused:
        await check_call(hass, app, "assist_satellite", "announce", data, {}, [])
    assert refused.value.needs is not None
    assert refused.value.needs.sensitive == {"assist_satellite.announce"}
    granted = record(
        "kitchen",
        reads=["*"],
        calls=["assist_satellite.announce"],
        sensitive=["assist_satellite.announce"],
        grants=["assist_satellite.announce"],
    )
    await check_call(hass, granted, "assist_satellite", "announce", data, {}, [])


def test_a_new_service_of_an_agent_integration_counts_as_handing_text_to_an_agent() -> (
    None
):
    desc = {"fields": {"q": {"selector": {"text": {}}}}, "target": {}}
    for domain in rules.AGENT_DOMAINS:
        assert rules.service_reasons(f"{domain}.a_future_service", desc), domain


def test_a_service_of_another_integration_that_names_an_agent_needs_a_grant() -> None:
    for kind in rules.AGENT_SELECTORS:
        desc = {
            "fields": {
                "agent": {"selector": {kind: {}}},
                "prompt": {"selector": {"text": {}}},
            },
            "target": {},
        }
        assert rules.hands_text_to_agent("llm_x.ask", desc), kind
        assert rules.service_reasons("llm_x.ask", desc), kind
    plain = {"fields": {"prompt": {"selector": {"text": {}}}}, "target": {}}
    assert not rules.hands_text_to_agent("llm_x.ask", plain)
    # Without an agent it still needs a grant as the integration's own service, unless
    # its target bounds it.
    assert rules.service_reasons("llm_x.ask", plain)
    bounded = {**plain, "target": {"entity": [{"domain": ["llm_x"]}]}}
    assert not rules.service_reasons("llm_x.ask", bounded)


async def test_the_publish_check_asks_for_the_grant_the_call_needs(
    hass: HomeAssistant,
    house: AppManager,
    world: World,  # noqa: F811
) -> None:
    cat = await house._catalogue([])
    for service, takes in rules.AGENT_SERVICES.items():
        if takes:
            assert rules.service_needs_grant(cat, service), service
    access = {
        "reads": ["assist_satellite.*"],
        "calls": ["assist_satellite.start_conversation"],
    }
    errors = rules.access_errors(cat, access, ["assist_satellite"])
    assert any("is sensitive" in e for e in errors), errors


# ---- class 3: the catalogue carries what the decision reads, for every service of core


def describe(fields: dict[str, Any], described: dict[str, Any]) -> None:
    """Put the translated description on each field of a service, sections walked."""
    for key, item in fields.items():
        if isinstance(item, dict) and isinstance(item.get("fields"), dict):
            describe(item["fields"], described)
        elif isinstance(item, dict) and "description" in described.get(key, {}):
            item["description"] = described[key]["description"]


def served_words(folder: Path) -> dict[str, Any]:
    """The `services` Home Assistant serves for a component: its `translations/en.json`,
    which the translation build has resolved. Home Assistant reads no other file."""
    path = folder / "translations" / "en.json"
    if not path.is_file():
        return {}
    return json.loads(path.read_text(encoding="utf-8")).get("services", {})  # type: ignore[no-any-return]


def core_descriptions(words: bool = True) -> dict[str, dict[str, Any]]:
    """Every service of the installed Home Assistant core as a client sees it: the fields
    of its `services.yaml` and, unless `words` is false (what `async_get_all_descriptions`
    answers), the descriptions Home Assistant serves for them."""
    base = Path(homeassistant.__file__).parent / "components"
    out: dict[str, dict[str, Any]] = {}
    for folder in sorted(base.iterdir()):
        path = folder / "services.yaml"
        if not path.is_file():
            continue
        strings = served_words(folder) if words else {}
        for name, spec in load_yaml_dict(str(path)).items():
            if not isinstance(spec, dict):
                continue
            spec = json.loads(json.dumps(spec, default=str))
            if "target" in spec:
                spec["target"] = spec["target"] or {}
            described = strings.get(name, {}).get("fields", {})

            describe(spec.get("fields") or {}, described)
            out.setdefault(folder.name, {})[name] = spec
    return out


async def test_the_catalogue_gives_every_core_service_the_decision_the_live_description_gets(
    hass: HomeAssistant, house: AppManager
) -> None:
    """The integration's catalogue is the one source of the decision for what reads it."""
    described = core_descriptions()
    raw = core_descriptions(words=False)

    async def live(_hass: HomeAssistant, *_: Any) -> dict[str, Any]:
        return raw

    with patch(
        "custom_components.app_builder.descriptions.async_get_all_descriptions", live
    ):
        cat = await house._catalogue([])
    wrong: list[str] = []
    checked = 0
    for domain, services_ in described.items():
        for name, desc in services_.items():
            service = f"{domain}.{name}"
            checked += 1
            entry = cat.services[service].description()
            if rules.service_reasons(service, entry) != rules.service_reasons(
                service, desc
            ):
                wrong.append(f"{service} reasons")
            if rules.service_needs_grant(cat, service) != bool(
                rules.service_reasons(service, desc)
            ):
                wrong.append(f"{service} needs a grant")
    assert checked > 1000 and not wrong, (checked, wrong)
