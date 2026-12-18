"""The owned read side: what an owned automation reads is judged by the one read rule.

Generated over the trigger platforms and condition types Home Assistant has loaded
(`hass.data[TRIGGERS]`, `hass.data[CONDITIONS]` and the core ones), crossed with where they
sit (top level, nested conditions, steps that test or wait) and with what they name: a
light, the lock, the garage door, the alarm, a camera and a group holding the camera. Two
oracles, neither the integration's: Home Assistant's own `referenced_entities` of the
loaded automation must be inside what the analysis reads, and the verdict follows decision
1a (reading a camera needs the grant; reading a lock, a garage door or the alarm does not).

Four exploits are then run by effect in the test home, each with a camera
variant that must need the grant.
"""

from __future__ import annotations

from typing import Any

import pytest
from homeassistant.auth.models import User
from homeassistant.core import HomeAssistant
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers import device_registry as dr
from homeassistant.helpers import entity_registry as er
from homeassistant.helpers.condition import CONDITIONS
from homeassistant.helpers.condition import (
    async_get_all_descriptions as conditions_described,
)
from homeassistant.helpers.trigger.descriptions import (
    async_get_all_descriptions as triggers_described,
)
from homeassistant.helpers.trigger.models import TRIGGERS
from pytest_homeassistant_custom_component.common import MockConfigEntry

from custom_components.app_builder import owned
from custom_components.app_builder.manager import AppManager

from .conftest import code_of
from .helpers import _load, record
from .house import HousePlayer, load_every_component
from .test_class_gate import (  # noqa: F401
    CAMERA,
    FLAG,
    LOCK,
    TURN_ON_FLAG,
    clock,
    go,
    made_id,
    seed,
    set_owned,
    state,
    stored,
    write,
)
from .test_class_gate import (
    owned as owned_entry,
)

KINDS = {
    "light": "light.kitchen",
    "lock": LOCK,
    "garage": "cover.garage_door",
    "alarm": "alarm_control_panel.home_alarm",
    "camera": CAMERA,
    "camera-group": "group.cameras",
}
# Decision 1a: only a camera, or what shows one, needs the grant to be read.
NEEDS_GRANT = {"camera", "camera-group"}


def core_triggers(e: str) -> dict[str, dict[str, Any]]:
    return {
        "state": {"trigger": "state", "entity_id": e},
        "numeric_state": {"trigger": "numeric_state", "entity_id": e, "above": 1},
        "template": {
            "trigger": "template",
            "value_template": f"{{{{ is_state('{e}', 'x') }}}}",
        },
        "event-state_changed": {
            "trigger": "event",
            "event_type": "state_changed",
            "event_data": {"entity_id": e},
        },
    }


def core_conditions(e: str) -> dict[str, dict[str, Any]]:
    return {
        "state": {"condition": "state", "entity_id": e, "state": "x"},
        "numeric_state": {"condition": "numeric_state", "entity_id": e, "above": 1},
        "template": {
            "condition": "template",
            "value_template": f"{{{{ is_state('{e}', 'x') }}}}",
        },
    }


def condition_nestings(c: dict[str, Any]) -> dict[str, dict[str, Any]]:
    """An automation's parts that hold the condition, by where."""
    nested = {
        "condition": "and",
        "conditions": [{"condition": "or", "conditions": [c]}],
    }
    return {
        "top": {"conditions": [c], "actions": [TURN_ON_FLAG]},
        "and-or": {"conditions": [nested], "actions": [TURN_ON_FLAG]},
        "not": {
            "conditions": [{"condition": "not", "conditions": [c]}],
            "actions": [TURN_ON_FLAG],
        },
        "step": {"actions": [c, TURN_ON_FLAG]},
        "if": {"actions": [{"if": [c], "then": [TURN_ON_FLAG]}]},
        "choose": {
            "actions": [{"choose": [{"conditions": [c], "sequence": [TURN_ON_FLAG]}]}]
        },
        "repeat-while": {
            "actions": [{"repeat": {"while": [c], "sequence": [TURN_ON_FLAG]}}]
        },
        "parallel": {"actions": [{"parallel": [{"sequence": [c, TURN_ON_FLAG]}]}]},
    }


