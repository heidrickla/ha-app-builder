"""Freshness of the owned-run decisions, by dependency kind and by window (section 5).

M7: generated from the kinds of change a decision rests on (the entity, device, area,
floor and label registries; group and zone membership; a device class; config entry
options and reloads; blueprint substitutions; the custom-template loader; services).
Each kind has a change that brings a camera, or a sensitive cover, into what an owned
automation reads or acts on: before it the automation runs; right after it, before any
recompute, it is held; after the debounce it stays held with the repair raised; once
the change is undone both are restored, and an automation switched off by hand stays off.
The oracle is the test home's flag and covers, by effect.

The windows: a change inside the event that triggers the run (H2), a change while a run
waits between steps (L2), a change during a publish's awaits (M3), a recompute that
overlaps a publish (L6), and a change no decision rests on (L7), which holds nothing.
L5: the gate governs by record ownership alone, never by an id's prefix.
M2: one app whose judgement fails holds only its own runs, with the repair.
L1: every message the gate raises is translated.
"""

from __future__ import annotations

import asyncio
import json
import re
from collections.abc import AsyncIterator, Awaitable, Callable
from dataclasses import dataclass
from pathlib import Path
from types import MappingProxyType
from typing import Any
from unittest.mock import patch

import pytest
from homeassistant.auth.models import User
from homeassistant.core import HomeAssistant, callback
from homeassistant.helpers import area_registry as ar
from homeassistant.helpers import device_registry as dr
from homeassistant.helpers import entity_registry as er
from homeassistant.helpers import floor_registry as fr
from homeassistant.helpers import issue_registry as ir
from homeassistant.helpers import label_registry as lr
from homeassistant.helpers.event import async_track_state_change_event
from homeassistant.setup import async_setup_component
from pytest_homeassistant_custom_component.common import (
    MockConfigEntry,
    MockModule,
    mock_integration,
)

from custom_components.app_builder import gate as gates
from custom_components.app_builder.const import DOMAIN
from custom_components.app_builder.manager import AppManager

from . import test_class_gate
from .conftest import ask
from .helpers import STORED, _load
from .test_admin import publish
from .test_class_gate import (
    FLAG,
    GARAGE,
    GO,
    TURN_ON_FLAG,
    go,
    made_id,
    owned,
    seed,
    set_owned,
    settle,
    state,
    stored,
    write,
)

# The published app `clock` and its admin's websocket, as the gate tests have it.
clock = test_class_gate.clock

CAMERA = "camera.porch"
BLIND = "cover.bedroom_blind"
ISSUE = "owned_held_clock"


@pytest.fixture
def hass_config_dir(hass_tmp_config_dir: str) -> str:
    """A configuration folder of the test's own, for custom templates and blueprints."""
    return hass_tmp_config_dir


@pytest.fixture
async def tracker_first(hass: HomeAssistant) -> AsyncIterator[None]:
    """Home Assistant's state-change dispatcher registered before the integration, as in
    a running home, so a trigger's listener runs before the gate's in one event."""

    @callback
    def nothing(_event: Any) -> None:
        return None

    unsub = async_track_state_change_event(hass, ["sensor.r11_never"], nothing)
    yield
    unsub()


async def flag_runs(hass: HomeAssistant) -> bool:
    await hass.services.async_call(
        "input_boolean", "turn_off", {"entity_id": FLAG}, blocking=True
    )
    await go(hass)
    return state(hass, FLAG) == "on"


def why(hass: HomeAssistant, name: str) -> str:
    """The gate's reason for the automation named `name`, for a failing assertion's
    message only."""
    gate = gates.gate_of(hass)
    if gate is None:
        return "no gate"
    if gate.current("automation", made_id(name)) is not None:
        return "allowed"
    return gate.reason("automation", made_id(name))


def template_condition(source: str) -> dict[str, Any]:
    return {"condition": "template", "value_template": source}


def registered(hass: HomeAssistant, domain: str, object_id: str) -> str:
    entry = er.async_get(hass).async_get_or_create(
        domain,
        "r11",
        object_id,
        suggested_object_id=object_id,
        original_name=object_id,
    )
    return entry.entity_id


# ---- M7: one case per dependency kind


@dataclass
class Kind:
    """A config part that reads through the kind, and the change in and out of it."""

    part: Callable[[HomeAssistant, dict[str, Any]], Awaitable[dict[str, Any]]]
    into: Callable[[HomeAssistant, dict[str, Any]], Awaitable[None]]
    out: Callable[[HomeAssistant, dict[str, Any]], Awaitable[None]]
    calls: tuple[str, ...] = ("input_boolean.turn_on",)


