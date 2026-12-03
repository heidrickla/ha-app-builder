"""The judge the add-on's HA broker asks (`app_builder/admin/judge`): an operation that would be
refused comes back with what a grant would cover, and the same operation with that grant is
allowed. Reads, calls and owned automations are judged by the integration's own rules."""

from __future__ import annotations

import json
import os
from pathlib import Path
from typing import Any

from homeassistant.auth.models import User
from homeassistant.core import HomeAssistant
from homeassistant.helpers import entity_registry as er
from pytest_homeassistant_custom_component.typing import WebSocketGenerator

from custom_components.app_builder.manager import AppManager

from .conftest import ask, code_of
from .helpers import marked

# What the add-on's stand-in judge is checked against: the judge's answers on `owned`.
JUDGE_OWNS = Path(__file__).parent / "fixtures" / "judge_owns.json"

UNLOCK_AT_NIGHT = {
    "id": "ab_door_night",
    "alias": "Night unlock",
    "triggers": [{"trigger": "time", "at": "03:00:00"}],
    "actions": [{"action": "lock.unlock", "target": {"entity_id": "lock.front_door"}}],
}
LIGHT_AT_NIGHT = {
    "id": "ab_door_light",
    "alias": "Night light",
    "triggers": [{"trigger": "time", "at": "03:00:00"}],
    "actions": [{"action": "light.turn_on", "target": {"entity_id": "light.kitchen"}}],
}


def scope(user: User, **access: Any) -> dict[str, Any]:
    """The app the operation runs for: its manifest's access rows, grants and audience."""
    grants = access.pop("grants", [])
    return {
        "app_id": "door",
        "acting_user_id": user.id,
        "manifest": {"access": {"reads": [], "calls": [], "sensitive": [], **access}},
        "grants": [{"item": i, "by": user.id, "at": "now"} for i in grants],
        "access": "admins",
        "users": [],
    }


def granting(app: dict[str, Any], needs: dict[str, list[str]]) -> dict[str, Any]:
    """`app` with `needs` listed and the sensitive ones granted, as the builder grants them."""
    access = app["manifest"]["access"]
    out = {**app, "manifest": {"access": dict(access)}, "grants": list(app["grants"])}
    for row in ("reads", "calls", "sensitive"):
        out["manifest"]["access"][row] = sorted({*access.get(row, []), *needs[row]})
    out["grants"] += [
        {"item": i, "by": app["acting_user_id"], "at": "now"}
        for i in needs["sensitive"]
    ]
    return out


def owned_effect(entity_id: str, config: dict[str, Any]) -> dict[str, Any]:
    return {
        "kind": "owned",
        "domain": entity_id.partition(".")[0],
        "entity_id": entity_id,
        "config": config,
    }


async def judge(client: Any, app: dict[str, Any], effect: dict[str, Any]) -> Any:
    reply = await ask(client, "app_builder/admin/judge", **app, effect=effect)
    assert reply["success"], reply
    return reply["result"]


async def test_an_owned_automation_that_unlocks_a_lock_needs_its_grant_and_runs_with_it(
    hass: HomeAssistant,
    house: AppManager,
    hass_admin_user: User,
    hass_ws_client: WebSocketGenerator,
) -> None:
    client = await hass_ws_client(hass)
    app = scope(hass_admin_user)
    effect = owned_effect("automation.ab_door_night", UNLOCK_AT_NIGHT)
    first = await judge(client, app, effect)
    assert first["allowed"] is False
    assert first["problems"], first
    # What the grant covers: the call, and the lock, listed and granted.
    assert "lock.unlock" in first["needs"]["calls"]
    assert "lock.front_door" in first["needs"]["sensitive"]
    again = await judge(client, granting(app, first["needs"]), effect)
    assert again == {
        "allowed": True,
        "needs": {"reads": [], "calls": [], "sensitive": []},
        "problems": [],
    }


async def test_an_owned_automation_within_its_manifest_is_allowed_and_one_outside_names_only_what_it_lacks(
    hass: HomeAssistant,
    house: AppManager,
    hass_admin_user: User,
    hass_ws_client: WebSocketGenerator,
) -> None:
    client = await hass_ws_client(hass)
    effect = owned_effect("automation.ab_door_light", LIGHT_AT_NIGHT)
    listed = scope(hass_admin_user, reads=["light.kitchen"], calls=["light.turn_on"])
    assert (await judge(client, listed, effect))["allowed"] is True
    unlisted = await judge(client, scope(hass_admin_user), effect)
    assert unlisted["allowed"] is False
    # A light is not sensitive: nothing to grant, only its call and its read to list.
    assert unlisted["needs"]["sensitive"] == []
    assert unlisted["needs"]["calls"] == ["light.turn_on"]