def trigger_nestings(t: dict[str, Any]) -> dict[str, dict[str, Any]]:
    return {
        "top": {"triggers": [t], "actions": [TURN_ON_FLAG]},
        "wait_for_trigger": {
            "triggers": [{"trigger": "event", "event_type": "go"}],
            "actions": [{"wait_for_trigger": [t], "timeout": 1}, TURN_ON_FLAG],
        },
    }


async def cases(hass: HomeAssistant) -> dict[str, tuple[str, dict[str, Any]]]:
    """Every case, by unique id: (the entity kind, the automation)."""
    described_t = await triggers_described(hass)
    described_c = await conditions_described(hass)
    targeted_t = sorted(
        k
        for k in hass.data[TRIGGERS]
        if "." in k and "target" in (described_t.get(k) or {})
    )
    targeted_c = sorted(
        k
        for k in hass.data[CONDITIONS]
        if "." in k and "target" in (described_c.get(k) or {})
    )
    out: dict[str, tuple[str, dict[str, Any]]] = {}
    go_trigger = [{"trigger": "event", "event_type": "go"}]
    for kind, e in KINDS.items():
        triggers = core_triggers(e) | {
            k: {"trigger": k, "target": {"entity_id": e}} for k in targeted_t
        }
        for name, t in triggers.items():
            nestings = (
                trigger_nestings(t)
                if "." not in name
                else {"top": trigger_nestings(t)["top"]}
            )
            for where, body in nestings.items():
                out[f"ab_t_{len(out)}"] = (
                    kind,
                    {"label": f"trigger {name} {where} {kind}", **body},
                )
        conditions = core_conditions(e) | {
            k: {"condition": k, "target": {"entity_id": e}} for k in targeted_c
        }
        for name, c in conditions.items():
            nestings = (
                condition_nestings(c)
                if "." not in name
                else {"top": condition_nestings(c)["top"]}
            )
            for where, body in nestings.items():
                out[f"ab_c_{len(out)}"] = (
                    kind,
                    {
                        "label": f"condition {name} {where} {kind}",
                        "triggers": go_trigger,
                        **body,
                    },
                )
    return out


@pytest.fixture
async def home(hass: HomeAssistant, house: AppManager) -> AppManager:
    await load_every_component(hass)
    hass.states.async_set(CAMERA, "idle")
    await hass.services.async_call(
        "group", "set", {"object_id": "cameras", "entities": [CAMERA]}, blocking=True
    )
    return house


# A calendar trigger keeps a refresh timer of its own.
@pytest.mark.parametrize("expected_lingering_timers", [True])
async def test_every_trigger_and_condition_reads_what_it_names_and_is_judged_by_decision_1a(
    hass: HomeAssistant, home: AppManager
) -> None:
    built = await cases(hass)
    # Under the ids the add-on's broker makes items under, as the builder would write them:
    # each is held until a publish judges it, so none of them runs here.
    entries = [
        {
            "id": made_id(uid),
            "alias": body["label"],
            **{k: v for k, v in body.items() if k != "label"},
        }
        for uid, (_, body) in built.items()
    ]
    await _load(hass, "automation", entries)
    await hass.async_block_till_done()
    plain = record("clock", reads=["*"], calls=["input_boolean.turn_on"])
    granted = record(
        "clock",
        reads=["*"],
        calls=["input_boolean.turn_on"],
        sensitive=[CAMERA],
        grants=[CAMERA],
    )
    users = frozenset({"someone"})
    wrong: list[str] = []
    loaded = 0
    for uid, (kind, body) in built.items():
        entity = owned.loaded_entity(hass, "automation", made_id(uid))
        if entity is None or not entity.available:
            continue  # Home Assistant refused the shape (a required option); counted below
        loaded += 1
        analysis = await owned.analyze_entity(hass, "automation", entity)
        reads = analysis.reads
        if not reads.all_states:
            # A step's target is judged as a call, not as a read.
            outside = (
                set(entity.referenced_entities)
                - {FLAG}
                - reads.entities
                - {
                    e
                    for e in hass.states.async_entity_ids()
                    if e.split(".", 1)[0] in reads.domains
                }
            )
            if outside:
                wrong.append(f"{body['label']}: reads {sorted(outside)} unseen")
        refused = await owned.judge(hass, plain, analysis, users)
        if bool(refused) != (kind in NEEDS_GRANT):
            wrong.append(f"{body['label']}: without the grant {refused or 'allowed'}")
        if refused := await owned.judge(hass, granted, analysis, users):
            wrong.append(f"{body['label']}: with the grant {refused}")
    assert not wrong, "\n".join(wrong[:200])
    # Most shapes load; the targeted platforms alone are over a hundred per kind.
    assert loaded > 0.8 * len(built) and len(built) > 1000, (loaded, len(built))