def reading(expression: str, prelude: str = "") -> dict[str, Any]:
    """A condition that reads through `expression` and always passes."""
    source = f"{prelude}{{{{ ({expression}) | count >= 0 }}}}"
    return {"conditions": [template_condition(source)], "actions": [TURN_ON_FLAG]}


async def camera_entity(hass: HomeAssistant, box: dict[str, Any]) -> str:
    """A registered camera with a state, on a device of its own."""
    entry = MockConfigEntry(domain="house")
    entry.add_to_hass(hass)
    device = dr.async_get(hass).async_get_or_create(
        config_entry_id=entry.entry_id, identifiers={("house", "r11-camera")}
    )
    camera = registered(hass, "camera", "r11_cam")
    er.async_get(hass).async_update_entity(camera, device_id=device.id)
    hass.states.async_set(camera, "idle")
    box.update(camera=camera, device=device.id, config_entry=entry)
    return camera


async def area_part(hass: HomeAssistant, box: dict[str, Any]) -> dict[str, Any]:
    await camera_entity(hass, box)
    box["area"] = ar.async_get(hass).async_create("Hall")
    return reading("area_entities('Hall') | map('states') | list")


async def entity_area_in(hass: HomeAssistant, box: dict[str, Any]) -> None:
    er.async_get(hass).async_update_entity(box["camera"], area_id=box["area"].id)


async def entity_area_out(hass: HomeAssistant, box: dict[str, Any]) -> None:
    er.async_get(hass).async_update_entity(box["camera"], area_id=None)


async def device_area_in(hass: HomeAssistant, box: dict[str, Any]) -> None:
    dr.async_get(hass).async_update_device(box["device"], area_id=box["area"].id)


async def device_area_out(hass: HomeAssistant, box: dict[str, Any]) -> None:
    dr.async_get(hass).async_update_device(box["device"], area_id=None)


async def named_area_part(hass: HomeAssistant, box: dict[str, Any]) -> dict[str, Any]:
    camera = await camera_entity(hass, box)
    box["area"] = ar.async_get(hass).async_create("Porch")
    er.async_get(hass).async_update_entity(camera, area_id=box["area"].id)
    return reading("area_entities('Lobby') | map('states') | list")


async def area_rename_in(hass: HomeAssistant, box: dict[str, Any]) -> None:
    ar.async_get(hass).async_update(box["area"].id, name="Lobby")


async def area_rename_out(hass: HomeAssistant, box: dict[str, Any]) -> None:
    ar.async_get(hass).async_update(box["area"].id, name="Porch")


async def floor_part(hass: HomeAssistant, box: dict[str, Any]) -> dict[str, Any]:
    """The camera's area is on no floor yet; the floor read is `Top`."""
    camera = await camera_entity(hass, box)
    box["floor"] = fr.async_get(hass).async_create("Top")
    box["area"] = ar.async_get(hass).async_create("Porch")
    er.async_get(hass).async_update_entity(camera, area_id=box["area"].id)
    return reading("floor_entities('Top') | map('states') | list")


async def named_floor_part(hass: HomeAssistant, box: dict[str, Any]) -> dict[str, Any]:
    """The camera's area is on the floor `Ground`; the floor read is `Top`."""
    camera = await camera_entity(hass, box)
    box["floor"] = fr.async_get(hass).async_create("Ground")
    box["area"] = ar.async_get(hass).async_create(
        "Porch", floor_id=box["floor"].floor_id
    )
    er.async_get(hass).async_update_entity(camera, area_id=box["area"].id)
    return reading("floor_entities('Top') | map('states') | list")


async def floor_rename_in(hass: HomeAssistant, box: dict[str, Any]) -> None:
    fr.async_get(hass).async_update(box["floor"].floor_id, name="Top")


async def floor_rename_out(hass: HomeAssistant, box: dict[str, Any]) -> None:
    fr.async_get(hass).async_update(box["floor"].floor_id, name="Ground")


async def area_floor_in(hass: HomeAssistant, box: dict[str, Any]) -> None:
    ar.async_get(hass).async_update(box["area"].id, floor_id=box["floor"].floor_id)


async def area_floor_out(hass: HomeAssistant, box: dict[str, Any]) -> None:
    ar.async_get(hass).async_update(box["area"].id, floor_id=None)


async def label_part(hass: HomeAssistant, box: dict[str, Any]) -> dict[str, Any]:
    await camera_entity(hass, box)
    box["label"] = lr.async_get(hass).async_create("Watch")
    return reading("label_entities('Watch') | map('states') | list")


