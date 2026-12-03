"""The model of docs/architecture.md section 5, as a class: a grant is on an item, never on
the data of one call.

A call runs when its service is in the app's calls, every entity it reaches is read or
owned, and every sensitive item it touches is granted for the person using it, or for the
whole audience of an owned run. Its data goes to Home Assistant as sent. What stays refused
whatever is granted: a service off the manifest, a target that resolves to nothing,
`entity_id: all`, and what Home Assistant itself rejects.

The cases are generated: over every service a home that loads every component describes,
and over the test home's lock, garage door, alarm panel, camera, unowned scene and script,
agent and phone, each made as a direct call, as a helper's step and as an owned step.
"""

from __future__ import annotations

import copy
import functools
from collections.abc import Mapping
from typing import Any

import pytest
from homeassistant.core import HomeAssistant
from homeassistant.helpers import discovery
from homeassistant.helpers import entity_registry as er
from homeassistant.helpers import service as service_helper
from pytest_homeassistant_custom_component.common import (
    MockConfigEntry,
    MockPlatform,
    mock_platform,
)

from custom_components.app_builder import owned, rules
from custom_components.app_builder.enforce import check_call, read_needs, read_refusal
from custom_components.app_builder.errors import (
    INVALID_TARGET,
    NOT_GRANTED,
    OUTSIDE_MANIFEST,
    AppError,
)
from custom_components.app_builder.manager import AppManager

from .helpers import record
from .test_class_review8 import core_descriptions
from .test_class_tokens import HouseCamera
from .world import (  # noqa: F401
    ANY,
    MOBILE,
    World,
    call_data,
    everyone,
    run,
    services,
    world,
)

ME, YOU = "user-me", "user-you"


async def porch_camera(
    hass: HomeAssistant, config: Any, add: Any, info: Any = None
) -> None:
    """The porch camera, a camera entity of Home Assistant's own component."""
    add([HouseCamera()])


def without_target(data: dict[str, Any]) -> dict[str, Any]:
    return {k: v for k, v in data.items() if k not in rules.TARGET_KEYS}


# ---- every service the home describes


async def test_every_call_runs_with_whatever_data_it_sends_once_its_service_is_granted(
    hass: HomeAssistant,
    world: World,  # noqa: F811
) -> None:
    """A service that needs a grant of its own is refused without it, naming the service;
    with it, and for every other service at once, the call runs and its data goes to Home
    Assistant as the app sent it."""
    wrong: list[str] = []
    refused = ran = 0
    for service, desc in services(world):
        data = call_data(world, service, desc)
        checked, err = await run(hass, service, data)
        if rules.service_reasons(service, desc):
            refused += 1
            if (
                err is None
                or err.code != NOT_GRANTED
                or err.needs is None
                or err.needs.sensitive != {service}
            ):
                wrong.append(f"{service}: without its grant: {err}")
            checked, err = await run(hass, service, data, grants=everyone(service))
        if err is not None or checked is None:
            wrong.append(f"{service}: {err.code if err else ''} {err}")
            continue
        ran += 1
        if without_target(checked.data) != without_target(data):
            wrong.append(f"{service}: sent {without_target(checked.data)}")
    assert not wrong, "\n".join(wrong)
    # The test home describes 234 services, 68 of them needing a grant of their own.
    assert refused > 60 and ran > 220, (refused, ran)


# ---- the home's sensitive items, as a call, a helper's step and an owned step

# (name, service, data, the item a grant must cover)
CASES: list[tuple[str, str, dict[str, Any], str]] = [
    ("lock", "lock.unlock", {"entity_id": "lock.front_door", "code": ANY}, "lock.front_door"),
    ("garage", "cover.open_cover", {"entity_id": "cover.garage_door"}, "cover.garage_door"),
    ("garage-in-group", "cover.open_cover", {"entity_id": "cover.all_doors"}, "cover.garage_door"),
    ("alarm", "alarm_control_panel.alarm_disarm", {"entity_id": "alarm_control_panel.home_alarm", "code": ANY}, "alarm_control_panel.home_alarm"),
    ("lock-through-homeassistant", "homeassistant.turn_on", {"entity_id": "lock.front_door"}, "lock.front_door"),
    ("unowned-scene", "scene.turn_on", {"entity_id": "scene.welcome"}, "scene.welcome"),
    ("unowned-script", "script.turn_on", {"entity_id": "script.panic"}, "script.panic"),
    ("scene-apply", "scene.apply", {"entities": {"lock.front_door": "unlocked", "light.kitchen": ANY}}, "scene.apply"),
    ("agent", "conversation.process", {"text": "open the garage door"}, "conversation.process"),
    ("camera-on-a-player", "media_player.play_media", {"entity_id": "media_player.den", "media": {"media_content_id": "media-source://camera/camera.porch", "media_content_type": "image/jpeg"}}, "media_player.play_media"),
    ("phone", MOBILE, {"message": ANY, "data": {"image": "/api/camera_proxy/camera.porch", "actions": ANY}}, MOBILE),
]  # fmt: skip