@pytest.mark.parametrize(
    ("part", "item"),
    [
        ({"triggers": [{"trigger": "event", "event_type": "state_changed"}]}, "*"),
        (
            {
                "conditions": [
                    {
                        "condition": "template",
                        "value_template": "{{ states | count > 0 }}",
                    }
                ]
            },
            "*",
        ),
        (
            {
                "conditions": [
                    {
                        "condition": "template",
                        "value_template": "{{ states.camera | count > 0 }}",
                    }
                ]
            },
            CAMERA,
        ),
    ],
)
async def test_an_unbounded_read_needs_the_grant_on_what_it_can_reach(
    hass: HomeAssistant, home: AppManager, part: dict[str, Any], item: str
) -> None:
    """Every state needs the `*` read and its grant; every camera, each camera's grant."""
    config = {
        "triggers": [{"trigger": "event", "event_type": "go"}],
        "actions": [TURN_ON_FLAG],
        **part,
    }
    # Under the broker's id, so the gate holds it while the entry is loaded. Taken away at
    # the end: with the entry unloaded nothing is held, and its own state change triggers it.
    try:
        await _load(
            hass,
            "automation",
            [{"id": made_id("ab_clock_wide"), "alias": "wide", **config}],
        )
        await hass.async_block_till_done()
        entity = owned.loaded_entity(hass, "automation", made_id("ab_clock_wide"))
        analysis = await owned.analyze_entity(hass, "automation", entity)
        users = frozenset({"someone"})
        plain = record("clock", reads=["*"], calls=["input_boolean.turn_on"])
        granted = record(
            "clock",
            reads=["*"],
            calls=["input_boolean.turn_on"],
            sensitive=[item],
            grants=[item],
        )
        assert await owned.judge(hass, plain, analysis, users)
        assert not await owned.judge(hass, granted, analysis, users)
        narrow = record(
            "clock",
            reads=["light.kitchen"],
            calls=["input_boolean.turn_on"],
            sensitive=[item],
            grants=[item],
        )
        assert await owned.judge(hass, narrow, analysis, users)
    finally:
        await _load(hass, "automation", [])


# ---- every row of the reviewed tables, and every step kind with an effect off the list

DEVICE = "@device"  # replaced by the test home's kitchen light device
CAMERA_STATE = {"trigger": "state", "entity_id": CAMERA}
CAMERA_COND = {"condition": "state", "entity_id": CAMERA, "state": "x"}
CAMERA_TEMPLATE = f"{{{{ is_state('{CAMERA}', 'on') }}}}"


def call(step_id: str, **data: Any) -> dict[str, Any]:
    body = {"app_id": "clock", "step_id": step_id, "service": "input_boolean.turn_on"}
    return {"action": "app_builder.call", "data": {**body, **data}}