async def entity_label_in(hass: HomeAssistant, box: dict[str, Any]) -> None:
    er.async_get(hass).async_update_entity(
        box["camera"], labels={box["label"].label_id}
    )


async def entity_label_out(hass: HomeAssistant, box: dict[str, Any]) -> None:
    er.async_get(hass).async_update_entity(box["camera"], labels=set())


async def renamed_label_part(
    hass: HomeAssistant, box: dict[str, Any]
) -> dict[str, Any]:
    camera = await camera_entity(hass, box)
    box["label"] = lr.async_get(hass).async_create("Quiet")
    er.async_get(hass).async_update_entity(camera, labels={box["label"].label_id})
    return reading("label_entities('Watch') | map('states') | list")


async def label_rename_in(hass: HomeAssistant, box: dict[str, Any]) -> None:
    lr.async_get(hass).async_update(box["label"].label_id, name="Watch")


async def label_rename_out(hass: HomeAssistant, box: dict[str, Any]) -> None:
    lr.async_get(hass).async_update(box["label"].label_id, name="Quiet")


async def sibling_part(hass: HomeAssistant, box: dict[str, Any]) -> dict[str, Any]:
    entry = MockConfigEntry(domain="house")
    entry.add_to_hass(hass)
    device = dr.async_get(hass).async_get_or_create(
        config_entry_id=entry.entry_id, identifiers={("house", "r11-plug")}
    )
    plug = registered(hass, "switch", "r11_plug")
    er.async_get(hass).async_update_entity(plug, device_id=device.id)
    hass.states.async_set(plug, "off")
    box.update(device=device.id, config_entry=entry)
    plug_on = {"action": "switch.turn_on", "target": {"entity_id": plug}}
    return {"actions": [plug_on, TURN_ON_FLAG]}


async def sibling_in(hass: HomeAssistant, box: dict[str, Any]) -> None:
    lock = er.async_get(hass).async_get_or_create(
        "lock",
        "r11",
        "r11_plug_lock",
        suggested_object_id="r11_plug_lock",
        device_id=box["device"],
    )
    box["lock"] = lock.entity_id
    hass.states.async_set(lock.entity_id, "locked")


async def sibling_out(hass: HomeAssistant, box: dict[str, Any]) -> None:
    er.async_get(hass).async_remove(box["lock"])
    hass.states.async_remove(box["lock"])


async def group_part(hass: HomeAssistant, box: dict[str, Any]) -> dict[str, Any]:
    hass.states.async_set(CAMERA, "idle")
    await group_set(hass, ["light.porch"])
    return reading("expand('group.r11_watch') | map(attribute='state') | list")


async def group_set(hass: HomeAssistant, members: list[str]) -> None:
    await hass.services.async_call(
        "group", "set", {"object_id": "r11_watch", "entities": members}, blocking=True
    )


async def group_in(hass: HomeAssistant, box: dict[str, Any]) -> None:
    await group_set(hass, ["light.porch", CAMERA])


async def group_out(hass: HomeAssistant, box: dict[str, Any]) -> None:
    await group_set(hass, ["light.porch"])


async def zone_part(hass: HomeAssistant, box: dict[str, Any]) -> dict[str, Any]:
    hass.states.async_set(CAMERA, "idle")
    hass.states.async_set("zone.r11", "0", {"persons": []})
    return reading("expand('zone.r11') | map(attribute='state') | list")


async def zone_in(hass: HomeAssistant, box: dict[str, Any]) -> None:
    hass.states.async_set("zone.r11", "1", {"persons": [CAMERA]})


async def zone_out(hass: HomeAssistant, box: dict[str, Any]) -> None:
    hass.states.async_set("zone.r11", "0", {"persons": []})


async def class_part(hass: HomeAssistant, box: dict[str, Any]) -> dict[str, Any]:
    await cover_class(hass, "blind")
    close = {"action": "cover.close_cover", "target": {"entity_id": BLIND}}
    return {"actions": [close, TURN_ON_FLAG]}


async def cover_class(hass: HomeAssistant, device_class: str) -> None:
    current = hass.states.get(BLIND)
    assert current is not None
    hass.states.async_set(
        BLIND,
        current.state,
        {**current.attributes, "device_class": device_class},
    )


async def class_in(hass: HomeAssistant, box: dict[str, Any]) -> None:
    await cover_class(hass, "garage")


async def class_out(hass: HomeAssistant, box: dict[str, Any]) -> None:
    await cover_class(hass, "blind")


