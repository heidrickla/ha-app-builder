"""Run-entry authorization, freshness, the grant's users and `app_builder.call` (section 5).

Every owned automation and script runs only with a current decision: the gate holds a
run whose configuration is not yet judged, was judged refused, or rests on something that
changed since (the debounced recompute decides it again). The tests drive Home Assistant's
own run paths, an event trigger and a script start, and judge by effect on the test home's
mock lock, garage door and flag; the decision itself is never read as the oracle.
"""

from __future__ import annotations

from datetime import timedelta
from typing import Any
from unittest.mock import patch

import pytest
from homeassistant.auth.models import User
from homeassistant.core import HomeAssistant
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers import area_registry as ar
from homeassistant.helpers import entity_registry as er
from homeassistant.helpers import issue_registry as ir
from homeassistant.setup import async_setup_component
from homeassistant.util import dt as dt_util
from pytest_homeassistant_custom_component.common import async_fire_time_changed
from pytest_homeassistant_custom_component.typing import (
    ClientSessionGenerator,
    WebSocketGenerator,
)

from custom_components.app_builder.const import DOMAIN
from custom_components.app_builder.gate import RUN
from custom_components.app_builder.manager import AppManager

from .conftest import ask, code_of
from .helpers import STORED, _load, record
from .test_admin import publish

FLAG = "input_boolean.flag"
LOCK = "lock.front_door"
GARAGE = "cover.garage_door"
CAMERA = "camera.porch"
GO = {"trigger": "event", "event_type": "go"}
TURN_ON_FLAG = {"action": "input_boolean.turn_on", "target": {"entity_id": FLAG}}


def owned(unique_id: str) -> dict[str, str]:
    return {
        "entity_id": f"automation.{unique_id}",
        "kind": "automation",
        "unique_id": unique_id,
        "item_id": unique_id,
    }


def stored(
    unique_id: str, *, conditions: list[Any] | None = None, actions: list[Any]
) -> dict[str, Any]:
    """An automation as the builder writes it to automations.yaml, triggered by `go`."""
    return {
        "id": unique_id,
        "alias": unique_id,
        "triggers": [GO],
        "conditions": conditions or [],
        "actions": actions,
    }


async def write(hass: HomeAssistant, *entries: dict[str, Any]) -> None:
    """The builder's write: the file holds the entries; Home Assistant loads them now."""
    await _load(hass, "automation", list(entries))
    await hass.async_block_till_done()


def state(hass: HomeAssistant, entity_id: str) -> str:
    found = hass.states.get(entity_id)
    assert found is not None, entity_id
    return found.state


async def go(hass: HomeAssistant) -> None:
    hass.bus.async_fire("go")
    await hass.async_block_till_done()


async def settle(hass: HomeAssistant) -> None:
    """Past the recompute's debounce, and its task done."""
    async_fire_time_changed(hass, dt_util.utcnow() + timedelta(seconds=5))
    await hass.async_block_till_done(wait_background_tasks=True)


@pytest.fixture
async def clock(
    hass: HomeAssistant,
    house: AppManager,
    hass_admin_user: User,
    hass_ws_client: WebSocketGenerator,
) -> Any:
    """The app `clock`, published, with a websocket of the admin who manages it."""
    client = await hass_ws_client(hass)
    first = await publish(client, hass_admin_user)
    assert first["success"], first
    await write(hass)
    return client


def seed(house: AppManager, **kwargs: Any) -> None:
    house.apps["clock"] = {**house.apps["clock"], **record("clock", **kwargs)}


async def set_owned(
    client: Any, user: User, *entries: dict[str, str]
) -> dict[str, Any]:
    return await ask(
        client,
        "app_builder/admin/set_owned",
        app_id="clock",
        owned=list(entries),
        acting_user_id=user.id,
    )


# ---- run entry: a refused configuration never runs, even once