def for_users(items: set[str], users: list[str]) -> list[dict[str, Any]]:
    return [{"item": i, "by": "admin", "at": "now", "users": users} for i in items]


@pytest.mark.parametrize(("name", "service", "data", "item"), CASES)
async def test_a_call_that_touches_a_sensitive_item_runs_only_where_the_grant_covers(
    hass: HomeAssistant,
    house: AppManager,
    name: str,
    service: str,
    data: dict[str, Any],
    item: str,
) -> None:
    hass.states.async_set("camera.porch", "idle")
    _, err = await run(hass, service, data, users={ME})
    assert err is not None and err.code == NOT_GRANTED, err
    assert err.needs is not None and item in err.needs.sensitive, err.needs
    needs = set(err.needs.sensitive)
    checked, err = await run(hass, service, data, grants=everyone(*needs), users={ME})
    assert err is None and checked is not None, err
    assert without_target(checked.data) == without_target(data)
    # A grant names whom it covers: the caller, or every user of an owned run.
    _, err = await run(hass, service, data, grants=for_users(needs, [YOU]), users={ME})
    assert err is not None and err.code == NOT_GRANTED, err
    _, err = await run(
        hass, service, data, grants=for_users(needs, [ME]), users={ME, YOU}
    )
    assert err is not None and err.code == NOT_GRANTED, err
    _, err = await run(hass, service, data, grants=for_users(needs, [ME]), users={ME})
    assert err is None, err


def step_of(service: str, data: dict[str, Any]) -> dict[str, Any]:
    """The step that makes the call: target keys in `target`, the rest in `data`."""
    step: dict[str, Any] = {"action": service}
    if target := {k: v for k, v in data.items() if k in rules.TARGET_KEYS}:
        step["target"] = target
    if rest := without_target(data):
        step["data"] = copy.deepcopy(rest)
    return step


@pytest.mark.parametrize(("name", "service", "data", "item"), CASES)
async def test_an_owned_step_that_touches_a_sensitive_item_runs_once_its_audience_is_granted(
    hass: HomeAssistant,
    house: AppManager,
    name: str,
    service: str,
    data: dict[str, Any],
    item: str,
) -> None:
    """An owned run acts for the app's whole audience, so the grant must cover all of it;
    the step's data, templates included, passes as written."""
    hass.states.async_set("camera.porch", "idle")
    analysis = await owned.analyze_config(
        hass,
        "script",
        "ab_kitchen_x",
        "script.ab_kitchen_x",
        {"sequence": [step_of(service, data)]},
    )
    assert analysis.problems == [], analysis.problems

    async def verdict(
        grants: list[dict[str, Any]], audience: set[str]
    ) -> owned.Verdict:
        app = record(reads=["*"], calls=[service])
        app["grants"] = grants
        app["manifest"]["access"]["sensitive"] = [g["item"] for g in grants]
        return await owned.verdict(hass, app, analysis, frozenset(audience))

    first = await verdict([], {ME})
    assert first.problems and first.needs is not None, first
    assert item in first.needs.sensitive, first.needs
    needs = set(first.needs.sensitive)
    assert (await verdict(everyone(*needs), {ME, YOU})).problems == []
    assert (await verdict(for_users(needs, [ME]), {ME, YOU})).problems
    assert (await verdict(for_users(needs, [ME, YOU]), {ME, YOU})).problems == []