async def test_reading_a_lock_needs_no_grant_and_reading_a_camera_does(
    hass: HomeAssistant,
    house: AppManager,
    hass_admin_user: User,
    hass_ws_client: WebSocketGenerator,
) -> None:
    client = await hass_ws_client(hass)
    lock = {"kind": "read", "entity_id": "lock.front_door"}
    listed = scope(hass_admin_user, reads=["lock.front_door"])
    assert (await judge(client, listed, lock))["allowed"] is True
    hass.states.async_set("camera.porch", "idle")
    camera = {"kind": "read", "entity_id": "camera.porch"}
    first = await judge(client, scope(hass_admin_user, reads=["camera.porch"]), camera)
    assert first["allowed"] is False
    assert first["needs"]["sensitive"] == ["camera.porch"]
    granted = scope(
        hass_admin_user,
        reads=["camera.porch"],
        sensitive=["camera.porch"],
        grants=["camera.porch"],
    )
    assert (await judge(client, granted, camera))["allowed"] is True


async def test_a_call_is_judged_by_the_apps_call_check(
    hass: HomeAssistant,
    house: AppManager,
    hass_admin_user: User,
    hass_ws_client: WebSocketGenerator,
) -> None:
    client = await hass_ws_client(hass)
    call = {
        "kind": "call",
        "service": "lock.unlock",
        "target": {"entity_id": ["lock.front_door"]},
    }
    first = await judge(client, scope(hass_admin_user), call)
    assert first["allowed"] is False
    assert first["needs"]["calls"] == ["lock.unlock"]
    assert "lock.front_door" in first["needs"]["sensitive"]
    assert (
        await judge(client, granting(scope(hass_admin_user), first["needs"]), call)
    )["allowed"] is True


async def test_a_grant_for_fewer_users_than_the_audience_asks_for_all_of_them(
    hass: HomeAssistant,
    house: AppManager,
    hass_admin_user: User,
    hass_read_only_user: User,
    hass_ws_client: WebSocketGenerator,
) -> None:
    """A grant that covers only some of the app's audience is granted again for
    all of it, and the answer names the audience the grant must cover."""
    client = await hass_ws_client(hass)
    call = {
        "kind": "call",
        "service": "lock.unlock",
        "target": {"entity_id": ["lock.front_door"]},
    }
    audience = sorted([hass_admin_user.id, hass_read_only_user.id])
    app = scope(hass_admin_user)
    app = {**app, "access": "users", "users": audience}
    needs = (await judge(client, app, call))["needs"]
    granted = granting(app, needs)

    def scoped(users: list[str]) -> dict[str, Any]:
        grants = [{**g, "users": users} for g in granted["grants"]]
        return {**granted, "grants": grants}

    first = await judge(client, scoped([hass_admin_user.id]), call)
    assert first["allowed"] is False
    assert first["needs"]["sensitive"] == ["lock.front_door"], first
    assert first["needs"]["users"] == audience, first
    assert (await judge(client, scoped(first["needs"]["users"]), call))[
        "allowed"
    ] is True


async def test_an_owned_helper_acts_on_nothing_and_is_allowed(
    hass: HomeAssistant,
    house: AppManager,
    hass_admin_user: User,
    hass_ws_client: WebSocketGenerator,
) -> None:
    client = await hass_ws_client(hass)
    effect = owned_effect("timer.ab_door_wait", {"name": "Wait", "duration": "0:05:00"})
    assert (await judge(client, scope(hass_admin_user), effect))["allowed"] is True


async def test_an_automation_no_grant_could_let_run_comes_back_with_its_problems_only(
    hass: HomeAssistant,
    house: AppManager,
    hass_admin_user: User,
    hass_ws_client: WebSocketGenerator,
) -> None:
    client = await hass_ws_client(hass)
    broken = {"id": "ab_door_broken", "triggers": "not a trigger", "actions": []}
    answer = await judge(
        client,
        scope(hass_admin_user),
        owned_effect("automation.ab_door_broken", broken),
    )
    assert answer["allowed"] is False
    assert answer["needs"] == {"reads": [], "calls": [], "sensitive": []}
    assert any("does not validate" in p for p in answer["problems"]), answer