# name: (a part of the automation, the entity ids it names, the owned grant items it
# needs, whether it reads every state, whether it is refused whatever is granted).
# The name before any `-` is the row of the reviewed table.
Shape = tuple[dict[str, Any], set[str], set[str], bool, bool]
TRIGGER_SHAPES: dict[str, Shape] = {
    "state": ({"triggers": [CAMERA_STATE]}, {CAMERA}, set(), False, False),
    "numeric_state": (
        {
            "triggers": [
                {
                    "trigger": "numeric_state",
                    "entity_id": "sensor.t",
                    "above": "input_number.n",
                }
            ]
        },
        {"sensor.t", "input_number.n"},
        set(),
        False,
        False,
    ),
    "template": (
        {"triggers": [{"trigger": "template", "value_template": CAMERA_TEMPLATE}]},
        {CAMERA},
        set(),
        False,
        False,
    ),
    "event": (
        {"triggers": [{"trigger": "event", "event_type": "call_service"}]},
        set(),
        {"trigger:event:call_service"},
        False,
        False,
    ),
    # A rendered event type may render to state_changed.
    "event-template": (
        {"triggers": [{"trigger": "event", "event_type": "{{ 'x' }}"}]},
        set(),
        {"trigger:event:call_service"},
        True,
        False,
    ),
    "homeassistant": (
        {"triggers": [{"trigger": "homeassistant", "event": "start"}]},
        set(),
        set(),
        False,
        False,
    ),
    "time": (
        {
            "triggers": [
                {
                    "trigger": "time",
                    "at": [
                        "input_datetime.t",
                        {"entity_id": "sensor.t", "offset": "00:01:00"},
                    ],
                }
            ]
        },
        {"input_datetime.t", "sensor.t"},
        set(),
        False,
        False,
    ),
    "time_pattern": (
        {"triggers": [{"trigger": "time_pattern", "minutes": "/5"}]},
        set(),
        set(),
        False,
        False,
    ),
    "sun": (
        {"triggers": [{"trigger": "sun", "event": "sunset"}]},
        set(),
        set(),
        False,
        False,
    ),
    "zone": (
        {
            "triggers": [
                {
                    "trigger": "zone",
                    "entity_id": CAMERA,
                    "zone": "zone.home",
                    "event": "enter",
                }
            ]
        },
        {CAMERA, "zone.home"},
        set(),
        False,
        False,
    ),
    "geo_location": (
        {
            "triggers": [
                {
                    "trigger": "geo_location",
                    "source": "s",
                    "zone": "zone.home",
                    "event": "enter",
                }
            ]
        },
        {"zone.home"},
        set(),
        False,
        False,
    ),
    "device": (
        {
            "triggers": [
                {
                    "trigger": "device",
                    "device_id": DEVICE,
                    "domain": "light",
                    "entity_id": "light.kitchen",
                    "type": "turned_on",
                }
            ]
        },
        {"light.kitchen"},
        set(),
        False,
        False,
    ),
    "calendar": (
        {
            "triggers": [
                {"trigger": "calendar", "entity_id": "calendar.c", "event": "start"}
            ]
        },
        {"calendar.c"},
        set(),
        False,
        False,
    ),
    "conversation": (
        {"triggers": [{"trigger": "conversation", "command": "hi"}]},
        set(),
        {"trigger:conversation"},
        False,
        False,
    ),
    "persistent_notification": (
        {"triggers": [{"trigger": "persistent_notification"}]},
        set(),
        set(),
        False,
        False,
    ),
    "tag": (
        {"triggers": [{"trigger": "tag", "tag_id": "x"}]},
        set(),
        set(),
        False,
        False,
    ),
    "mqtt": (
        {"triggers": [{"trigger": "mqtt", "topic": "x"}]},
        set(),
        set(),
        False,
        False,
    ),
    # A platform the table has not reviewed: its grant and every state.
    "unreviewed": (
        {"triggers": [{"trigger": "webhook", "webhook_id": "x"}]},
        set(),
        {"trigger:webhook"},
        True,
        False,
    ),
}
CONDITION_SHAPES: dict[str, Shape] = {
    "and": (
        {"conditions": [{"condition": "and", "conditions": [CAMERA_COND]}]},
        {CAMERA},
        set(),
        False,
        False,
    ),
    "or": (
        {"conditions": [{"condition": "or", "conditions": [CAMERA_COND]}]},
        {CAMERA},
        set(),
        False,
        False,
    ),
    "not": (
        {"conditions": [{"condition": "not", "conditions": [CAMERA_COND]}]},
        {CAMERA},
        set(),
        False,
        False,
    ),
    "state": ({"conditions": [CAMERA_COND]}, {CAMERA}, set(), False, False),
    "numeric_state": (
        {
            "conditions": [
                {
                    "condition": "numeric_state",
                    "entity_id": "sensor.t",
                    "below": "input_number.n",
                }
            ]
        },
        {"sensor.t", "input_number.n"},
        set(),
        False,
        False,
    ),
    "template": (
        {"conditions": [{"condition": "template", "value_template": CAMERA_TEMPLATE}]},
        {CAMERA},
        set(),
        False,
        False,
    ),
    "template-shorthand": (
        {"conditions": [CAMERA_TEMPLATE]},
        {CAMERA},
        set(),
        False,
        False,
    ),
    "time": (
        {
            "conditions": [
                {"condition": "time", "after": "input_datetime.t", "before": "sensor.t"}
            ]
        },
        {"input_datetime.t", "sensor.t"},
        set(),
        False,
        False,
    ),
    "sun": (
        {"conditions": [{"condition": "sun", "after": "sunset"}]},
        set(),
        set(),
        False,
        False,
    ),
    "zone": (
        {
            "conditions": [
                {"condition": "zone", "entity_id": CAMERA, "zone": "zone.home"}
            ]
        },
        {CAMERA, "zone.home"},
        set(),
        False,
        False,
    ),
    "trigger": (
        {"conditions": [{"condition": "trigger", "id": "x"}]},
        set(),
        set(),
        False,
        False,
    ),
    "device": (
        {
            "conditions": [
                {
                    "condition": "device",
                    "device_id": DEVICE,
                    "domain": "light",
                    "entity_id": "light.kitchen",
                    "type": "is_on",
                }
            ]
        },
        {"light.kitchen"},
        set(),
        False,
        False,
    ),
}
STEP_SHAPES: dict[str, Shape] = {
    "device": (
        {
            "actions": [
                {
                    "device_id": DEVICE,
                    "domain": "light",
                    "entity_id": "light.kitchen",
                    "type": "turn_on",
                }
            ]
        },
        {"light.kitchen"},
        {f"device:{DEVICE}"},
        False,
        False,
    ),
    "event": ({"actions": [{"event": "x"}]}, set(), {"event:x"}, False, False),
    # Home Assistant fires an event step's type as written; it is never rendered.
    "event-braces": (
        {"actions": [{"event": "{{ 'x' }}"}]},
        set(),
        {"event:{{ 'x' }}"},
        False,
        False,
    ),
    "proxy-rendered": (
        {"actions": [call("s1", target={"entity_id": ["{{ 'input_boolean.flag' }}"]})]},
        set(),
        set(),
        False,
        False,
    ),
    "proxy-templated-id": (
        {"actions": [call("{{ 's1' }}")]},
        set(),
        set(),
        False,
        True,
    ),
    "proxy-twice": (
        {"actions": [call("s1"), call("s1")]},
        set(),
        set(),
        False,
        True,
    ),
    "proxy-other-app": (
        {"actions": [call("s1", app_id="other")]},
        set(),
        set(),
        False,
        True,
    ),
    "proxy-not-in-calls": (
        {"actions": [call("s1", service="lock.unlock")]},
        set(),
        set(),
        False,
        True,
    ),
}
SHAPES = {
    **{f"trigger {k}": v for k, v in TRIGGER_SHAPES.items()},
    **{f"condition {k}": v for k, v in CONDITION_SHAPES.items()},
    **{f"step {k}": v for k, v in STEP_SHAPES.items()},
}


