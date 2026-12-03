"""As a class: every operation the judge (`app_builder/admin/judge`) flags comes back
with needs that, once granted, let that same operation run; never a flagged operation with
empty needs. The corpus is generated: each sensitive thing of the test home (its lock, garage
door, alarm panel and a camera) under every target shape a call takes (entity ids, an area, a
device, a label, a floor, a group of them), as a call, as a step of an owned automation (its
target written out and as a template), and the scripts an app owns and does not own, each from
a manifest that lists nothing and from one that lists the call."""

from __future__ import annotations

from typing import Any

import pytest
from homeassistant.auth.models import User
from homeassistant.core import HomeAssistant
from homeassistant.helpers import area_registry as ar
from homeassistant.helpers import device_registry as dr
from homeassistant.helpers import entity_registry as er
from homeassistant.helpers import floor_registry as fr
from homeassistant.helpers import label_registry as lr
from homeassistant.setup import async_setup_component
from pytest_homeassistant_custom_component.common import MockConfigEntry
from pytest_homeassistant_custom_component.typing import WebSocketGenerator

from custom_components.app_builder.manager import AppManager

from .conftest import ask
from .helpers import marked

# Each sensitive thing, with a call that acts on it.
SENSITIVE: dict[str, str] = {
    "lock.front_door": "lock.unlock",
    "cover.garage_door": "cover.open_cover",
    "alarm_control_panel.home_alarm": "alarm_control_panel.alarm_disarm",
    "camera.porch": "camera.turn_off",
}


async def a_home_of_places(hass: HomeAssistant) -> dict[str, dict[str, str]]:
    """Each sensitive thing on a device of its own, in an area of its own on one floor, with
    a label of its own; a camera entity in the registry beside the home's. Returns, per
    entity, the id of each."""
    assert await async_setup_component(hass, "camera", {})
    entities = er.async_get(hass)
    entities.async_get_or_create(
        "camera", "house", "camera-porch", suggested_object_id="porch"
    )
    hass.states.async_set("camera.porch", "idle")
    source = MockConfigEntry(domain="house")
    source.add_to_hass(hass)
    floor = fr.async_get(hass).async_create("Ground")
    places: dict[str, dict[str, str]] = {}
    for entity_id in SENSITIVE:
        name = entity_id.partition(".")[2]
        device = dr.async_get(hass).async_get_or_create(
            config_entry_id=source.entry_id, identifiers={("house", name)}, name=name
        )
        area = ar.async_get(hass).async_create(f"Room {name}", floor_id=floor.floor_id)
        label = lr.async_get(hass).async_create(f"Label {name}")
        # The area is the device's, as Home Assistant has it for an entity named from it.
        dr.async_get(hass).async_update_device(device.id, area_id=area.id)
        entities.async_update_entity(
            entity_id, device_id=device.id, labels={label.label_id}
        )
        places[entity_id] = {
            "device_id": device.id,
            "area_id": area.id,
            "label_id": label.label_id,
            "floor_id": floor.floor_id,
        }
    await hass.async_block_till_done()
    return places


def scope(user: User, calls: list[str], **more: Any) -> dict[str, Any]:
    return {
        "app_id": "door",
        "acting_user_id": user.id,
        "manifest": {
            "access": {
                "reads": [],
                "calls": calls,
                "sensitive": [],
                "owns": more.pop("owns", []),
            }
        },
        "grants": [],
        "access": "admins",
        "users": [],
        "owned": more.pop("owned", []),
    }


def granting(app: dict[str, Any], needs: dict[str, list[str]]) -> dict[str, Any]:
    access = app["manifest"]["access"]
    out = {**app, "manifest": {"access": dict(access)}, "grants": list(app["grants"])}
    for row in ("reads", "calls", "sensitive"):
        out["manifest"]["access"][row] = sorted({*access.get(row, []), *needs[row]})
    out["grants"] += [
        {"item": i, "by": "admin", "at": "now"} for i in needs["sensitive"]
    ]
    return out


def calls_on(
    places: dict[str, dict[str, str]],
) -> list[tuple[str, str, dict[str, Any]]]:
    """(name, service, target) for every sensitive thing under every target shape, and for
    two of them at once."""
    out: list[tuple[str, str, dict[str, Any]]] = []
    for entity_id, service in SENSITIVE.items():
        out.append((f"{entity_id} as a list", service, {"entity_id": [entity_id]}))
        out.append((f"{entity_id} as text", service, {"entity_id": entity_id}))
        for key, value in places[entity_id].items():
            out.append((f"{entity_id} by {key}", service, {key: [value]}))
    lock, garage = places["lock.front_door"], places["cover.garage_door"]
    out.append(
        (
            "a lock and a garage door at once",
            "homeassistant.turn_on",
            {"entity_id": ["lock.front_door", "cover.garage_door"]},
        )
    )
    # Through an area the generic service acts only on domains that have it: a lock has no
    # toggle, so this reaches the garage door alone.
    out.append(
        (
            "a lock's and a garage door's areas",
            "homeassistant.toggle",
            {"area_id": [lock["area_id"], garage["area_id"]]},
        )
    )
    return out