async def test_the_judge_is_refused_on_a_connection_that_is_not_an_admins(
    hass: HomeAssistant,
    house: AppManager,
    hass_admin_user: User,
    hass_read_only_access_token: str,
    hass_ws_client: WebSocketGenerator,
) -> None:
    # The acting user is an admin, so only the connection's own user can refuse it.
    reader = await hass_ws_client(hass, hass_read_only_access_token)
    reply = await ask(
        reader,
        "app_builder/admin/judge",
        **scope(hass_admin_user),
        effect={"kind": "read", "entity_id": "lock.front_door"},
    )
    assert code_of(reply) == "unauthorized"
    admin = await hass_ws_client(hass)
    allowed = await ask(
        admin,
        "app_builder/admin/judge",
        **scope(hass_admin_user, reads=["lock.front_door"]),
        effect={"kind": "read", "entity_id": "lock.front_door"},
    )
    assert allowed["success"], allowed


async def test_the_judge_takes_only_an_active_admin_as_the_acting_user(
    hass: HomeAssistant,
    house: AppManager,
    hass_admin_user: User,
    hass_read_only_user: User,
    hass_ws_client: WebSocketGenerator,
) -> None:
    client = await hass_ws_client(hass)
    app = scope(hass_admin_user)
    app["acting_user_id"] = hass_read_only_user.id
    reply = await ask(
        client,
        "app_builder/admin/judge",
        **app,
        effect={"kind": "read", "entity_id": "lock.front_door"},
    )
    assert code_of(reply) == "unauthorized"


async def test_renaming_an_entity_the_app_does_not_own_needs_a_grant_on_both_names(
    hass: HomeAssistant,
    house: AppManager,
    hass_admin_user: User,
    hass_ws_client: WebSocketGenerator,
) -> None:
    client = await hass_ws_client(hass)
    # The app holds a grant on the shed's lock; moving the front door's lock to its name
    # would move the grant.
    app = scope(hass_admin_user, sensitive=["lock.shed"], grants=["lock.shed"])
    swap = {
        "kind": "foreign",
        "domain": "lock",
        "entity_id": "lock.front_door",
        "new_entity_id": "lock.shed",
    }
    first = await judge(client, app, swap)
    assert first["allowed"] is False
    assert first["needs"]["sensitive"] == ["lock.front_door"], first
    assert (await judge(client, granting(app, first["needs"]), swap))["allowed"] is True
    # A light is not sensitive, and still not the app's to rename without a grant.
    light = {
        "kind": "foreign",
        "domain": "light",
        "entity_id": "light.kitchen",
        "new_entity_id": "light.kitchen_old",
    }
    answer = await judge(client, scope(hass_admin_user), light)
    assert answer["needs"]["sensitive"] == ["light.kitchen", "light.kitchen_old"]


async def test_overwriting_or_removing_an_automation_the_app_does_not_own_needs_its_grant_and_judges_what_it_does(
    hass: HomeAssistant,
    house: AppManager,
    hass_admin_user: User,
    hass_ws_client: WebSocketGenerator,
) -> None:
    client = await hass_ws_client(hass)
    locks_at_night = {
        "id": "locks_at_night",
        "alias": "Locks at night",
        "triggers": [{"trigger": "time", "at": "23:00:00"}],
        "actions": [
            {"action": "lock.lock", "target": {"entity_id": "lock.front_door"}}
        ],
    }
    removal = {
        "kind": "foreign",
        "domain": "automation",
        "entity_id": "automation.locks_at_night",
        "current": locks_at_night,
    }
    app = scope(hass_admin_user)
    first = await judge(client, app, removal)
    assert first["allowed"] is False
    # The automation itself, and the lock it acts on now.
    assert "automation.locks_at_night" in first["needs"]["sensitive"], first
    assert "lock.front_door" in first["needs"]["sensitive"], first
    assert "lock.lock" in first["needs"]["calls"], first
    granted = await judge(client, granting(app, first["needs"]), removal)
    assert granted["allowed"] is True, granted
    # Granted the automation only, an overwrite that turns a light on still answers for the
    # lock the automation acts on now.
    overwrite = {**removal, "config": LIGHT_AT_NIGHT}
    only_it = scope(
        hass_admin_user,
        reads=["light.kitchen"],
        calls=["light.turn_on"],
        sensitive=["automation.locks_at_night"],
        grants=["automation.locks_at_night"],
    )
    second = await judge(client, only_it, overwrite)
    assert "lock.front_door" in second["needs"]["sensitive"], second
    assert "automation.locks_at_night" not in second["needs"]["sensitive"], second


async def test_an_effect_naming_more_items_than_are_looked_over_one_by_one_gets_them_all_as_needs(
    hass: HomeAssistant,
    house: AppManager,
    hass_admin_user: User,
    hass_ws_client: WebSocketGenerator,
) -> None:
    client = await hass_ws_client(hass)
    locks = [f"lock.gate_{n:02}" for n in range(70)]
    for lock in locks:
        hass.states.async_set(lock, "locked")
    call = {"kind": "call", "service": "lock.unlock", "target": {"entity_id": locks}}
    app = scope(hass_admin_user)
    first = await judge(client, app, call)
    assert first["allowed"] is False
    assert first["needs"]["calls"] == ["lock.unlock"], first
    assert set(locks) <= set(first["needs"]["sensitive"]), first
    # Every need is an item the call names, never the tail of one (`ock.gate_00`).
    for row in ("reads", "calls", "sensitive"):
        assert set(first["needs"][row]) <= {*locks, "lock.unlock"}, row
    assert (await judge(client, granting(app, first["needs"]), call))["allowed"] is True