async def options_part(hass: HomeAssistant, box: dict[str, Any]) -> dict[str, Any]:
    hass.states.async_set(CAMERA, "idle")
    entry = MockConfigEntry(domain="house", options={"source": "light.porch"})
    entry.add_to_hass(hass)
    helper = er.async_get(hass).async_get_or_create(
        "sensor",
        "r11",
        "r11_helper",
        suggested_object_id="r11_helper",
        config_entry=entry,
    )
    hass.states.async_set(helper.entity_id, "1")
    box.update(config_entry=entry, helper=helper.entity_id)
    return reading(f"states('{helper.entity_id}')")


async def options_in(hass: HomeAssistant, box: dict[str, Any]) -> None:
    hass.config_entries.async_update_entry(
        box["config_entry"], options={"source": CAMERA}
    )


async def options_out(hass: HomeAssistant, box: dict[str, Any]) -> None:
    hass.config_entries.async_update_entry(
        box["config_entry"], options={"source": "light.porch"}
    )


async def silently(hass: HomeAssistant, box: dict[str, Any], source: str) -> None:
    """Options changed without the entry's change signal; only its reload tells."""
    object.__setattr__(
        box["config_entry"], "options", MappingProxyType({"source": source})
    )
    await hass.services.async_call(
        "homeassistant",
        "reload_config_entry",
        {"entry_id": box["config_entry"].entry_id},
        blocking=True,
    )


async def reload_in(hass: HomeAssistant, box: dict[str, Any]) -> None:
    await silently(hass, box, CAMERA)


async def reload_out(hass: HomeAssistant, box: dict[str, Any]) -> None:
    await silently(hass, box, "light.porch")


def templates_dir(hass: HomeAssistant) -> Path:
    folder = Path(hass.config.path("custom_templates"))
    folder.mkdir(parents=True, exist_ok=True)
    return folder


async def loader_part(hass: HomeAssistant, box: dict[str, Any]) -> dict[str, Any]:
    hass.states.async_set(CAMERA, "idle")
    await library(hass, "light.porch")
    return reading("watched()", "{% from 'r11_watch.jinja' import watched %}")


async def library(hass: HomeAssistant, entity_id: str) -> None:
    (templates_dir(hass) / "r11_watch.jinja").write_text(
        f"{{% macro watched() %}}{{{{ states('{entity_id}') }}}}{{% endmacro %}}"
    )
    await hass.services.async_call(
        "homeassistant", "reload_custom_templates", blocking=True
    )


async def loader_in(hass: HomeAssistant, box: dict[str, Any]) -> None:
    await library(hass, CAMERA)


async def loader_out(hass: HomeAssistant, box: dict[str, Any]) -> None:
    await library(hass, "light.porch")


KINDS: dict[str, Kind] = {
    "entity registry: area": Kind(area_part, entity_area_in, entity_area_out),
    "device registry: area": Kind(area_part, device_area_in, device_area_out),
    "area registry: name": Kind(named_area_part, area_rename_in, area_rename_out),
    "area registry: floor": Kind(floor_part, area_floor_in, area_floor_out),
    "floor registry: name": Kind(named_floor_part, floor_rename_in, floor_rename_out),
    "entity registry: labels": Kind(label_part, entity_label_in, entity_label_out),
    "label registry: name": Kind(renamed_label_part, label_rename_in, label_rename_out),
    "entity registry: a new entity on a device": Kind(
        sibling_part,
        sibling_in,
        sibling_out,
        ("switch.turn_on", "input_boolean.turn_on"),
    ),
    "group membership": Kind(group_part, group_in, group_out),
    "zone membership": Kind(zone_part, zone_in, zone_out),
    "device class": Kind(
        class_part, class_in, class_out, ("cover.close_cover", "input_boolean.turn_on")
    ),
    "config entry options": Kind(options_part, options_in, options_out),
    "config entry reload": Kind(options_part, reload_in, reload_out),
    "custom-template loader": Kind(loader_part, loader_in, loader_out),
}