def automation(service: str, target: dict[str, Any]) -> dict[str, Any]:
    return {
        "kind": "owned",
        "domain": "automation",
        "entity_id": "automation.ab_door_night",
        "config": {
            "id": "ab_door_night",
            "alias": "Night",
            "triggers": [{"trigger": "time", "at": "03:00:00"}],
            "actions": [{"action": service, "target": target}],
        },
    }


async def corpus(
    hass: HomeAssistant, user: User
) -> list[tuple[str, dict[str, Any], dict[str, Any]]]:
    """(name, app, effect) for every case."""
    places = await a_home_of_places(hass)
    cases: list[tuple[str, dict[str, Any], dict[str, Any]]] = []
    for name, service, target in calls_on(places):
        for listed in ([], [service]):
            app = scope(user, listed)
            how = "listed" if listed else "unlisted"
            call = {"kind": "call", "service": service, "target": target}
            cases.append((f"call on {name}, {how}", app, call))
            cases.append(
                (f"automation on {name}, {how}", app, automation(service, target))
            )
    for entity_id, service in SENSITIVE.items():
        domain = entity_id.partition(".")[0]
        # A templated target goes through `app_builder.call`, checked when it renders; the
        # templates a configuration reads are judged as its reads.
        proxied = automation("app_builder.call", {})
        proxied["config"]["actions"] = [
            {
                "action": "app_builder.call",
                "data": {
                    "app_id": "door",
                    "step_id": "night",
                    "service": service,
                    "target": {"entity_id": f"{{{{ '{entity_id}' }}}}"},
                },
            }
        ]
        cases.append((f"{entity_id} by a templated target", scope(user, []), proxied))
        for how, text in (
            ("its state", f"{{{{ is_state('{entity_id}', 'on') }}}}"),
            ("its domain", f"{{{{ states.{domain} | count > 0 }}}}"),
        ):
            reading = automation(service, {"entity_id": [entity_id]})
            reading["config"]["conditions"] = [
                {"condition": "template", "value_template": text}
            ]
            cases.append(
                (f"automation on {entity_id} reading {how}", scope(user, []), reading)
            )
    # Scripts: one a person made runs actions the manifest does not name; the app's own
    # needs only its call.
    run = marked(
        hass,
        {
            "entity_id": "script.ab_kitchen_run",
            "kind": "script",
            "unique_id": "ab_kitchen_run",
            "item_id": "ab_kitchen_run",
        },
    )
    for entity_id in ("script.panic", "script.ab_kitchen_run"):
        target = {"entity_id": [entity_id]}
        for listed in ([], ["script.turn_on"]):
            app = scope(user, listed, owns=[run["entity_id"]], owned=[run])
            how = "listed" if listed else "unlisted"
            call = {"kind": "call", "service": "script.turn_on", "target": target}
            cases.append((f"call on {entity_id}, {how}", app, call))
            cases.append(
                (
                    f"automation on {entity_id}, {how}",
                    app,
                    automation("script.turn_on", target),
                )
            )
    return cases


async def judge(client: Any, app: dict[str, Any], effect: dict[str, Any]) -> Any:
    reply = await ask(client, "app_builder/admin/judge", **app, effect=effect)
    assert reply["success"], reply
    return reply["result"]


@pytest.mark.parametrize("start", [0, 1])
async def test_every_flagged_operation_is_let_through_by_exactly_its_needs(
    hass: HomeAssistant,
    house: AppManager,
    hass_admin_user: User,
    hass_ws_client: WebSocketGenerator,
    start: int,
) -> None:
    # The camera component registers its views, so it is set up before the client starts.
    cases = await corpus(hass, hass_admin_user)
    client = await hass_ws_client(hass)
    # Each half in a test of its own, so a run stays within the suite's time per test.
    cases = cases[start::2]
    assert len(cases) > 40, len(cases)
    failures = []
    for name, app, effect in cases:
        first = await judge(client, app, effect)
        if first["allowed"]:
            # Only the app's own script, its call listed, runs from the start.
            if "ab_kitchen_run, listed" not in name:
                failures.append(f"{name}: allowed without a grant")
            continue
        needs = first["needs"]
        if not any(needs.values()):
            failures.append(f"{name}: flagged with no needs: {first['problems']}")
            continue
        again = await judge(client, granting(app, needs), effect)
        if not again["allowed"]:
            failures.append(
                f"{name}: still refused with {needs} granted: {again['problems']}"
            )
    assert failures == [], "\n".join(failures)
