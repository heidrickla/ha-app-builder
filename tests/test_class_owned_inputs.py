"""What an owned configuration's templates can read through the names it sets, and the
check-plus-grant routes for reads and steps no check can bound (section 5).

H1: a name a configuration sets (a variables block, a variables step, a response
variable, a script field) shadows the input Home Assistant gives under that name, so its
templates read what it is set to. The cases are generated from every name the walk gives
a template crossed with every way of setting one and the expressions that use it as an
id; the oracle is Home Assistant rendering each template with the name holding the value
it was set to, by RenderInfo.

M1 and L3: an owned configuration that reads every state, or a step whose service is
rendered, is published through the real publish path with the `*` read and grant (or
the computed-service grant) and runs; without the grant it is refused for that reason,
never because a `*` read and calls cannot be listed together.

M1, the over-wide read: a group that reaches more entities than the check follows is
read with an admin grant on the group, which covers everything it reaches; without the
grant it is refused for that reason.

M2: text the walk computes never raises out of the analysis and never allocates without
bound; whatever fails is opaque.
"""

from __future__ import annotations

import time
import tracemalloc
from typing import Any

import pytest
from homeassistant.auth.models import User
from homeassistant.core import HomeAssistant, valid_entity_id
from homeassistant.helpers.template import Template

from custom_components.app_builder import owned, templates
from custom_components.app_builder.manager import AppManager
from custom_components.app_builder.rules import MAX_EXPANDED

from .helpers import record
from .test_admin import publish
from .test_class_gate import FLAG, GO, TURN_ON_FLAG, go, made_id, state, write

CAMERA = "camera.porch"
VALUE = {"entity_id": CAMERA, "id": CAMERA}
EXPRESSIONS = (
    "{{{{ is_state({n}.entity_id, 'x') }}}}",
    "{{{{ state_attr({n}.id, 'access_token') }}}}",
    "{{{{ states({n}['entity_id']) }}}}",
)


def given_names() -> list[str]:
    """Every name the walk gives an automation's templates, and one it does not."""
    walker = owned._Walker(None, owned.Analysis("automation", "x", "automation.x"))  # type: ignore[arg-type]
    return [*sorted(walker.inputs()), "anything"]


def settings(name: str, template: str) -> dict[str, dict[str, Any]]:
    """An automation that sets `name` to VALUE, by how, and reads it in `template`."""
    test = {"condition": "template", "value_template": template}
    call = {"action": "input_boolean.turn_on", "target": {"entity_id": FLAG}}
    return {
        "variables": {"variables": {name: VALUE}, "conditions": [test]},
        "trigger_variables": {"trigger_variables": {name: VALUE}, "conditions": [test]},
        "step": {"actions": [{"variables": {name: VALUE}}, test, TURN_ON_FLAG]},
        "response": {
            "actions": [{**call, "response_variable": name}, test, TURN_ON_FLAG]
        },
    }


def contained(reads: templates.Reads, info: Any) -> bool:
    return reads.contains(
        {e for e in info.entities if valid_entity_id(e)},
        info.domains | info.domains_lifecycle,
        info.all_states or info.all_states_lifecycle,
    )


CASES = [
    (name, how, index)
    for name in given_names()
    for index in range(len(EXPRESSIONS))
    for how in ("variables", "trigger_variables", "step", "response")
]


@pytest.mark.parametrize(("name", "how", "index"), CASES)
async def test_a_set_name_is_read_as_what_it_holds(
    hass: HomeAssistant, house: AppManager, name: str, how: str, index: int
) -> None:
    hass.states.async_set(CAMERA, "idle")
    template = EXPRESSIONS[index].format(n=name)
    part = settings(name, template)[how]
    config = {"triggers": [GO], "actions": [TURN_ON_FLAG], **part}
    analysis = await owned.analyze_config(
        hass, "automation", "ab_inputs", "automation.ab_inputs", config
    )
    assert not analysis.problems, analysis.problems
    info = Template(template, hass).async_render_to_info({name: VALUE})
    assert CAMERA in info.entities, (template, info.entities)
    assert contained(analysis.reads, info), (name, how, template, analysis.reads)


async def test_a_script_field_is_read_as_what_the_caller_passes(
    hass: HomeAssistant, house: AppManager
) -> None:
    hass.states.async_set(CAMERA, "idle")
    for name in given_names():
        template = EXPRESSIONS[0].format(n=name)
        config = {
            "fields": {name: {"description": "x"}},
            "sequence": [{"condition": "template", "value_template": template}],
        }
        analysis = await owned.analyze_config(
            hass, "script", "ab_inputs", "script.ab_inputs", config
        )
        info = Template(template, hass).async_render_to_info({name: VALUE})
        assert contained(analysis.reads, info), (name, analysis.reads)