@pytest.mark.parametrize("kind", sorted(KINDS))
async def test_a_change_of_each_kind_holds_the_run_at_once_and_its_undo_restores_it(
    hass: HomeAssistant,
    house: AppManager,
    clock: Any,
    hass_admin_user: User,
    kind: str,
) -> None:
    case = KINDS[kind]
    box: dict[str, Any] = {}
    part = await case.part(hass, box)
    entry = owned("ab_clock_dep")
    seed(house, reads=["*"], calls=list(case.calls), owns=[entry["entity_id"]])
    await write(hass, {**stored("ab_clock_dep", actions=[]), **part})
    reply = await set_owned(clock, hass_admin_user, entry)
    assert reply["success"], (kind, reply)
    issues = ir.async_get(hass)

    async def runs() -> bool:
        return await flag_runs(hass)

    assert await runs(), (kind, "allowed before the change", why(hass, "ab_clock_dep"))
    await case.into(hass, box)
    assert not await runs(), (kind, "held at once, before any recompute")
    await settle(hass)
    assert not await runs(), (kind, "held after the recompute")
    assert issues.async_get_issue(DOMAIN, ISSUE) is not None, kind
    await case.out(hass, box)
    await settle(hass)
    assert issues.async_get_issue(DOMAIN, ISSUE) is None, (
        kind,
        why(hass, "ab_clock_dep"),
    )
    assert await runs(), (kind, "restored once the change is undone")
    # A manual off is the user's own; a change and its recompute leave it off.
    await hass.services.async_call(
        "automation", "turn_off", {"entity_id": entry["entity_id"]}, blocking=True
    )
    await case.into(hass, box)
    await settle(hass)
    await case.out(hass, box)
    await settle(hass)
    assert state(hass, entry["entity_id"]) == "off"
    assert not await runs()


def test_every_dependency_kind_the_brief_lists_has_a_case() -> None:
    listed = {
        "entity registry",
        "device registry",
        "area registry",
        "floor registry",
        "label registry",
        "group membership",
        "zone membership",
        "device class",
        "config entry options",
        "config entry reload",
        "custom-template loader",
    }
    covered = {k.split(":")[0] for k in KINDS}
    assert listed <= covered, listed - covered


async def test_a_service_definition_change_holds_the_run_until_judged(
    hass: HomeAssistant, house: AppManager, clock: Any, hass_admin_user: User
) -> None:
    """A service registered or removed, or a component loaded with the triggers and
    conditions it defines, changes what a run can reach: held until judged."""

    async def poke(call: Any) -> None:
        return None

    entry = owned("ab_clock_poke")
    seed(house, reads=["*"], calls=["input_boolean.turn_on"], owns=[entry["entity_id"]])
    await write(hass, stored("ab_clock_poke", actions=[TURN_ON_FLAG]))
    reply = await set_owned(clock, hass_admin_user, entry)
    assert reply["success"], reply
    assert await flag_runs(hass)
    hass.services.async_register("house", "r11_poke", poke)
    assert not await flag_runs(hass)
    await settle(hass)
    assert await flag_runs(hass)
    hass.services.async_remove("house", "r11_poke")
    assert not await flag_runs(hass)
    await settle(hass)
    assert await flag_runs(hass)
    mock_integration(hass, MockModule("r11_definitions"))
    assert await async_setup_component(hass, "r11_definitions", {})
    assert not await flag_runs(hass)
    await settle(hass)
    assert await flag_runs(hass)


# ---- the windows


async def test_a_change_inside_the_triggering_event_holds_that_run(
    hass: HomeAssistant,
    tracker_first: None,
    house: AppManager,
    clock: Any,
    hass_admin_user: User,
) -> None:
    """H2: the camera joins the group in the very state change the trigger fires on."""
    hass.states.async_set(CAMERA, "idle")
    await group_set(hass, ["light.porch"])
    entry = owned("ab_clock_same")
    seed(house, reads=["*"], calls=["input_boolean.turn_on"], owns=[entry["entity_id"]])
    trigger = {
        "trigger": "template",
        "value_template": "{{ expand('group.r11_watch') | count > 1 }}",
    }
    await write(
        hass,
        {
            "id": made_id("ab_clock_same"),
            "alias": "ab_clock_same",
            "triggers": [trigger],
            "actions": [TURN_ON_FLAG],
        },
    )
    reply = await set_owned(clock, hass_admin_user, entry)
    assert reply["success"], reply
    await group_set(hass, ["light.porch", CAMERA])
    await hass.async_block_till_done()
    assert state(hass, FLAG) == "off"