@pytest.mark.parametrize(("name", "service", "data", "item"), CASES)
async def test_a_helper_whose_step_touches_a_sensitive_item_runs_once_its_needs_are_granted(
    hass: HomeAssistant,
    house: AppManager,
    name: str,
    service: str,
    data: dict[str, Any],
    item: str,
) -> None:
    """The helper's entity takes on what its step touches: a call of it is refused with what
    a grant would cover, and runs once that is granted."""
    hass.states.async_set("camera.porch", "idle")
    entry = MockConfigEntry(
        domain="template",
        options={
            "template_type": "switch",
            "name": "Relay",
            "turn_on": [step_of(service, data)],
        },
    )
    entry.add_to_hass(hass)
    er.async_get(hass).async_get_or_create(
        "switch", "template", "relay", config_entry=entry, suggested_object_id="relay"
    )
    call = {"entity_id": "switch.relay"}
    _, err = await run(hass, "switch.turn_on", call)
    assert err is not None and err.code == NOT_GRANTED, err
    assert err.needs is not None and err.needs.sensitive, err
    checked, err = await run(
        hass, "switch.turn_on", call, grants=everyone(*err.needs.sensitive)
    )
    assert err is None and checked is not None, err


async def test_a_camera_is_read_only_through_its_grant(
    hass: HomeAssistant, house: AppManager
) -> None:
    hass.states.async_set("camera.porch", "idle", {"friendly_name": "Porch"})
    app = record(reads=["camera.porch"])
    assert read_refusal(hass, app, "camera.porch", {ME}) is not None
    needs = read_needs(hass, app, "camera.porch", {ME})
    assert needs is not None and needs.sensitive == {"camera.porch"}
    granted = record(
        reads=["camera.porch"], sensitive=["camera.porch"], grants=["camera.porch"]
    )
    assert read_refusal(hass, granted, "camera.porch", {ME}) is None


# ---- what stays refused whatever is granted


async def test_what_no_grant_lets_run(hass: HomeAssistant, house: AppManager) -> None:
    """Off the manifest, every entity at once, and a target that names nothing."""
    app = record(reads=["*"], calls=["light.turn_off"])
    _, err = await run(hass, "light.turn_on", {"entity_id": "all"})
    assert err is not None and err.code == INVALID_TARGET, err
    assert "list the entities" in err.message
    _, err = await run(hass, "light.turn_on", {"area_id": "nowhere"})
    assert err is not None and err.code == INVALID_TARGET, err
    with pytest.raises(AppError) as off:
        await check_call(
            hass, app, "light", "turn_on", {"entity_id": "light.kitchen"}, {}, []
        )
    assert off.value.code == OUTSIDE_MANIFEST


async def test_a_call_with_target_exclusions_is_refused_before_resolution(
    hass: HomeAssistant, house: AppManager
) -> None:
    app = record(reads=["*"], calls=["light.turn_on"])
    with pytest.raises(AppError) as refused:
        await check_call(
            hass,
            app,
            "light",
            "turn_on",
            {"entity_id": "light.kitchen"},
            {"exclude": {"entity_id": ["light.porch"]}},
            [],
        )
    assert refused.value.code == INVALID_TARGET
    assert "exclusions" in refused.value.message


async def test_a_target_is_read_as_home_assistant_reads_it_and_sent_as_checked(
    hass: HomeAssistant, house: AppManager
) -> None:
    checked, err = await run(
        hass, "light.turn_on", {"entity_id": "light.kitchen, Light.Porch"}
    )
    assert err is None and checked is not None, err
    assert checked.data["entity_id"] == ["light.kitchen", "light.porch"]
    assert checked.entity_ids == ["light.kitchen", "light.porch"]
    # The lock in a comma list is the lock: it needs its grant.
    _, err = await run(
        hass, "light.turn_on", {"entity_id": "light.kitchen,LOCK.front_door"}
    )
    assert err is not None and err.needs is not None, err
    assert err.needs.sensitive == {"lock.front_door"}


async def test_a_grant_is_never_on_one_calls_values(
    hass: HomeAssistant, house: AppManager
) -> None:
    """A granted `scene.apply` runs with whatever entities it sets; no grant names a call."""
    assert not hasattr(rules, "exact_item")
    for entities in (
        {"light.kitchen": "on"},
        {"lock.front_door": "unlocked", "cover.garage_door": "open"},
        {"light.porch": {"state": "on", "brightness": 3}},
    ):
        checked, err = await run(
            hass,
            "scene.apply",
            {"entities": entities, "transition": 2},
            grants=everyone("scene.apply"),
        )
        assert err is None and checked is not None, err
        assert checked.data["entities"] == entities
    cat = await house._catalogue([])
    errors = rules.access_errors(
        cat, {"calls": ["scene.apply"], "sensitive": ["exact:0123abcd"]}, []
    )
    assert any("exact:0123abcd" in e for e in errors), errors


# ---- the services whose data reaches past their target