async def test_a_refused_automation_does_not_run_between_its_load_and_its_judgement(
    hass: HomeAssistant, house: AppManager, clock: Any, hass_admin_user: User
) -> None:
    """A reload never runs a configuration before it is judged."""
    entry = owned("ab_clock_unlock")
    seed(house, reads=["*"], calls=["lock.unlock"], owns=[entry["entity_id"]])
    # Only written: Home Assistant has not loaded it yet.
    STORED["automation"] = [
        stored(
            "ab_clock_unlock",
            actions=[{"action": "lock.unlock", "target": {"entity_id": LOCK}}],
        )
    ]
    original = AppManager._load_owned

    async def load_then_fire(self: AppManager, *args: Any, **kwargs: Any) -> None:
        await original(self, *args, **kwargs)
        await go(hass)  # the trigger fires inside the window, before any judgement

    with patch.object(AppManager, "_load_owned", load_then_fire):
        reply = await set_owned(clock, hass_admin_user, entry)
    assert code_of(reply) == "owned_conflict", reply
    assert state(hass, LOCK) == "locked"
    await go(hass)
    await settle(hass)
    await go(hass)
    assert state(hass, LOCK) == "locked"


async def test_an_allowed_automation_does_not_run_between_a_registry_change_and_the_recompute(
    hass: HomeAssistant, house: AppManager, clock: Any, hass_admin_user: User
) -> None:
    """Moving the garage door into the area a step opens makes the step need a grant."""
    blind = "cover.bedroom_blind"
    areas = ar.async_get(hass)
    registry = er.async_get(hass)
    hall = areas.async_create("Hall")
    registry.async_update_entity(blind, area_id=hall.id)
    entry = owned("ab_clock_hall")
    seed(house, reads=["*"], calls=["cover.open_cover"], owns=[entry["entity_id"]])
    step = {"action": "cover.open_cover", "target": {"area_id": hall.id}}
    await write(hass, stored("ab_clock_hall", actions=[step]))
    reply = await set_owned(clock, hass_admin_user, entry)
    assert reply["success"], reply
    await go(hass)
    assert state(hass, blind) == "open"
    registry.async_update_entity(GARAGE, area_id=hall.id)
    await go(hass)  # before the debounced recompute
    assert state(hass, GARAGE) == "closed"
    await settle(hass)
    await go(hass)
    assert state(hass, GARAGE) == "closed"
    registry.async_update_entity(GARAGE, area_id=None)
    await settle(hass)
    await hass.services.async_call(
        "cover", "close_cover", {"entity_id": blind}, blocking=True
    )
    await go(hass)
    assert state(hass, blind) == "open"
    assert state(hass, GARAGE) == "closed"


async def test_an_edit_in_home_assistants_editor_is_held_until_it_is_judged(
    hass: HomeAssistant, house: AppManager, clock: Any, hass_admin_user: User
) -> None:
    """The reload of an edited configuration runs it only once the new version is judged."""
    entry = owned("ab_clock_edit")
    seed(
        house,
        reads=["*"],
        calls=["input_boolean.turn_on", "lock.unlock"],
        owns=[entry["entity_id"]],
    )
    await write(hass, stored("ab_clock_edit", actions=[TURN_ON_FLAG]))
    assert (await set_owned(clock, hass_admin_user, entry))["success"]
    await go(hass)
    assert state(hass, FLAG) == "on"
    unlock = {"action": "lock.unlock", "target": {"entity_id": LOCK}}
    STORED["automation"] = [stored("ab_clock_edit", actions=[unlock])]
    await hass.services.async_call(
        "automation", "reload", {"id": "ab_clock_edit"}, blocking=True
    )
    await go(hass)  # the edited version, before the recompute
    assert state(hass, LOCK) == "locked"
    await settle(hass)
    await go(hass)
    assert state(hass, LOCK) == "locked"


async def test_a_script_held_by_the_gate_refuses_to_start(
    hass: HomeAssistant, house: AppManager, clock: Any
) -> None:
    """A script the app calls is held at its start, with no current decision."""
    with pytest.raises(HomeAssistantError, match="is held"):
        await hass.services.async_call("script", "ab_kitchen_run_unlock", blocking=True)
    assert state(hass, LOCK) == "locked"


# ---- freshness: a camera moving into a group the configuration reads