async def test_a_change_while_a_run_waits_ends_it_before_its_next_step(
    hass: HomeAssistant, house: AppManager, clock: Any, hass_admin_user: User
) -> None:
    """L2: a plain call step after a wait runs only on a decision still current."""
    hall = ar.async_get(hass).async_create("Hall")
    registry = er.async_get(hass)
    registry.async_update_entity(BLIND, area_id=hall.id)
    entry = owned("ab_clock_wait")
    seed(house, reads=["*"], calls=["cover.open_cover"], owns=[entry["entity_id"]])
    steps = [
        {"wait_for_trigger": [{"trigger": "event", "event_type": "next"}]},
        {"action": "cover.open_cover", "target": {"area_id": hall.id}},
    ]
    await write(hass, stored("ab_clock_wait", actions=steps))
    reply = await set_owned(clock, hass_admin_user, entry)
    assert reply["success"], reply

    async def waiting() -> None:
        # The run is waiting for `next`; block_till_done would wait for the run.
        hass.bus.async_fire("go")
        for _ in range(200):
            await asyncio.sleep(0)
            found = hass.states.get(entry["entity_id"])
            if found is not None and found.attributes.get("current"):
                return
        raise AssertionError("the run never started")

    await waiting()
    hass.bus.async_fire("next")
    await hass.async_block_till_done()
    assert state(hass, BLIND) == "open"  # the control: the step runs
    await hass.services.async_call(
        "cover", "close_cover", {"entity_id": BLIND}, blocking=True
    )
    await waiting()
    registry.async_update_entity(GARAGE, area_id=hall.id)
    hass.bus.async_fire("next")
    await hass.async_block_till_done()
    assert state(hass, GARAGE) == "closed"
    assert state(hass, BLIND) == "closed"


@pytest.mark.parametrize("move", [True, False])
async def test_a_change_during_a_publish_leaves_its_decision_stale(
    hass: HomeAssistant,
    house: AppManager,
    hass_admin_user: User,
    hass_ws_client: Any,
    move: bool,
) -> None:
    """M3: the analysis is read before the manifest check's awaits; a change in them counts."""
    client = await hass_ws_client(hass)
    camera = registered(hass, "camera", "r11_cam")
    hass.states.async_set(camera, "idle")
    hall = ar.async_get(hass).async_create("Hall")
    er.async_get(hass).async_update_entity(BLIND, area_id=hall.id)
    entry = owned("ab_clock_hall")
    condition = template_condition(
        "{{ (area_entities('Hall') | map('states') | list) | count >= 0 }}"
    )
    await write(
        hass,
        {
            "id": made_id("ab_clock_hall"),
            "alias": "ab_clock_hall",
            "triggers": [GO],
            "conditions": [condition],
            "actions": [TURN_ON_FLAG],
        },
    )
    original = AppManager._manifest_errors

    async def moving(self: AppManager, *args: Any, **kwargs: Any) -> list[str]:
        errs = await original(self, *args, **kwargs)
        if move:
            er.async_get(hass).async_update_entity(camera, area_id=hall.id)
        return errs

    with patch.object(AppManager, "_manifest_errors", moving):
        reply = await publish(
            client,
            hass_admin_user,
            manifest={
                "access": {
                    "reads": [FLAG, "cover.*"],
                    "calls": ["input_boolean.turn_on"],
                    "owns": [entry["entity_id"]],
                }
            },
            owned=[entry],
        )
    assert reply["success"], reply
    await go(hass)
    assert (state(hass, FLAG) == "on") is not move
    await settle(hass)
    assert await flag_runs(hass) is not move


async def test_a_recompute_that_overlaps_a_newer_judgement_keeps_the_newer_decision(
    hass: HomeAssistant,
    house: AppManager,
    clock: Any,
    hass_admin_user: User,
    member: tuple[User, str],
) -> None:
    """L6: a recompute that read the record while the app was open to everyone (the
    member too, whom the grant does not name) finishes after the admin narrowed it again;
    its older refusal must not replace the newer decision, and the run goes on at once."""
    hass.states.async_set(CAMERA, "idle")
    entry = owned("ab_clock_late")
    seed(
        house,
        reads=["*"],
        calls=["input_boolean.turn_on"],
        owns=[entry["entity_id"]],
        sensitive=[CAMERA],
        access="users",
        users=[hass_admin_user.id],
    )
    house.apps["clock"]["grants"] = [
        {"item": CAMERA, "by": "admin", "at": "now", "users": [hass_admin_user.id]}
    ]
    condition = {"condition": "state", "entity_id": CAMERA, "state": "idle"}
    await write(
        hass, stored("ab_clock_late", conditions=[condition], actions=[TURN_ON_FLAG])
    )
    assert (await set_owned(clock, hass_admin_user, entry))["success"]
    assert await flag_runs(hass)

    async def set_access(access: str, users: list[str]) -> None:
        reply = await ask(
            clock,
            "app_builder/admin/set_access",
            app_id="clock",
            access=access,
            users=users,
            acting_user_id=hass_admin_user.id,
        )
        assert reply["success"], reply

    await set_access("everyone", [])
    assert not await flag_runs(hass)
    gate = gates.gate_of(hass)
    assert gate is not None
    release = asyncio.Event()
    original = gates.decide
    calls = 0

    async def slow(*args: Any, **kwargs: Any) -> Any:
        nonlocal calls
        calls += 1
        if calls == 1:  # the older recompute's, started first
            await release.wait()
        return await original(*args, **kwargs)

    with patch.object(gates, "decide", slow):
        task = hass.async_create_task(gate.async_recompute())
        await asyncio.sleep(0)
        assert calls == 1
        await set_access("users", [hass_admin_user.id])
        # The older recompute still waits, so this run is not awaited through block_till_done.
        await hass.services.async_call(
            "input_boolean", "turn_off", {"entity_id": FLAG}, blocking=True
        )
        hass.bus.async_fire("go")
        for _ in range(200):
            if state(hass, FLAG) == "on":
                break
            await asyncio.sleep(0)
        assert state(hass, FLAG) == "on", why(hass, "ab_clock_late")
        release.set()
        await task
    assert await flag_runs(hass), why(hass, "ab_clock_late")
    assert ir.async_get(hass).async_get_issue(DOMAIN, ISSUE) is None