async def test_review_example_a_a_variables_step_that_sets_trigger_does_not_run(
    hass: HomeAssistant,
    house: AppManager,
    hass_admin_user: User,
    hass_ws_client: Any,
) -> None:
    """By effect: without the camera's grant the automation is refused and never runs."""
    hass.states.async_set(CAMERA, "idle")
    client = await hass_ws_client(hass)
    entry = {
        "entity_id": "automation.ab_clock_trick",
        "kind": "automation",
        "unique_id": made_id("ab_clock_trick"),
        "item_id": "1",
    }
    await write(
        hass,
        {
            "id": made_id("ab_clock_trick"),
            "alias": "ab_clock_trick",
            "triggers": [GO],
            "actions": [
                {"variables": {"trigger": {"entity_id": CAMERA}}},
                {
                    "condition": "template",
                    "value_template": "{{ is_state(trigger.entity_id, 'idle') }}",
                },
                TURN_ON_FLAG,
            ],
        },
    )
    reply = await publish(
        client,
        hass_admin_user,
        manifest={
            "access": {
                "reads": [FLAG, CAMERA],
                "calls": ["input_boolean.turn_on"],
                "owns": [entry["entity_id"]],
            }
        },
        owned=[entry],
    )
    assert not reply["success"], reply
    assert CAMERA in reply["error"]["message"]
    await go(hass)
    assert state(hass, FLAG) == "off"


# ---- M1 and L3: a read or step no check bounds needs the grant, and runs with it

WIDE: dict[str, dict[str, Any]] = {
    "unreviewed trigger": {"triggers": [GO, {"trigger": "webhook", "webhook_id": "x"}]},
    # The condition stops the run its own state write would start again.
    "every state change": {
        "triggers": [GO, {"trigger": "event", "event_type": "state_changed"}],
        "conditions": [
            {
                "condition": "template",
                "value_template": "{{ trigger.event.data.entity_id is not defined"
                " or not trigger.event.data.entity_id.startswith('automation.') }}",
            }
        ],
    },
    "computed id": {
        "triggers": [GO],
        "conditions": [
            {
                "condition": "template",
                "value_template": "{{ states(trigger.event.data.get('x', 'sensor.none')) != 'y' }}",
            }
        ],
    },
    # A geo_location trigger can fire for any entity of the domain, so its id is unbounded.
    "unbounded trigger id": {
        "triggers": [
            GO,
            {
                "trigger": "geo_location",
                "source": "r11_source",
                "zone": "zone.home",
                "event": "enter",
            },
        ],
        "conditions": [
            {
                "condition": "template",
                "value_template": "{{ trigger.entity_id is not defined"
                " or states(trigger.entity_id) != 'y' }}",
            }
        ],
    },
}
ITEMS = {"unreviewed trigger": ["*", "trigger:webhook"]}


def owned_entry(name: str) -> dict[str, str]:
    """An automation the add-on's broker made, under its id, named `name`."""
    return {
        "entity_id": f"automation.{name}",
        "kind": "automation",
        "unique_id": made_id(name),
        "item_id": made_id(name),
    }


@pytest.mark.parametrize("grant", [True, False])
@pytest.mark.parametrize("kind", sorted(WIDE))
async def test_an_owned_read_of_every_state_publishes_with_the_star_grant(
    hass: HomeAssistant,
    house: AppManager,
    hass_admin_user: User,
    hass_ws_client: Any,
    kind: str,
    grant: bool,
) -> None:
    client = await hass_ws_client(hass)
    entry = owned_entry("ab_clock_wide")
    await write(
        hass,
        {
            "id": made_id("ab_clock_wide"),
            "alias": "ab_clock_wide",
            "actions": [TURN_ON_FLAG],
            **WIDE[kind],
        },
    )
    items = ITEMS.get(kind, ["*"]) if grant else []
    # Without the grant the app reads only what the configuration names, so the refusal
    # comes from the analysis reading every state, not from the manifest's `*` read.
    reads = ["*"] if grant else [FLAG, "zone.home", "geo_location.*"]
    reply = await publish(
        client,
        hass_admin_user,
        manifest={
            "access": {
                "reads": reads,
                "calls": ["input_boolean.turn_on"],
                "owns": [entry["entity_id"]],
                "sensitive": items,
            },
            **({"grant": {"text": "every state", "err": "no"}} if items else {}),
        },
        grants=[{"item": i, "by": hass_admin_user.id, "at": "now"} for i in items],
        owned=[entry],
    )
    message = reply.get("error", {}).get("message", "")
    assert "is for views" not in message, reply
    assert reply["success"] is grant, reply
    if not grant:
        assert "`*`" in message, reply
    await go(hass)
    assert (state(hass, FLAG) == "on") is grant