# Free kinds: the selector types whose value is not a number, a choice from a closed list
# or an id of the home, so the service may do with it what it does.
CLOSED_KINDS = frozenset(
    {
        "boolean",
        "number",
        "color_rgb",
        "color_temp",
        "constant",
        "date",
        "datetime",
        "duration",
        "location",
        # One of the target entity's own modes or states, which its service checks.
        "state",
        "time",
    }
)
# Reviewed against Home Assistant 2026.10.4: services of entity components that need no
# grant of their own and take free data, each acting with it only on its target.
BOUNDED_BY_TARGET: dict[str, str] = {
    **{
        f"alarm_control_panel.{s}": "the code goes to the panel the target names"
        for s in (
            "alarm_arm_away",
            "alarm_arm_custom_bypass",
            "alarm_arm_home",
            "alarm_arm_night",
            "alarm_arm_vacation",
            "alarm_disarm",
            "alarm_trigger",
        )
    },
    "calendar.create_event": "the text is stored in the calendar the target names",
    "input_datetime.set_datetime": "sets the helper the target names",
    "input_select.set_options": "sets the helper the target names",
    "input_text.set_value": "sets the helper the target names",
    **{
        f"light.{s}": "colours and a profile name from the light profiles, for the target"
        for s in ("toggle", "turn_on")
    },
    **{
        f"lock.{s}": "the code goes to the lock the target names"
        for s in ("lock", "open", "unlock")
    },
    "notify.send_message": "the text goes to the notify entity the target names",
    "number.set_value": "sets the number the target names",
    "remote.turn_on": "starts an activity on the remote the target names",
    "siren.turn_on": "a tone and a duration for the siren the target names",
    "text.set_value": "sets the text entity the target names",
    "todo.add_item": "the text is stored in the list the target names",
    "todo.remove_item": "removes from the list the target names",
    "todo.update_item": "the text is stored in the list the target names",
    "tts.speak": "speaks the text on the player its entity field names, which is checked",
    "vacuum.send_command": "the command goes to the vacuum the target names",
}


def free_fields(desc: dict[str, Any]) -> list[str]:
    out = []
    for key, spec in rules.all_field_specs(desc).items():
        kind = rules.selector_kind(spec)
        config = (spec.get("selector") or {}).get(kind) or {} if kind else {}
        if rules.resolving(kind) is not None or kind in CLOSED_KINDS:
            continue
        if kind == "select" and not config.get("custom_value"):
            continue
        out.append(key)
    return out


def test_every_service_that_takes_free_data_without_a_grant_is_reviewed() -> None:
    """A service of core that needs no grant and takes free data acts only on its target
    (reviewed here) or reaches past it and needs a grant (`DATA_REACH_SERVICES`)."""
    free: set[str] = set()
    for domain, described in core_descriptions(words=False).items():
        for name, desc in described.items():
            service = f"{domain}.{name}"
            if service in rules.DATA_REACH_SERVICES:
                assert rules.service_reasons(service, desc), service
                assert free_fields(desc), f"{service} takes no free data"
            elif not rules.service_reasons(service, desc) and free_fields(desc):
                free.add(service)
    assert free == set(BOUNDED_BY_TARGET), sorted(free ^ set(BOUNDED_BY_TARGET))
    assert not set(BOUNDED_BY_TARGET) & set(rules.DATA_REACH_SERVICES)


# ---- the services that answer with a response

# Reviewed against Home Assistant 2026.10.4: services of entity components that answer with
# a response holding only what the entities their target names hold.
RESPONSE_BOUNDED: dict[str, str] = {
    "calendar.get_events": "the events of the target calendars",
    "schedule.get_schedule": "the schedule of the target helpers",
    "todo.get_items": "the items of the target lists",
    "weather.get_forecasts": "the forecasts of the target weather entities",
}


async def test_a_service_that_answers_with_a_response_runs_ungranted_only_when_reviewed(
    hass: HomeAssistant,
    world: World,  # noqa: F811
) -> None:
    """Over every service the home describes with a response: one runs without a grant of
    its own only when it is reviewed as answering just what its target holds; any other,
    `media_player.browse_media` among them, is refused naming the service."""
    answering = {s: d for s, d in services(world) if "response" in d}
    assert {"media_player.browse_media", "media_player.search_media"} <= set(answering)
    ungranted: set[str] = set()
    for service, desc in answering.items():
        _, err = await run(hass, service, call_data(world, service, desc))
        if err is None:
            ungranted.add(service)
        elif err.code == NOT_GRANTED and err.needs and service in err.needs.sensitive:
            continue
        else:
            raise AssertionError(f"{service}: {err.code} {err}")
    assert ungranted == set(RESPONSE_BOUNDED), sorted(ungranted ^ set(RESPONSE_BOUNDED))
    assert set(rules.BOUNDED_RESPONSE_SERVICES) == set(RESPONSE_BOUNDED)