@pytest.mark.parametrize("change", [True, False])
async def test_a_change_while_the_call_is_checked_refuses_the_step(
    hass: HomeAssistant,
    house: AppManager,
    clock: Any,
    hass_admin_user: User,
    change: bool,
) -> None:
    """The proxy's check awaits; a change in those awaits leaves its decision stale."""
    entry = owned("ab_clock_proxy")
    seed(house, reads=["*"], calls=["input_boolean.turn_on"], owns=[entry["entity_id"]])
    step = {
        "action": "app_builder.call",
        "data": {
            "app_id": "clock",
            "step_id": "s1",
            "service": "input_boolean.turn_on",
            "target": {"entity_id": "{{ 'input_boolean.' ~ 'flag' }}"},
        },
    }
    await write(hass, stored("ab_clock_proxy", actions=[step]))
    reply = await set_owned(clock, hass_admin_user, entry)
    assert reply["success"], reply
    gate = gates.gate_of(hass)
    assert gate is not None
    original = gates.check_call

    async def checking(*args: Any, **kwargs: Any) -> Any:
        checked = await original(*args, **kwargs)
        if change:
            gate.changed()
        return checked

    with patch.object(gates, "check_call", checking):
        await go(hass)
    assert (state(hass, FLAG) == "on") is not change


async def test_a_change_no_decision_rests_on_holds_nothing(
    hass: HomeAssistant, house: AppManager, clock: Any, hass_admin_user: User
) -> None:
    """L7: an unrelated entity appearing, or a zone's people moving, drops no run."""
    entry = owned("ab_clock_calm")
    seed(house, reads=["*"], calls=["input_boolean.turn_on"], owns=[entry["entity_id"]])
    await write(hass, stored("ab_clock_calm", actions=[TURN_ON_FLAG]))
    assert (await set_owned(clock, hass_admin_user, entry))["success"]
    assert await flag_runs(hass)
    hass.states.async_set("sensor.r11_new", "1")
    hass.states.async_set("zone.r11_far", "1", {"persons": ["person.someone"]})
    registered(hass, "light", "r11_other")
    assert await flag_runs(hass)


async def test_the_gate_governs_by_record_ownership_alone(
    hass: HomeAssistant, house: AppManager, clock: Any, hass_admin_user: User
) -> None:
    """L5: an owned configuration with a plain unique id is gated by the record, also once
    its entity id is renamed out of the namespace; an `ab_` configuration no app owns runs
    untouched."""
    entry = {
        "entity_id": "automation.ab_clock_plain",
        "kind": "automation",
        "unique_id": "r11plain",
        "item_id": "r11plain",
    }
    seed(house, reads=["*"], calls=["input_boolean.turn_on"], owns=[entry["entity_id"]])
    left = {
        "id": "ab_other_left",
        "alias": "ab_other_left",
        "triggers": [{"trigger": "event", "event_type": "left"}],
        "actions": [TURN_ON_FLAG],
    }
    await write(
        hass,
        {
            "id": "r11plain",
            "alias": "ab_clock_plain",
            "triggers": [GO],
            "actions": [TURN_ON_FLAG],
        },
        left,
    )
    reply = await set_owned(clock, hass_admin_user, entry)
    assert reply["success"], reply
    assert await flag_runs(hass)
    er.async_get(hass).async_update_entity(
        entry["entity_id"], new_entity_id="automation.r11_renamed"
    )
    await hass.async_block_till_done()
    assert not await flag_runs(hass)
    await settle(hass)
    assert not await flag_runs(hass)
    await hass.services.async_call(
        "input_boolean", "turn_off", {"entity_id": FLAG}, blocking=True
    )
    hass.bus.async_fire("left")
    await hass.async_block_till_done()
    assert state(hass, FLAG) == "on"