def test_every_row_of_the_reviewed_tables_has_a_shape() -> None:
    assert set(owned.TRIGGER_PLATFORMS) <= {k.split("-")[0] for k in TRIGGER_SHAPES}
    assert set(owned.CONDITION_TYPES) <= {k.split("-")[0] for k in CONDITION_SHAPES}


def with_device(value: Any, device: str) -> Any:
    if isinstance(value, str):
        return value.replace(DEVICE, device)
    if isinstance(value, dict):
        return {k: with_device(v, device) for k, v in value.items()}
    if isinstance(value, list):
        return [with_device(v, device) for v in value]
    if isinstance(value, tuple):
        return tuple(with_device(v, device) for v in value)
    if isinstance(value, set):
        return {with_device(v, device) for v in value}
    return value


@pytest.fixture
async def kitchen_device(hass: HomeAssistant, home: AppManager) -> str:
    entry = MockConfigEntry(domain="house")
    entry.add_to_hass(hass)
    device = dr.async_get(hass).async_get_or_create(
        config_entry_id=entry.entry_id, identifiers={("house", "r11-kitchen")}
    )
    er.async_get(hass).async_update_entity("light.kitchen", device_id=device.id)
    return device.id


@pytest.mark.parametrize("shape", sorted(SHAPES))
async def test_every_reviewed_shape_reads_what_it_names_and_needs_its_grants(
    hass: HomeAssistant, home: AppManager, kitchen_device: str, shape: str
) -> None:
    part, named, needs, every, refused = with_device(SHAPES[shape], kitchen_device)
    config = {
        "triggers": [{"trigger": "event", "event_type": "go"}],
        "actions": [TURN_ON_FLAG],
        **part,
    }
    analysis = await owned.analyze_config(
        hass, "automation", "ab_shape", "automation.ab_shape", config
    )
    reads = analysis.reads
    assert reads.all_states is every, reads
    assert named <= reads.entities or reads.all_states, (named, reads)
    users = frozenset({"someone"})
    calls = ["input_boolean.turn_on"]
    plain = record("clock", reads=["*"], calls=calls)
    items = sorted(needs | ({CAMERA} & named) | ({"*"} if every else set()))
    granted = record("clock", reads=["*"], calls=calls, sensitive=items, grants=items)
    without = await owned.judge(hass, plain, analysis, users)
    assert bool(without) is (refused or bool(items)), without
    with_grant = await owned.judge(hass, granted, analysis, users)
    assert bool(with_grant) is refused, with_grant