async def test_a_camera_joining_a_read_group_holds_the_run_and_raises_the_repair(
    hass: HomeAssistant,
    house: AppManager,
    clock: Any,
    hass_admin_user: User,
    hass_client: ClientSessionGenerator,
) -> None:
    hass.states.async_set(CAMERA, "idle")
    await hass.services.async_call(
        "group",
        "set",
        {"object_id": "watched", "entities": ["light.porch"]},
        blocking=True,
    )
    entry = owned("ab_clock_watch")
    seed(house, reads=["*"], calls=["input_boolean.turn_on"], owns=[entry["entity_id"]])
    condition = {
        "condition": "state",
        "entity_id": "group.watched",
        "state": ["on", "off"],
    }
    await write(
        hass, stored("ab_clock_watch", conditions=[condition], actions=[TURN_ON_FLAG])
    )
    assert (await set_owned(clock, hass_admin_user, entry))["success"]
    issue_id = "owned_held_clock"
    issues = ir.async_get(hass)

    async def runs() -> bool:
        await hass.services.async_call(
            "input_boolean", "turn_off", {"entity_id": FLAG}, blocking=True
        )
        await go(hass)
        return state(hass, FLAG) == "on"

    assert await runs()
    await hass.services.async_call(
        "group",
        "set",
        {"object_id": "watched", "entities": ["light.porch", CAMERA]},
        blocking=True,
    )
    assert not await runs()  # held at once, before the recompute
    await settle(hass)
    assert not await runs()
    assert issues.async_get_issue(DOMAIN, issue_id) is not None
    # Its fix judges again; while the camera is still in the group it stays held.
    assert await async_setup_component(hass, "repairs", {})
    web = await hass_client()
    started = await web.post(
        "/api/repairs/issues/fix", json={"handler": DOMAIN, "issue_id": issue_id}
    )
    step = await started.json()
    assert step["step_id"] == "confirm", step
    done = await (
        await web.post(f"/api/repairs/issues/fix/{step['flow_id']}", json={})
    ).json()
    assert done == {**done, "type": "abort", "reason": "still_failing"}, done
    assert issues.async_get_issue(DOMAIN, issue_id) is not None
    # A manual off is the user's: the gate never turns the automation back on.
    await hass.services.async_call(
        "automation", "turn_off", {"entity_id": entry["entity_id"]}, blocking=True
    )
    await hass.services.async_call(
        "group",
        "set",
        {"object_id": "watched", "entities": ["light.porch"]},
        blocking=True,
    )
    await settle(hass)
    assert issues.async_get_issue(DOMAIN, issue_id) is None
    assert state(hass, entry["entity_id"]) == "off"
    assert not await runs()
    await hass.services.async_call(
        "automation", "turn_on", {"entity_id": entry["entity_id"]}, blocking=True
    )
    assert await runs()


# ---- the grant's users: an audience change judges again


async def test_a_grant_for_some_users_holds_the_run_once_the_audience_is_wider(
    hass: HomeAssistant,
    house: AppManager,
    clock: Any,
    hass_admin_user: User,
    member: tuple[User, str],
) -> None:
    """Opened to everyone, the app serves the member too, whom the grant does not name."""
    hass.states.async_set(CAMERA, "idle")
    entry = owned("ab_clock_camera")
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
        hass, stored("ab_clock_camera", conditions=[condition], actions=[TURN_ON_FLAG])
    )
    assert (await set_owned(clock, hass_admin_user, entry))["success"]

    async def runs() -> bool:
        await hass.services.async_call(
            "input_boolean", "turn_off", {"entity_id": FLAG}, blocking=True
        )
        await go(hass)
        return state(hass, FLAG) == "on"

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

    assert await runs()
    await set_access("everyone", [])
    assert not await runs()
    await settle(hass)
    assert not await runs()
    await set_access("users", [hass_admin_user.id])
    assert await runs()


# ---- app_builder.call: a rendered step, checked once its values are known


def proxy_step(step_id: str, service: str, target: str) -> dict[str, Any]:
    return {
        "action": "app_builder.call",
        "data": {
            "app_id": "clock",
            "step_id": step_id,
            "service": service,
            "target": {"entity_id": target},
        },
    }