CHIME_THEN_ARM = {
    "id": "ab_door_night",
    "alias": "Chime then arm",
    "triggers": [{"trigger": "time", "at": "03:00:00"}],
    "actions": [
        {"action": "script.turn_on", "target": {"entity_id": "script.ab_door_chime"}},
        {
            "action": "input_boolean.turn_on",
            "target": {"entity_id": "input_boolean.ab_door_armed"},
        },
    ],
}
OWNS = [
    "automation.ab_door_night",
    "script.ab_door_chime",
    "input_boolean.ab_door_armed",
]
CALLS = ["input_boolean.turn_on", "script.turn_on"]


def own(hass: HomeAssistant) -> list[dict[str, Any]]:
    """The app's automation, script and helper in the registry, each bound as Home Assistant
    binds an item to its entity, and the records that name them."""
    registry = er.async_get(hass)
    records = []
    for entity_id in OWNS:
        domain, _, object_id = entity_id.partition(".")
        registry.async_get_or_create(
            domain, domain, object_id, suggested_object_id=object_id
        )
        hass.states.async_set(entity_id, "off")
        records.append(
            marked(
                hass,
                {
                    "entity_id": entity_id,
                    "kind": domain,
                    "unique_id": object_id,
                    "item_id": object_id,
                },
            )
        )
    return records


async def test_an_owned_automation_may_start_its_own_script_and_helper_only_when_the_broker_says_they_are_its(
    hass: HomeAssistant,
    house: AppManager,
    hass_admin_user: User,
    hass_ws_client: WebSocketGenerator,
) -> None:
    client = await hass_ws_client(hass)
    records = own(hass)
    app = scope(hass_admin_user, owns=OWNS, calls=CALLS)
    effect = owned_effect("automation.ab_door_night", CHIME_THEN_ARM)
    mismatched = [
        {**r, "unique_id": "locks_at_night"} if r["kind"] == "script" else r
        for r in records
    ]
    remade = [
        {**r, "instance": "0" * 32} if r["kind"] == "script" else r for r in records
    ]
    cases = {
        "owned and bound": (app, records),
        "nothing owned": (app, []),
        "a unique id that is not the entity's": (app, mismatched),
        "a mark that is not the entry's": (app, remade),
        "owned and not in the manifest's owns": (
            scope(hass_admin_user, owns=OWNS[:1], calls=CALLS),
            records,
        ),
    }
    answers = {}
    for name, (scoped, owned) in cases.items():
        answers[name] = await judge(client, {**scoped, "owned": owned}, effect)
    # The control: with what the broker says is the app's, its own items need nothing.
    assert answers["owned and bound"]["allowed"] is True, answers["owned and bound"]
    for name in list(cases)[1:]:
        assert answers[name]["allowed"] is False, (name, answers[name])
        assert "script.ab_door_chime" in answers[name]["needs"]["sensitive"], (
            name,
            answers[name],
        )
    # The add-on's stand-in judge is checked against these answers.
    registry = [
        {
            "entity_id": r["entity_id"],
            "platform": r["kind"],
            "unique_id": r["unique_id"],
            "options": {"app_builder": {"instance": r["instance"]}},
        }
        for r in records
    ]
    fixture = [
        {
            "name": name,
            "registry": registry,
            "message": {
                **scoped,
                "acting_user_id": "admin",
                "owned": owned,
                "effect": effect,
            },
            "allowed": answers[name]["allowed"],
            "script_needs_a_grant": "script.ab_door_chime"
            in answers[name]["needs"]["sensitive"],
        }
        for name, (scoped, owned) in cases.items()
    ]
    for case in fixture:
        case["message"]["grants"] = []
    text = json.dumps(fixture, indent=2, sort_keys=True) + "\n"
    # Each run's marks are random; the fixture holds stand-ins in their place.
    for n, r in enumerate(records):
        text = text.replace(r["instance"], f"{n + 1:032x}")
    if os.environ.get("UPDATE_FIXTURES"):
        JUDGE_OWNS.write_text(text)
    assert JUDGE_OWNS.read_text() == text, (
        "judge_owns.json is stale: run with UPDATE_FIXTURES=1"
    )