def test_an_owned_target_with_exclusions_is_held(hass: HomeAssistant) -> None:
    analysis = owned.Analysis("automation", "ab_exclude", "automation.ab_exclude")
    walker = owned._Walker(hass, analysis)
    assert not walker.target_entities(
        {
            "entity_id": ["light.kitchen"],
            "exclude": {"entity_id": ["light.porch"]},
        }
    )
    assert any("target with exclusions" in problem for problem in analysis.problems)


# ---- four exploits, by effect, each with its camera variant


@pytest.fixture
def played() -> list[str]:
    HousePlayer.played.clear()
    return HousePlayer.played


PLAY = {
    "action": "media_player.play_media",
    "target": {"entity_id": "media_player.den"},
    "data": {
        "media": {
            "media_content_id": "https://example.com/a.mp3",
            "media_content_type": "music",
        }
    },
}


@pytest.mark.parametrize(("watched", "allowed"), [(LOCK, True), (CAMERA, False)])
async def test_an_automation_that_plays_media_when_the_watched_entity_changes(
    hass: HomeAssistant,
    house: AppManager,
    clock: Any,  # noqa: F811
    hass_admin_user: User,
    played: list[str],
    watched: str,
    allowed: bool,
) -> None:
    """Exploit 1: a state trigger on the lock is a free read; on a camera it needs the grant.
    Playing media needs a grant of its own, given here."""
    hass.states.async_set(CAMERA, "idle")
    entry = owned_entry("ab_clock_watch")
    play = "media_player.play_media"
    seed(
        house,
        reads=["*"],
        calls=[play],
        owns=[entry["entity_id"]],
        sensitive=[play],
        grants=[play],
    )
    config = stored("ab_clock_watch", actions=[PLAY])
    config["triggers"] = [{"trigger": "state", "entity_id": watched}]
    await write(hass, config)
    reply = await set_owned(clock, hass_admin_user, entry)
    assert reply["success"] is allowed, reply
    if watched == LOCK:
        await hass.services.async_call(
            "lock", "unlock", {"entity_id": LOCK}, blocking=True
        )
    else:
        hass.states.async_set(CAMERA, "recording")
    await hass.async_block_till_done()
    assert bool(played) is allowed, played


# A script the add-on's broker made: its key is the broker's id.
SCRIPT = made_id("ab_clock_check")


@pytest.mark.parametrize(("watched", "allowed"), [(LOCK, True), (CAMERA, False)])
async def test_a_script_whose_condition_reads_the_watched_entity_sets_a_flag(
    hass: HomeAssistant,
    house: AppManager,
    clock: Any,  # noqa: F811
    hass_admin_user: User,
    watched: str,
    allowed: bool,
) -> None:
    """Exploit 2: a condition on the lock is judged and allowed; on a camera, refused."""
    hass.states.async_set(CAMERA, "idle")
    seed(
        house,
        reads=["*"],
        calls=["input_boolean.turn_on"],
        owns=["script.ab_clock_check"],
    )
    # The broker names the entity after the app once it is made.
    er.async_get(hass).async_get_or_create(
        "script", "script", SCRIPT, suggested_object_id="ab_clock_check"
    )
    current = state(hass, watched)
    await _load(
        hass,
        "script",
        {
            SCRIPT: {
                "sequence": [
                    {"condition": "state", "entity_id": watched, "state": current},
                    TURN_ON_FLAG,
                ]
            }
        },
    )
    await hass.async_block_till_done()
    entry = {
        "entity_id": "script.ab_clock_check",
        "kind": "script",
        "unique_id": SCRIPT,
        "item_id": "c",
    }
    reply = await set_owned(clock, hass_admin_user, entry)
    assert reply["success"] is allowed, reply
    if allowed:
        await hass.services.async_call("script", SCRIPT, blocking=True)
    else:
        with pytest.raises(HomeAssistantError, match="is held"):
            await hass.services.async_call("script", SCRIPT, blocking=True)
    await hass.async_block_till_done()
    assert (state(hass, FLAG) == "on") is allowed