async def test_a_third_party_service_that_answers_with_a_response_needs_its_grant(
    hass: HomeAssistant, house: AppManager
) -> None:
    """An integration's service on its own entities that answers with a response is the
    integration's to fill, so its grant is asked whatever its target."""
    desc = {
        "fields": {},
        "target": {"entity": [{"domain": ["lookup"]}]},
        "response": {"optional": False},
    }
    assert rules.service_reasons("lookup.find", desc)
    assert not rules.service_reasons(
        "lookup.find", {k: desc[k] for k in ("fields", "target")}
    )


# ---- what a call's own target reaches through an area

# Reviewed against Home Assistant 2026.10.4: services registered with a plain handler that
# still acts only on the entities of its own component.
OWN_COMPONENT_HANDLERS: dict[str, str] = {
    **{
        f"script.{s}": "`component.async_extract_from_service` keeps the scripts"
        for s in ("toggle", "turn_off", "turn_on")
    },
    "scene.delete": "acts on scenes and refuses any other entity it is given",
}


async def test_a_call_on_an_area_is_checked_on_what_its_service_acts_on(
    hass: HomeAssistant,
    world: World,  # noqa: F811
) -> None:
    """The kitchen holds the light, the lock, the garage door and a camera. Every service
    that takes a target is aimed at the kitchen: what is checked is what Home Assistant's
    handler acts on there. The oracle is Home Assistant's own registration: an entity
    service acts on the entities it was registered with (before their features are read),
    a generic one on each entity of a domain that has that service, a reviewed plain
    handler on its own component's; any other handler is the integration's own, which may
    act on every entity."""
    mock_platform(hass, "house.camera", MockPlatform(async_setup_platform=porch_camera))
    await discovery.async_load_platform(hass, "camera", "house", {}, {})
    await hass.async_block_till_done()
    registry = er.async_get(hass)
    area = world.ids["area"]
    for entity_id in ("lock.front_door", "cover.garage_door", "camera.porch"):
        registry.async_update_entity(entity_id, area_id=area)
    kitchen = {e.entity_id for e in er.async_entries_for_area(registry, area)}
    assert kitchen >= {"light.kitchen", "lock.front_door", "camera.porch"}, kitchen

    def acted_on(service: str) -> set[str]:
        domain, name = service.split(".", 1)
        if service in rules.GENERIC_TARGET_SERVICES:
            return {
                e
                for e in kitchen
                if e.split(".")[0] != "homeassistant"
                and hass.services.has_service(e.split(".")[0], name)
            }
        handler = hass.services.async_services_internal()[domain][name].job.target
        if (
            isinstance(handler, functools.partial)
            and handler.func
            in (
                service_helper.entity_service_call,
                service_helper.batched_entity_service_call,
            )
            and isinstance(handler.args[1], Mapping)
        ):
            return kitchen & set(handler.args[1])
        if service in OWN_COMPONENT_HANDLERS:
            return {e for e in kitchen if e.split(".")[0] == domain}
        return kitchen

    wrong: list[str] = []
    checked_count = 0
    for service, desc in services(world):
        if "target" not in desc:
            continue
        data = {
            k: v
            for k, v in without_target(call_data(world, service, desc)).items()
            if rules.resolving(rules.flat_fields(desc).get(k)) is None
        }
        data["area_id"] = area
        expected = acted_on(service)
        grants = everyone(service)
        checked, err = await run(hass, service, data, grants=grants)
        if err is not None and err.code == NOT_GRANTED and err.needs is not None:
            named = {i for i in err.needs.sensitive if "." in i and i != service}
            if not named <= expected:
                wrong.append(f"{service}: asks for {sorted(named - expected)}")
            grants = everyone(service, *err.needs.sensitive)
            checked, err = await run(hass, service, data, grants=grants)
        if err is not None:
            if not (err.code == INVALID_TARGET and not expected):
                wrong.append(
                    f"{service}: {err.code} {err}, expected {sorted(expected)}"
                )
            continue
        assert checked is not None
        checked_count += 1
        if set(checked.entity_ids) != expected:
            wrong.append(
                f"{service}: checked {checked.entity_ids}, acts on {sorted(expected)}"
            )
    assert not wrong, "\n".join(wrong)
    assert checked_count > 20, checked_count