@pytest.mark.parametrize("grant", [True, False])
async def test_a_rendered_service_name_runs_with_its_grant(
    hass: HomeAssistant,
    house: AppManager,
    hass_admin_user: User,
    hass_ws_client: Any,
    grant: bool,
) -> None:
    client = await hass_ws_client(hass)
    entry = owned_entry("ab_clock_named")
    step = {
        "action": "{{ 'input_boolean.turn_' ~ 'on' }}",
        "target": {"entity_id": FLAG},
    }
    await write(
        hass,
        {
            "id": made_id("ab_clock_named"),
            "alias": "ab_clock_named",
            "triggers": [GO],
            "actions": [step],
        },
    )
    items = [owned.COMPUTED_SERVICE] if grant else []
    reply = await publish(
        client,
        hass_admin_user,
        manifest={
            "access": {
                "reads": [FLAG],
                "calls": ["input_boolean.turn_on"],
                "owns": [entry["entity_id"]],
                "sensitive": items,
            },
            **({"grant": {"text": "any service", "err": "no"}} if items else {}),
        },
        grants=[{"item": i, "by": hass_admin_user.id, "at": "now"} for i in items],
        owned=[entry],
    )
    assert reply["success"] is grant, reply
    if not grant:
        assert owned.COMPUTED_SERVICE in reply["error"]["message"]
    await go(hass)
    assert (state(hass, FLAG) == "on") is grant


@pytest.mark.parametrize("grant", [True, False])
async def test_a_group_too_wide_to_check_is_read_with_the_grant_on_it(
    hass: HomeAssistant, house: AppManager, grant: bool
) -> None:
    members = [f"light.r11_{n}" for n in range(MAX_EXPANDED + 10)]
    for member in members:
        hass.states.async_set(member, "off")
    hass.states.async_set(CAMERA, "idle")
    members.append(CAMERA)
    await hass.services.async_call(
        "group", "set", {"object_id": "r11_big", "entities": members}, blocking=True
    )
    config = {
        "triggers": [GO],
        "conditions": [
            {"condition": "state", "entity_id": "group.r11_big", "state": "on"}
        ],
        "actions": [TURN_ON_FLAG],
    }
    analysis = await owned.analyze_config(
        hass, "automation", "ab_clock_big", "automation.ab_clock_big", config
    )
    items = ["group.r11_big"] if grant else []
    app = record(
        "clock",
        reads=["group.r11_big", FLAG],
        calls=["input_boolean.turn_on"],
        sensitive=items,
        grants=items,
    )
    problems = await owned.judge(hass, app, analysis, frozenset({"someone"}))
    if grant:
        assert problems == [], problems
    else:
        assert problems and "group.r11_big" in problems[0], problems


# ---- M2: computed text is bounded and never raises out of the analysis

RAISING = [
    "{{ states('{0[5]}'.format('a')) }}",
    "{{ states('{x}'.format('a')) }}",
    "{{ states('{0.x}'.format('a')) }}",
    "{{ states('{0.__class__}'.format('a')) }}",
    "{{ states('{'.format('a')) }}",
    "{{ states('a'.zfill('x')) }}",
]
UNBOUNDED = [
    "{{ states('{:>999999999}'.format('a')) }}",
    "{{ states('{:>{w}}'.format('a', w='999999999')) }}",
    "{{ states('a' ~ 'a'.replace('a', 'aa' * 600).replace('a', 'aaaa').replace('a', 'aaaa')) }}",
    "{{ states(('a' * 3) | replace('a', 'aaaaaaaa') | replace('a', 'aaaaaaaa') | replace('a', 'aaaaaaaa') | replace('a', 'aaaaaaaa')) }}",
    "{{ states(('x' ~ 'a' * 2) .join('bbbbbbbb').join('cccccccc').join('dddddddd').join('eeeeeeee')) }}",
]


@pytest.mark.parametrize("source", RAISING + UNBOUNDED)
async def test_computed_text_never_raises_and_stays_bounded(
    hass: HomeAssistant, source: str
) -> None:
    tracemalloc.start()
    started = time.monotonic()
    try:
        reads = templates.analyze(hass, source)
        _, peak = tracemalloc.get_traced_memory()
    finally:
        tracemalloc.stop()
    assert peak < 32 * 1024 * 1024, peak
    assert time.monotonic() - started < 10
    # Whatever it computed, no state read escapes: either a bounded read or every state. Home
    # Assistant's own render has no bound and would build the gigabyte (4 GB at its peak), so
    # it gets a width that is still a hundred times what the analysis keeps.
    rendered = source.replace("999999999", str(100 * templates.MAX_TEXT_LEN))
    for guard in (True, False):
        try:
            info = Template(rendered, hass).async_render_to_info({"g": guard})
        except Exception:  # the render itself may fail the same way
            continue
        assert contained(reads, info), (source, reads)