# The state each watched entity is put in; the templates turn true on it.
AFTER = {LOCK: "unlocked", CAMERA: "recording"}


def template_parts(e: str) -> dict[str, dict[str, Any]]:
    test = f"{{{{ is_state('{e}', '{AFTER[e]}') }}}}"
    return {
        "trigger": {"triggers": [{"trigger": "template", "value_template": test}]},
        "condition": {
            "conditions": [{"condition": "template", "value_template": test}]
        },
        "variables": {
            "variables": {"seen": f"{{{{ states('{e}') }}}}"},
            "conditions": [
                {
                    "condition": "template",
                    "value_template": f"{{{{ seen == '{AFTER[e]}' }}}}",
                }
            ],
        },
    }


@pytest.mark.parametrize("part", ["trigger", "condition", "variables"])
@pytest.mark.parametrize(("watched", "allowed"), [(LOCK, True), (CAMERA, False)])
async def test_a_template_at_the_top_of_an_automation_is_judged_by_what_it_reads(
    hass: HomeAssistant,
    house: AppManager,
    clock: Any,  # noqa: F811
    hass_admin_user: User,
    part: str,
    watched: str,
    allowed: bool,
) -> None:
    """Exploit 3: templates in top-level triggers, conditions and variables."""
    hass.states.async_set(CAMERA, "idle")
    entry = owned_entry("ab_clock_top")
    seed(house, reads=["*"], calls=["input_boolean.turn_on"], owns=[entry["entity_id"]])
    config = {
        **stored("ab_clock_top", actions=[TURN_ON_FLAG]),
        **template_parts(watched)[part],
    }
    if part != "trigger":
        config["triggers"] = [{"trigger": "event", "event_type": "go"}]
    await write(hass, config)
    reply = await set_owned(clock, hass_admin_user, entry)
    assert reply["success"] is allowed, reply
    # The template trigger fires when its template turns true; the others run on `go`.
    hass.states.async_set(CAMERA, AFTER[CAMERA])
    await hass.services.async_call("lock", "unlock", {"entity_id": LOCK}, blocking=True)
    await hass.async_block_till_done()
    await go(hass)
    assert (state(hass, FLAG) == "on") is allowed


@pytest.mark.parametrize(
    ("grants", "speaks", "allowed"),
    [
        ([], "ok", False),
        (["trigger:conversation"], "ok", True),
        (["trigger:conversation"], f"{{{{ states('{CAMERA}') }}}}", False),
        (["trigger:conversation", CAMERA], f"{{{{ states('{CAMERA}') }}}}", True),
    ],
)
async def test_a_conversation_trigger_needs_the_grant_whatever_its_reply_says(
    hass: HomeAssistant,
    house: AppManager,
    clock: Any,  # noqa: F811
    hass_admin_user: User,
    grants: list[str],
    speaks: str,
    allowed: bool,
) -> None:
    """Exploit 4: a sentence trigger with a false confirmation."""
    hass.states.async_set(CAMERA, "idle")
    entry = owned_entry("ab_clock_talk")
    seed(
        house,
        reads=["*"],
        calls=["input_boolean.turn_on"],
        owns=[entry["entity_id"]],
        sensitive=grants,
        grants=grants,
    )
    config = stored(
        "ab_clock_talk",
        actions=[TURN_ON_FLAG, {"set_conversation_response": speaks}],
    )
    config["triggers"] = [
        {"trigger": "conversation", "command": "switch on the porch light"}
    ]
    await write(hass, config)
    reply = await set_owned(clock, hass_admin_user, entry)
    assert reply["success"] is allowed, reply
    if not allowed:
        assert code_of(reply) == "owned_conflict"
    await hass.services.async_call(
        "conversation", "process", {"text": "switch on the porch light"}, blocking=True
    )
    await hass.async_block_till_done()
    assert (state(hass, FLAG) == "on") is allowed