async def test_a_rendered_step_runs_only_when_its_rendered_call_passes(
    hass: HomeAssistant, house: AppManager, clock: Any, hass_admin_user: User
) -> None:
    light, garage = owned("ab_clock_light"), owned("ab_clock_garage")
    seed(
        house,
        reads=["*"],
        calls=["light.turn_on", "cover.open_cover"],
        owns=[light["entity_id"], garage["entity_id"]],
    )
    await write(
        hass,
        stored(
            "ab_clock_light",
            actions=[proxy_step("s1", "light.turn_on", "{{ 'light.' ~ 'kitchen' }}")],
        ),
        stored(
            "ab_clock_garage",
            actions=[
                proxy_step("s1", "cover.open_cover", "{{ 'cover.' ~ 'garage_door' }}")
            ],
        ),
    )
    reply = await set_owned(clock, hass_admin_user, light, garage)
    assert reply["success"], reply
    await go(hass)
    assert state(hass, "light.kitchen") == "on"
    assert state(hass, GARAGE) == "closed"


async def test_inside_an_owned_run_the_call_service_holds_to_the_reviewed_step(
    hass: HomeAssistant, house: AppManager, clock: Any, hass_admin_user: User
) -> None:
    """A step of an allowed run that names another app, step or service is refused."""
    light = owned("ab_clock_light")
    seed(house, reads=["*"], calls=["light.turn_on"], owns=[light["entity_id"]])
    await write(
        hass,
        stored(
            "ab_clock_light",
            actions=[proxy_step("s1", "light.turn_on", "light.kitchen")],
        ),
    )
    assert (await set_owned(clock, hass_admin_user, light))["success"]
    hass.states.async_set("light.kitchen", "off")
    kitchen = {"service": "light.turn_on", "target": {"entity_id": "light.kitchen"}}
    token = RUN.set(("clock", "automation", "ab_clock_light"))
    try:
        for data in (
            {"app_id": "other", "step_id": "s1", **kitchen},
            {"app_id": "clock", "step_id": "s2", **kitchen},
            {
                "app_id": "clock",
                "step_id": "s1",
                "service": "lock.unlock",
                "target": {"entity_id": LOCK},
            },
        ):
            with pytest.raises(HomeAssistantError):
                await hass.services.async_call(
                    "app_builder", "call", data, blocking=True
                )
    finally:
        RUN.reset(token)
    assert state(hass, "light.kitchen") == "off"
    assert state(hass, LOCK) == "locked"


async def test_an_ownership_the_record_no_longer_lists_holds_the_run(
    hass: HomeAssistant, house: AppManager, clock: Any, hass_admin_user: User
) -> None:
    entry = owned("ab_clock_flag")
    seed(house, reads=["*"], calls=["input_boolean.turn_on"], owns=[entry["entity_id"]])
    await write(hass, stored("ab_clock_flag", actions=[TURN_ON_FLAG]))
    assert (await set_owned(clock, hass_admin_user, entry))["success"]
    house.apps["clock"] = {**house.apps["clock"], "owned": []}
    await go(hass)
    assert state(hass, FLAG) == "off"


async def test_an_automation_or_script_no_app_owns_runs_as_before(
    hass: HomeAssistant, house: AppManager, clock: Any
) -> None:
    """The gate governs owned configurations only; the home's own ones run untouched."""
    await write(
        hass,
        {
            "id": "plain_flag",
            "alias": "plain",
            "triggers": [GO],
            "actions": [TURN_ON_FLAG],
        },
    )
    await go(hass)
    assert state(hass, FLAG) == "on"
    await hass.services.async_call(
        "input_boolean", "turn_off", {"entity_id": FLAG}, blocking=True
    )
    await _load(hass, "script", {"plain_flag": {"sequence": [TURN_ON_FLAG]}})
    await hass.services.async_call("script", "plain_flag", blocking=True)
    assert state(hass, FLAG) == "on"


async def test_the_call_service_refuses_a_caller_that_is_not_a_reviewed_step(
    hass: HomeAssistant, house: AppManager, clock: Any
) -> None:
    for data in (
        {
            "app_id": "clock",
            "step_id": "s1",
            "service": "lock.unlock",
            "target": {"entity_id": LOCK},
        },
        {"app_id": "other", "step_id": "s1", "service": "lock.unlock"},
    ):
        with pytest.raises(HomeAssistantError):
            await hass.services.async_call("app_builder", "call", data, blocking=True)
    assert state(hass, LOCK) == "locked"