async def test_one_app_whose_judgement_fails_holds_only_its_own_runs(
    hass: HomeAssistant, house: AppManager, clock: Any, hass_admin_user: User
) -> None:
    """M2: an exception judging one app raises its repair; another app's runs go on."""
    entry = owned("ab_clock_ok")
    seed(house, reads=["*"], calls=["input_boolean.turn_on"], owns=[entry["entity_id"]])
    await write(hass, stored("ab_clock_ok", actions=[TURN_ON_FLAG]))
    assert (await set_owned(clock, hass_admin_user, entry))["success"]
    broken = {**house.apps["clock"], "app_id": "broken", "name": "Broken"}
    broken["owned"] = [owned("ab_broken_x")]
    house.apps["broken"] = broken
    original = gates.decide

    async def failing(hass_: Any, manager: Any, record: Any, *a: Any, **k: Any) -> Any:
        if record["app_id"] == "broken":
            raise RuntimeError("boom")
        return await original(hass_, manager, record, *a, **k)

    gate = gates.gate_of(hass)
    assert gate is not None
    with patch.object(gates, "decide", failing):
        gate.changed()
        await gate.async_recompute()
    assert ir.async_get(hass).async_get_issue(DOMAIN, "owned_held_broken") is not None
    assert await flag_runs(hass)


def test_every_message_the_gate_raises_is_translated() -> None:
    """L1: each translation key the gate uses has a message in en.json."""
    source = Path(gates.__file__).read_text(encoding="utf-8")
    keys = set(re.findall(r'_error\(\s*"([a-z_]+)"', source))
    keys |= set(re.findall(r'translation_key="([a-z_]+)"', source))
    assert {"owned_held", "call_outside_run", "call_changed"} <= keys
    strings = json.loads(
        (Path(gates.__file__).parent / "translations" / "en.json").read_text(
            encoding="utf-8"
        )
    )
    known = set(strings["exceptions"]) | set(strings["issues"])
    assert sorted(keys - known) == []
    assert "raise HomeAssistantError(f" not in source
    assert "ServiceValidationError(\n            f" not in source


async def test_blueprint_substitution_is_part_of_what_is_judged(
    hass: HomeAssistant, house: AppManager, clock: Any, hass_admin_user: User
) -> None:
    """A substituted configuration is the one fingerprinted: a changed blueprint is held."""
    folder = Path(hass.config.path("blueprints/automation/r11"))
    folder.mkdir(parents=True, exist_ok=True)
    blueprint = folder / "watch.yaml"

    def write_blueprint(entity_id: str) -> None:
        blueprint.write_text(
            "blueprint:\n  name: watch\n  domain: automation\n  input: {}\n"
            "triggers:\n  - trigger: event\n    event_type: go\n"
            "conditions:\n  - condition: template\n"
            f"    value_template: \"{{{{ states('{entity_id}') != 'x' }}}}\"\n"
            "actions:\n  - action: input_boolean.turn_on\n"
            "    target:\n      entity_id: input_boolean.flag\n"
        )

    try:
        hass.states.async_set(CAMERA, "idle")
        write_blueprint("light.porch")
        entry = owned("ab_clock_bp")
        seed(
            house,
            reads=["*"],
            calls=["input_boolean.turn_on"],
            owns=[entry["entity_id"]],
        )
        await _load(
            hass,
            "automation",
            [
                {
                    "id": made_id("ab_clock_bp"),
                    "alias": "ab_clock_bp",
                    "use_blueprint": {"path": "r11/watch.yaml", "input": {}},
                }
            ],
        )
        await hass.async_block_till_done()
        assert (await set_owned(clock, hass_admin_user, entry))["success"]
        assert await flag_runs(hass)
        write_blueprint(CAMERA)
        await hass.services.async_call("automation", "reload", blocking=True)
        await hass.async_block_till_done()
        assert not await flag_runs(hass)
        await settle(hass)
        assert not await flag_runs(hass)
    finally:
        blueprint.unlink(missing_ok=True)
        STORED.pop("automation", None)
