"""Enforcement on Home Assistant's own service path.

The home is built from core's integrations (tests/house.py), so every call runs through
core's schemas, id normalisation, group handling and permission checks. Each refusal test
asserts by effect: the entity the call would have changed has not changed.
"""

from __future__ import annotations

import logging
from typing import Any
from unittest.mock import AsyncMock, patch

import pytest
from homeassistant.core import Event, HomeAssistant, ServiceRegistry
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers import device_registry as dr
from homeassistant.helpers import entity_registry as er
from homeassistant.setup import async_setup_component
from pytest_homeassistant_custom_component.common import (
    MockConfigEntry,
    MockUser,
    async_mock_service,
)
from pytest_homeassistant_custom_component.typing import MockHAClientWebSocket

from custom_components.app_builder.errors import AppError
from custom_components.app_builder.limits import RateLimiter
from custom_components.app_builder.manager import AppManager

from .conftest import ask, code_of
from .helpers import marked, page, record, target_of
from .house import HouseLight, HousePlayer, HouseWeather

APP = "kitchen"
Client = MockHAClientWebSocket


def seed(manager: AppManager, **kwargs: Any) -> None:
    manager.apps[APP] = record(APP, **kwargs)
    manager._pages[APP] = page()


async def call(
    client: Client,
    domain: str,
    service: str,
    *,
    data: dict[str, Any] | None = None,
    target: dict[str, Any] | None = None,
    **extra: Any,
) -> dict[str, Any]:
    fields: dict[str, Any] = {"app_id": APP, "domain": domain, "service": service}
    if data is not None:
        fields["service_data"] = data
    if target is not None:
        fields["target"] = target
    return await ask(client, "app_builder/app/call", **fields, **extra)


def state(hass: HomeAssistant, entity_id: str) -> str:
    found = hass.states.get(entity_id)
    assert found is not None, entity_id
    return found.state


def _notifications(hass: HomeAssistant) -> dict[str, Any]:
    from homeassistant.components import persistent_notification

    return persistent_notification._async_get_or_create_notifications(hass)


def registry_id(hass: HomeAssistant, entity_id: str) -> str:
    entry = er.async_get(hass).async_get(entity_id)
    assert entry is not None, entity_id
    return entry.id


# ---- the service path is Home Assistant's


async def test_a_call_runs_as_the_signed_in_user(
    hass: HomeAssistant,
    house: AppManager,
    member: tuple[MockUser, str],
    member_ws: Client,
) -> None:
    seed(house, reads=["light.*"], calls=["light.turn_on"])
    seen: list[Event] = []
    hass.bus.async_listen("state_changed", seen.append)
    reply = await call(
        member_ws, "light", "turn_on", target={"entity_id": "light.kitchen"}
    )
    await hass.async_block_till_done()
    assert reply["result"] == {}
    assert state(hass, "light.kitchen") == "on"
    changed = [e for e in seen if e.data["entity_id"] == "light.kitchen"]
    assert changed[-1].context.user_id == member[0].id


async def test_home_assistant_refuses_a_read_only_user_the_control_of_entities(
    hass: HomeAssistant, house: AppManager, reader_house_ws: Client
) -> None:
    seed(house, reads=["light.*"], calls=["light.turn_on"])
    reply = await call(
        reader_house_ws, "light", "turn_on", target={"entity_id": "light.kitchen"}
    )
    assert code_of(reply) == "unauthorized"
    assert state(hass, "light.kitchen") == "off"


async def test_data_only_fields_reach_the_service_as_sent(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["light.*"], calls=["light.turn_on"])
    reply = await call(
        member_ws,
        "light",
        "turn_on",
        data={"brightness_pct": 50},
        target={"entity_id": ["light.kitchen", "light.porch"]},
    )
    assert reply["success"]
    assert state(hass, "light.kitchen") == state(hass, "light.porch") == "on"


async def test_a_service_that_rejects_the_data_is_a_service_validation_error(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["light.*"], calls=["light.turn_on"])
    reply = await call(
        member_ws,
        "light",
        "turn_on",
        data={"brightness_pct": "very"},
        target={"entity_id": "light.kitchen"},
    )
    assert code_of(reply) == "service_validation_error"
    assert state(hass, "light.kitchen") == "off"


async def test_a_failing_service_is_a_home_assistant_error(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["light.*"], calls=["light.turn_on"])
    with patch.object(
        HouseLight, "async_turn_on", side_effect=HomeAssistantError("gone")
    ):
        reply = await call(
            member_ws, "light", "turn_on", target={"entity_id": "light.kitchen"}
        )
    assert code_of(reply) == "home_assistant_error"
    assert reply["error"]["message"] == "gone"


async def test_a_service_without_a_description_needs_its_grant_and_then_goes_to_home_assistant(
    house: AppManager, member_ws: Client
) -> None:
    seed(house, calls=["light.gone"], sensitive=["light.gone"])
    assert code_of(await call(member_ws, "light", "gone")) == "not_granted"
    seed(house, calls=["light.gone"], sensitive=["light.gone"], grants=["light.gone"])
    assert code_of(await call(member_ws, "light", "gone")) == "not_found"


async def test_a_response_service_answers_when_the_response_is_asked_for(
    house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["weather.home"], calls=["weather.get_forecasts"])
    reply = await call(
        member_ws,
        "weather",
        "get_forecasts",
        data={"type": "daily"},
        target={"entity_id": "weather.home"},
        return_response=True,
    )
    forecast = reply["result"]["response"]["weather.home"]["forecast"]
    assert forecast[0]["temperature"] == 18.0


async def test_a_response_service_asked_for_no_response_is_refused_by_home_assistant(
    house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["weather.home"], calls=["weather.get_forecasts"])
    reply = await call(
        member_ws,
        "weather",
        "get_forecasts",
        data={"type": "daily"},
        target={"entity_id": "weather.home"},
    )
    assert code_of(reply) == "service_validation_error"


async def test_a_response_service_not_in_calls_is_not_run(
    house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["weather.home"], calls=[])
    before = HouseWeather.forecasts
    reply = await call(
        member_ws,
        "weather",
        "get_forecasts",
        data={"type": "daily"},
        target={"entity_id": "weather.home"},
        return_response=True,
    )
    assert code_of(reply) == "outside_manifest"
    assert HouseWeather.forecasts == before


# ---- outside the manifest


async def test_a_call_outside_the_manifest_is_not_run(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["light.*"], calls=["light.turn_off"])
    hass.states.async_set("light.kitchen", "on")
    reply = await call(
        member_ws, "light", "turn_on", target={"entity_id": "light.kitchen"}
    )
    assert code_of(reply) == "outside_manifest"
    assert state(hass, "light.kitchen") == "on"
    assert state(hass, "light.porch") == "off"


async def test_an_entity_outside_the_reads_is_not_acted_on(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["light.kitchen"], calls=["light.turn_on"])
    reply = await call(
        member_ws, "light", "turn_on", target={"entity_id": "light.porch"}
    )
    assert code_of(reply) == "outside_manifest"
    assert state(hass, "light.porch") == "off"


@pytest.mark.parametrize("value", ["all", "none", "ALL"])
async def test_all_and_none_are_not_targets(
    hass: HomeAssistant, house: AppManager, member_ws: Client, value: str
) -> None:
    seed(house, reads=["light.*"], calls=["light.turn_on"])
    reply = await call(member_ws, "light", "turn_on", target={"entity_id": value})
    assert code_of(reply) == "invalid_target"
    assert state(hass, "light.kitchen") == "off"


async def test_a_template_target_is_refused(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["light.*"], calls=["light.turn_on"])
    reply = await call(
        member_ws,
        "light",
        "turn_on",
        target={"entity_id": "{{ states.light | map(attribute='entity_id') | list }}"},
    )
    assert code_of(reply) == "invalid_target"
    assert state(hass, "light.kitchen") == "off"


async def test_a_target_that_resolves_to_nothing_is_refused(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["light.*"], calls=["light.turn_on"])
    reply = await call(member_ws, "light", "turn_on", target={"area_id": "nowhere"})
    assert code_of(reply) == "invalid_target"
    assert state(hass, "light.kitchen") == "off"


async def test_a_service_that_needs_a_target_is_refused_without_one(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["light.*"], calls=["light.turn_on"])
    assert code_of(await call(member_ws, "light", "turn_on")) == "invalid_target"
    assert state(hass, "light.kitchen") == "off"


# ---- A1: what is checked is what runs


@pytest.mark.parametrize(
    "entity_id",
    [
        ["light.kitchen,cover.garage_door"],
        [["light.kitchen"]],
        ["light.kitchen", 3],
        [],
        {"light": "kitchen"},
        7,
        "all",
        "{{ 'light.kitchen' }}",
    ],
)
async def test_a_target_home_assistant_rejects_or_all_is_refused_and_nothing_runs(
    hass: HomeAssistant, house: AppManager, member_ws: Client, entity_id: Any
) -> None:
    seed(house, reads=["light.*"], calls=["homeassistant.toggle"])
    reply = await call(
        member_ws, "homeassistant", "toggle", target={"entity_id": entity_id}
    )
    assert code_of(reply) == "invalid_target"
    assert state(hass, "cover.garage_door") == "closed"
    assert state(hass, "light.kitchen") == "off"


@pytest.mark.parametrize(
    "entity_id", ["LIGHT.kitchen", " light.kitchen", "light.kitchen, light.kitchen"]
)
async def test_a_target_is_read_as_home_assistant_reads_it(
    hass: HomeAssistant, house: AppManager, member_ws: Client, entity_id: Any
) -> None:
    seed(house, reads=["light.*"], calls=["homeassistant.toggle"])
    reply = await call(
        member_ws, "homeassistant", "toggle", target={"entity_id": entity_id}
    )
    assert reply["success"], reply
    await hass.async_block_till_done()
    assert state(hass, "light.kitchen") == "on"


@pytest.mark.parametrize("where", ["target", "data"])
async def test_a_comma_list_names_each_entity_and_each_is_checked(
    hass: HomeAssistant, house: AppManager, member_ws: Client, where: str
) -> None:
    seed(house, reads=["light.*"], calls=["homeassistant.toggle"])
    ids = {"entity_id": "light.kitchen, cover.garage_door"}
    reply = await call(member_ws, "homeassistant", "toggle", **{where: ids})
    assert code_of(reply) == "outside_manifest"
    assert state(hass, "cover.garage_door") == "closed"
    assert state(hass, "light.kitchen") == "off"


async def test_a_registry_id_names_the_entity_it_resolves_to(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["light.*"], calls=["homeassistant.toggle"])
    outside = await call(
        member_ws,
        "homeassistant",
        "toggle",
        target={"entity_id": registry_id(hass, "cover.garage_door")},
    )
    assert code_of(outside) == "outside_manifest"
    assert state(hass, "cover.garage_door") == "closed"
    inside = await call(
        member_ws,
        "homeassistant",
        "toggle",
        target={"entity_id": [registry_id(hass, "light.kitchen")]},
    )
    assert inside["success"]
    assert state(hass, "light.kitchen") == "on"
    assert house.activity(APP, 5)[0]["targets"] == ["light.kitchen"]


async def test_an_unknown_registry_id_is_refused(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["light.*"], calls=["homeassistant.toggle"])
    reply = await call(
        member_ws,
        "homeassistant",
        "toggle",
        target={"entity_id": "0123456789abcdef0123456789abcdef"},
    )
    assert code_of(reply) == "invalid_target"


async def test_the_data_that_runs_is_the_data_that_was_checked(
    hass: HomeAssistant, house: AppManager, member_ws: Client, member: Any
) -> None:
    seed(house, reads=["light.*"], calls=["light.turn_on"])
    seen: list[dict[str, Any]] = []
    real = ServiceRegistry.async_call

    async def spy(
        self: ServiceRegistry,
        domain: str,
        service: str,
        data: Any = None,
        *a: Any,
        **kw: Any,
    ) -> Any:
        seen.append({"data": data, "kwargs": sorted(kw)})
        return await real(self, domain, service, data, *a, **kw)

    with patch.object(ServiceRegistry, "async_call", spy):
        await call(
            member_ws,
            "light",
            "turn_on",
            target={"entity_id": registry_id(hass, "light.kitchen")},
        )
    assert seen[0]["data"] == {"entity_id": ["light.kitchen"]}
    assert "target" not in seen[0]["kwargs"]


async def test_a_refused_call_logs_the_ids_it_was_read_as(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["light.*"], calls=["homeassistant.toggle"])
    await call(
        member_ws,
        "homeassistant",
        "toggle",
        target={"entity_id": "Light.Kitchen,cover.garage_door"},
    )
    entry = house.activity(APP, 5)[0]
    assert entry["result"] == "refused"
    assert entry["code"] == "outside_manifest"
    assert entry["targets"] == ["cover.garage_door", "light.kitchen"]
    await call(
        member_ws, "homeassistant", "toggle", target={"entity_id": [["light.kitchen"]]}
    )
    entry = house.activity(APP, 5)[0]
    assert (entry["code"], entry["targets"]) == ("invalid_target", [])


# ---- A2: a grant is on an item, never on the data of one call


async def test_scene_apply_cannot_carry_a_lock_in_its_entities(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["light.*"], calls=["scene.apply"])
    reply = await call(
        member_ws,
        "scene",
        "apply",
        data={"entities": {"lock.front_door": "unlocked"}},
    )
    assert code_of(reply) == "not_granted"
    assert state(hass, "lock.front_door") == "locked"


async def test_a_granted_scene_apply_runs_with_whatever_entities_it_sets(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    """The grant is on `scene.apply`, never on one call's entities."""
    granted = ["scene.apply"]
    seed(house, reads=["light.*"], calls=granted, sensitive=granted, grants=granted)
    for entity_id in ("light.porch", "light.kitchen"):
        reply = await call(
            member_ws, "scene", "apply", data={"entities": {entity_id: "on"}}
        )
        assert reply["success"], reply
        await hass.async_block_till_done()
        assert state(hass, entity_id) == "on"


async def test_conversation_process_is_not_run_without_a_grant(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["light.*"], calls=["conversation.process"])
    with patch(
        "homeassistant.components.conversation.async_converse", AsyncMock()
    ) as converse:
        reply = await call(
            member_ws,
            "conversation",
            "process",
            data={"text": "unlock the front door"},
        )
    assert code_of(reply) == "not_granted"
    converse.assert_not_called()
    assert state(hass, "lock.front_door") == "locked"


async def test_a_key_the_service_does_not_describe_goes_to_home_assistant(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    """The data passes as sent, and Home Assistant's own schema decides."""
    seed(house, reads=["light.*"], calls=["light.turn_on"])
    reply = await call(
        member_ws,
        "light",
        "turn_on",
        data={"undescribed": "x"},
        target={"entity_id": "light.kitchen"},
    )
    assert code_of(reply) not in ("not_granted", "outside_manifest", "invalid_target")
    assert state(hass, "light.kitchen") == "off"


async def test_an_entity_selector_field_is_checked_like_a_target(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["light.kitchen"], calls=["homeassistant.update_entity"])
    outside = await call(
        member_ws,
        "homeassistant",
        "update_entity",
        data={"entity_id": ["light.kitchen", "lock.front_door"]},
    )
    assert code_of(outside) == "outside_manifest"
    inside = await call(
        member_ws,
        "homeassistant",
        "update_entity",
        data={"entity_id": [registry_id(hass, "light.kitchen")]},
    )
    assert inside["success"]
    assert house.activity(APP, 1)[0]["targets"] == ["light.kitchen"]


async def test_a_comma_list_in_an_entity_field_is_read_as_home_assistant_reads_it(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["light.kitchen"], calls=["homeassistant.update_entity"])
    reply = await call(
        member_ws,
        "homeassistant",
        "update_entity",
        data={"entity_id": "light.kitchen,lock.front_door"},
    )
    assert code_of(reply) == "outside_manifest"


async def test_a_service_with_no_target_needs_a_grant(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, calls=["persistent_notification.create"])
    reply = await call(
        member_ws,
        "persistent_notification",
        "create",
        data={"message": "{{ states('lock.front_door') }}", "notification_id": "n1"},
    )
    assert code_of(reply) == "not_granted"
    await hass.async_block_till_done()
    assert "n1" not in _notifications(hass)


async def test_a_granted_service_with_no_target_runs_with_the_data_it_sent(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    calls = async_mock_service(hass, "demo", "ping")
    seed(house, calls=["demo.ping"], sensitive=["demo.ping"], grants=["demo.ping"])
    described = {"demo": {"ping": {"fields": {"count": {"selector": {"number": {}}}}}}}
    with patch(
        "custom_components.app_builder.descriptions.async_get_all_descriptions",
        AsyncMock(return_value=described),
    ):
        reply = await call(member_ws, "demo", "ping", data={"count": 3})
    assert reply["success"], reply
    assert calls[0].data == {"count": 3}


async def test_a_granted_service_runs_with_free_text_as_written(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(
        house,
        calls=["persistent_notification.create"],
        sensitive=["persistent_notification.create"],
        grants=["persistent_notification.create"],
    )
    reply = await call(
        member_ws,
        "persistent_notification",
        "create",
        data={"message": "{{ 1 }}", "notification_id": "n1"},
    )
    assert reply["success"], reply
    await hass.async_block_till_done()
    # Home Assistant takes the message as plain text and renders nothing.
    assert _notifications(hass)["n1"]["message"] == "{{ 1 }}"


async def test_the_allowlisted_service_with_no_target_runs_on_covered_entities(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["light.*"], calls=["homeassistant.update_entity"])
    ok = await call(
        member_ws,
        "homeassistant",
        "update_entity",
        data={"entity_id": ["light.kitchen"]},
    )
    assert ok["success"]
    outside = await call(
        member_ws,
        "homeassistant",
        "update_entity",
        data={"entity_id": ["light.kitchen", "lock.front_door"]},
    )
    assert code_of(outside) == "outside_manifest"


# ---- A2: calls on scripts, automations and scenes


async def test_a_scene_the_app_does_not_own_needs_a_grant_and_its_members_are_checked(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["scene.*"], calls=["scene.turn_on"])
    outside = await call(
        member_ws, "scene", "turn_on", target={"entity_id": "scene.welcome"}
    )
    assert code_of(outside) == "outside_manifest"
    assert state(hass, "lock.front_door") == "locked"
    seed(house, reads=["scene.*", "lock.*"], calls=["scene.turn_on"])
    ungranted = await call(
        member_ws, "scene", "turn_on", target={"entity_id": "scene.welcome"}
    )
    assert code_of(ungranted) == "not_granted"
    assert state(hass, "lock.front_door") == "locked"


SCENE_MANIFEST = {
    "access": {
        "reads": ["scene.*", "light.*"],
        "calls": ["scene.turn_on"],
        "sensitive": ["scene.evening"],
    },
    "grant": {"text": "Runs <code>scene.evening</code>", "err": "No evening"},
}


async def test_an_explicitly_listed_scene_runs_and_its_unlisted_sibling_does_not(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    assert await house._manifest_errors(APP, SCENE_MANIFEST) == []
    seed(
        house,
        reads=["scene.*", "light.*"],
        calls=["scene.turn_on"],
        sensitive=["scene.evening"],
        grants=["scene.evening"],
    )
    listed = await call(
        member_ws, "scene", "turn_on", target={"entity_id": "scene.evening"}
    )
    assert listed["success"], listed
    await hass.async_block_till_done()
    assert state(hass, "light.porch") == "on"
    unlisted = await call(
        member_ws, "scene", "turn_on", target={"entity_id": "scene.morning"}
    )
    assert code_of(unlisted) == "not_granted"
    await hass.async_block_till_done()
    assert state(hass, "light.kitchen") == "off"


async def test_an_unlisted_scene_that_would_unlock_a_lock_leaves_it_locked(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(
        house,
        reads=["scene.*", "light.*", "lock.*"],
        calls=["scene.turn_on"],
        sensitive=["scene.evening", "lock.*"],
        grants=["scene.evening", "lock.*"],
    )
    reply = await call(
        member_ws, "scene", "turn_on", target={"entity_id": "scene.welcome"}
    )
    assert code_of(reply) == "not_granted"
    await hass.async_block_till_done()
    assert state(hass, "lock.front_door") == "locked"


async def test_a_script_the_app_does_not_own_needs_a_grant(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["script.*"], calls=["script.turn_on"])
    reply = await call(
        member_ws, "script", "turn_on", target={"entity_id": "script.panic"}
    )
    assert code_of(reply) == "not_granted"
    await hass.async_block_till_done()
    assert state(hass, "lock.front_door") == "locked"


OWNED_RUN = {
    "entity_id": "script.ab_kitchen_run",
    "kind": "script",
    "unique_id": "ab_kitchen_run",
    "item_id": "1",
}
UNLOCK = "script.ab_kitchen_run_unlock"


async def test_a_name_prefix_and_an_owns_entry_own_nothing(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    # The unlock script belongs to the app kitchen-run; kitchen only names it.
    seed(house, owns=[UNLOCK], calls=["script.turn_on"])
    reply = await call(member_ws, "script", "turn_on", target={"entity_id": UNLOCK})
    assert code_of(reply) == "outside_manifest"
    await hass.async_block_till_done()
    assert state(hass, "lock.front_door") == "locked"


async def test_an_owned_record_the_registry_does_not_bind_owns_nothing(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    claim = {**OWNED_RUN, "entity_id": UNLOCK, "unique_id": "not-its-id"}
    seed(house, owns=[UNLOCK], owned=[claim], calls=["script.turn_on"])
    reply = await call(member_ws, "script", "turn_on", target={"entity_id": UNLOCK})
    assert code_of(reply) == "outside_manifest"
    await hass.async_block_till_done()
    assert state(hass, "lock.front_door") == "locked"


async def test_an_owned_record_not_in_owns_owns_nothing(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, owned=[OWNED_RUN], calls=["script.turn_on"])
    reply = await call(
        member_ws, "script", "turn_on", target={"entity_id": "script.ab_kitchen_run"}
    )
    assert code_of(reply) == "outside_manifest"
    await hass.async_block_till_done()
    assert state(hass, "input_boolean.flag") == "off"


async def test_set_owned_refuses_an_entity_another_app_lists_in_owns(
    house: AppManager,
) -> None:
    house.apps["kitchen-run"] = record(
        "kitchen-run",
        owns=[UNLOCK],
        owned=[
            {**OWNED_RUN, "entity_id": UNLOCK, "unique_id": "ab_kitchen_run_unlock"}
        ],
    )
    seed(house, owns=[UNLOCK])
    with pytest.raises(AppError) as raised:
        await house.async_set_owned(
            APP,
            [{**OWNED_RUN, "entity_id": UNLOCK, "unique_id": "ab_kitchen_run_unlock"}],
        )
    assert raised.value.code == "owned_conflict"
    assert house.apps[APP]["owned"] == []


async def test_an_app_id_whose_prefix_contains_another_apps_is_refused(
    house: AppManager,
) -> None:
    house.apps["kitchen-run"] = record("kitchen-run")
    seed(house)
    errors = house._owned_errors(APP, {"owns": []}, [])
    assert any("start one another" in e for e in errors)
    house.apps["kitchen-run"] = record("kitchen-run")
    assert house._owned_errors("kitchen-run", {"owns": []}, [])
    assert house._owned_errors("garden", {"owns": []}, []) == []


# ---- M1: a device that carries a lock makes its other entities sensitive


async def _share_device(hass: HomeAssistant, *entity_ids: str) -> None:
    config = MockConfigEntry(domain="house")
    config.add_to_hass(hass)
    device = dr.async_get(hass).async_get_or_create(
        config_entry_id=config.entry_id, identifiers={("house", "strike")}
    )
    registry = er.async_get(hass)
    for entity_id in entity_ids:
        registry.async_update_entity(entity_id, device_id=device.id)


async def test_a_switch_on_the_device_of_a_lock_needs_a_grant(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    await _share_device(hass, "switch.strike", "lock.front_door")
    seed(house, reads=["switch.*"], calls=["switch.turn_on"])
    reply = await call(
        member_ws, "switch", "turn_on", target={"entity_id": "switch.strike"}
    )
    assert code_of(reply) == "not_granted"
    await hass.async_block_till_done()
    assert state(hass, "switch.strike") == "off"
    other = await call(
        member_ws, "switch", "turn_on", target={"entity_id": "switch.lamp"}
    )
    assert other["success"], other
    seed(
        house,
        reads=["switch.*"],
        calls=["switch.turn_on"],
        sensitive=["switch.strike"],
        grants=["switch.strike"],
    )
    granted = await call(
        member_ws, "switch", "turn_on", target={"entity_id": "switch.strike"}
    )
    assert granted["success"], granted


async def test_publish_lists_a_selector_read_that_matches_an_entity_on_a_lock_device(
    hass: HomeAssistant, house: AppManager
) -> None:
    access = {"reads": ["switch.*"], "calls": ["switch.turn_on"]}
    manifest = {"access": access}
    assert await house._manifest_errors(APP, manifest) == []
    await _share_device(hass, "switch.strike", "lock.front_door")
    errors = await house._manifest_errors(APP, manifest)
    assert errors == ["`switch.*` is sensitive: list it in access.sensitive"]
    access["sensitive"] = ["switch.strike"]
    manifest["grant"] = {"text": "Turns on the strike", "err": "Cannot"}
    assert await house._manifest_errors(APP, manifest) == []


@pytest.mark.parametrize("by_registry_id", [False, True])
async def test_a_switch_wrapped_as_a_lock_needs_a_grant_with_or_without_a_device(
    hass: HomeAssistant, house: AppManager, member_ws: Client, by_registry_id: bool
) -> None:
    source = er.async_get(hass).async_get("switch.strike")
    assert source is not None
    wrapper = MockConfigEntry(
        domain="switch_as_x",
        options={
            "entity_id": source.id if by_registry_id else "switch.strike",
            "target_domain": "lock",
            "invert": False,
        },
    )
    wrapper.add_to_hass(hass)
    assert await hass.config_entries.async_setup(wrapper.entry_id)
    await hass.async_block_till_done()
    assert hass.states.get("lock.strike") is not None
    seed(house, reads=["switch.*"], calls=["switch.turn_on"])
    reply = await call(
        member_ws, "switch", "turn_on", target={"entity_id": "switch.strike"}
    )
    assert code_of(reply) == "not_granted"
    await hass.async_block_till_done()
    assert state(hass, "switch.strike") == "off"
    assert state(hass, "lock.strike") == "locked"


# ---- a service whose data reaches past its target needs a grant on the service


async def _play(client: Client, media_id: str) -> dict[str, Any]:
    return await call(
        client,
        "media_player",
        "play_media",
        target={"entity_id": "media_player.den"},
        data={
            "media": {"media_content_id": media_id, "media_content_type": "image/jpeg"}
        },
    )


PLAY = "media_player.play_media"


@pytest.mark.parametrize(
    "media_id",
    [
        "media-source://camera/camera.porch",
        "/api/camera_proxy/camera.porch",
        "https://example.com/a.jpg",
        "media-source://media_source/local/a.mp3",
    ],
)
async def test_play_media_needs_its_grant_and_then_plays_whatever_it_is_given(
    hass: HomeAssistant, house: AppManager, member_ws: Client, media_id: str
) -> None:
    hass.states.async_set("camera.porch", "idle")
    seed(house, reads=["media_player.*"], calls=[PLAY])
    assert code_of(await _play(member_ws, media_id)) == "not_granted"
    await hass.async_block_till_done()
    assert HousePlayer.played == []
    seed(house, reads=["media_player.*"], calls=[PLAY], sensitive=[PLAY], grants=[PLAY])
    reply = await _play(member_ws, media_id)
    assert reply["success"], reply
    await hass.async_block_till_done()
    assert HousePlayer.played == [media_id]


PHONE = "notify.mobile_app_phone"


async def _notify(
    hass: HomeAssistant, member_ws: Client, data: dict[str, Any]
) -> tuple[dict[str, Any], list[Any]]:
    sent: list[Any] = []

    async def notify(service_call: Any) -> None:
        sent.append(service_call.data)

    hass.services.async_register("notify", "mobile_app_phone", notify)
    reply = await call(member_ws, "notify", "mobile_app_phone", data=data)
    await hass.async_block_till_done()
    return reply, sent


@pytest.mark.parametrize(
    "data",
    [
        {"message": "hi", "data": {"image": "https://example.com/a.png"}},
        {"message": "hi", "data": {"image": "/api/camera_proxy/camera.porch"}},
        {"message": "hi", "data": {"entity_id": "camera.porch"}},
        {"message": "hi", "data": {"clickAction": "homeassistant://navigate/x"}},
        {"message": "hi", "data": {"actions": [{"action": "URI", "uri": "app://x"}]}},
        {"message": "{{ states('lock.front_door') }}"},
    ],
)
async def test_a_phone_notification_needs_its_grant_and_then_carries_what_it_is_given(
    hass: HomeAssistant, house: AppManager, member_ws: Client, data: dict[str, Any]
) -> None:
    hass.states.async_set("camera.porch", "idle")
    seed(house, calls=[PHONE])
    reply, sent = await _notify(hass, member_ws, data)
    assert code_of(reply) == "not_granted", reply
    assert sent == []
    seed(house, calls=[PHONE], sensitive=[PHONE], grants=[PHONE])
    reply, sent = await _notify(hass, member_ws, data)
    assert reply["success"], reply
    assert sent == [data]


# ---- M-B: a helper that acts through another entity links them


async def _template(hass: HomeAssistant, kind: str, name: str, **options: Any) -> None:
    entry = MockConfigEntry(
        domain="template", options={"template_type": kind, "name": name, **options}
    )
    entry.add_to_hass(hass)
    assert await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()


async def _garage_opener(hass: HomeAssistant) -> None:
    action = {"action": "switch.turn_on", "target": {"entity_id": "switch.lamp"}}
    await _template(
        hass,
        "cover",
        "Opener",
        state="{{ is_state('switch.lamp', 'on') }}",
        open_cover=[action],
        close_cover=[{**action, "action": "switch.turn_off"}],
        device_class="garage",
    )
    opener = hass.states.get("cover.opener")
    assert opener is not None and opener.attributes["device_class"] == "garage"


async def test_a_switch_that_drives_a_template_garage_needs_a_grant(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    await _garage_opener(hass)
    seed(house, reads=["switch.*"], calls=["switch.turn_on"])
    reply = await call(
        member_ws, "switch", "turn_on", target={"entity_id": "switch.lamp"}
    )
    assert code_of(reply) == "not_granted"
    await hass.async_block_till_done()
    assert state(hass, "switch.lamp") == "off"
    assert state(hass, "cover.opener") != "open"


async def test_publish_lists_a_selector_read_that_matches_a_switch_behind_a_template_garage(
    hass: HomeAssistant, house: AppManager
) -> None:
    access = {"reads": ["switch.*"], "calls": ["switch.turn_on"]}
    manifest = {"access": access}
    assert await house._manifest_errors(APP, manifest) == []
    await _garage_opener(hass)
    assert await house._manifest_errors(APP, manifest) == [
        "`switch.*` is sensitive: list it in access.sensitive"
    ]


async def test_a_template_switch_that_drives_a_switch_on_a_lock_device_is_sensitive(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    await _share_device(hass, "switch.strike", "lock.front_door")
    action = {"action": "switch.turn_on", "target": {"entity_id": "switch.strike"}}
    await _template(
        hass,
        "switch",
        "Relay",
        value_template="{{ true }}",
        turn_on=[action],
        turn_off=[{**action, "action": "switch.turn_off"}],
    )
    seed(house, reads=["switch.*"], calls=["switch.turn_on"])
    reply = await call(
        member_ws, "switch", "turn_on", target={"entity_id": "switch.relay"}
    )
    assert code_of(reply) == "not_granted"
    await hass.async_block_till_done()
    assert state(hass, "switch.strike") == "off"


async def test_a_template_that_only_reports_does_not_make_what_it_names_sensitive(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    await _template(
        hass,
        "sensor",
        "Door and lamp",
        state="{{ states('lock.front_door') }} {{ states('switch.lamp') }}",
    )
    seed(house, reads=["switch.*"], calls=["switch.turn_on"])
    reply = await call(
        member_ws, "switch", "turn_on", target={"entity_id": "switch.lamp"}
    )
    assert reply["success"], reply


async def test_a_template_action_that_names_a_device_links_its_entities(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    await _share_device(hass, "switch.strike", "lock.front_door")
    device = er.async_get(hass).async_get("lock.front_door")
    assert device is not None and device.device_id
    action = {
        "action": "homeassistant.turn_on",
        "target": {"device_id": device.device_id},
    }
    await _template(
        hass,
        "switch",
        "Strike button",
        value_template="{{ true }}",
        turn_on=[action],
        turn_off=[action],
    )
    seed(house, reads=["switch.*"], calls=["switch.turn_on"])
    reply = await call(
        member_ws, "switch", "turn_on", target={"entity_id": "switch.strike_button"}
    )
    assert code_of(reply) == "not_granted"


def _switch_acting_on(target: str, **options: Any) -> dict[str, Any]:
    action = {"action": "lock.unlock", "target": {"entity_id": target}}
    return {
        "value_template": "{{ true }}",
        "turn_on": [action],
        "turn_off": [{**action, "action": "lock.lock"}],
        **options,
    }


async def _relay_is_refused_and_the_lock_stays_locked(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["switch.*"], calls=["switch.turn_on"])
    reply = await call(
        member_ws, "switch", "turn_on", target={"entity_id": "switch.relay"}
    )
    assert code_of(reply) == "not_granted", reply
    await hass.async_block_till_done()
    assert state(hass, "lock.front_door") == "locked"


async def test_a_template_switch_that_unlocks_through_a_states_attribute_is_sensitive(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    await _template(
        hass,
        "switch",
        "Relay",
        **_switch_acting_on("{{ states.lock.front_door.entity_id }}"),
    )
    await _relay_is_refused_and_the_lock_stays_locked(hass, house, member_ws)


async def test_a_template_switch_that_names_a_lock_by_attribute_path_is_linked(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    """The lock appears only as `states.lock.front_door.entity_id`, in the state template."""
    action = {"action": "switch.turn_on", "target": {"entity_id": "switch.lamp"}}
    await _template(
        hass,
        "switch",
        "Relay",
        value_template="{{ states.lock.front_door.entity_id }}",
        turn_on=[action],
        turn_off=[{**action, "action": "switch.turn_off"}],
    )
    await _relay_is_refused_and_the_lock_stays_locked(hass, house, member_ws)


async def test_a_template_switch_with_a_target_nobody_can_read_is_sensitive(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    await _template(
        hass,
        "switch",
        "Relay",
        **_switch_acting_on("{{ 'lock.' ~ 'front' ~ '_door' }}"),
    )
    await _relay_is_refused_and_the_lock_stays_locked(hass, house, member_ws)


async def test_a_template_switch_with_a_plain_target_stays_plain(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    action = {"action": "switch.turn_on", "target": {"entity_id": "switch.lamp"}}
    await _template(
        hass,
        "switch",
        "Relay",
        value_template="{{ true }}",
        turn_on=[action],
        turn_off=[{**action, "action": "switch.turn_off"}],
    )
    seed(house, reads=["switch.*"], calls=["switch.turn_on"])
    reply = await call(
        member_ws, "switch", "turn_on", target={"entity_id": "switch.relay"}
    )
    assert reply["success"], reply


# ---- M-A: a helper that reaches a script or scene, or an action it cannot read


UNLOCKING_ACTIONS = [
    pytest.param(
        {"action": "scene.turn_on", "target": {"entity_id": "scene.welcome"}},
        id="scene.turn_on",
    ),
    pytest.param({"action": "script.panic"}, id="script.panic"),
    pytest.param(
        {"action": "script.turn_on", "target": {"entity_id": "script.panic"}},
        id="script.turn_on",
    ),
    pytest.param(
        {
            "action": "scene.apply",
            "data": {"entities": {"lock.front_door": "unlocked"}},
        },
        id="scene.apply",
    ),
    pytest.param(
        {"action": "lock.unlock", "data": {"entity_id": "all"}}, id="entity_id-all"
    ),
    pytest.param(
        {"action": "lock.unlock", "target": {"entity_id": "all"}},
        id="target-entity_id-all",
    ),
    pytest.param({"action": "lock.unlock", "target": {"entity_id": "none"}}, id="none"),
    pytest.param(
        {"action": "homeassistant.turn_on", "target": {"area_id": "hall"}},
        id="homeassistant.turn_on-area",
    ),
]


def _relay_options(action: dict[str, Any]) -> dict[str, Any]:
    return {
        "value_template": "{{ true }}",
        "turn_on": [action],
        "turn_off": [
            {"action": "switch.turn_off", "target": {"entity_id": "switch.lamp"}}
        ],
    }


@pytest.mark.parametrize("action", UNLOCKING_ACTIONS)
async def test_a_template_switch_whose_action_cannot_be_read_unlocks_nothing(
    hass: HomeAssistant, house: AppManager, member_ws: Client, action: dict[str, Any]
) -> None:
    await _template(hass, "switch", "Relay", **_relay_options(action))
    await _relay_is_refused_and_the_lock_stays_locked(hass, house, member_ws)


async def test_a_template_switch_that_names_a_lock_only_as_a_mapping_key_is_linked(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    action = {
        "action": "light.turn_on",
        "target": {"entity_id": "light.kitchen"},
        "data": {"extra": {"lock.front_door": "unlocked"}},
    }
    await _template(hass, "switch", "Relay", **_relay_options(action))
    await _relay_is_refused_and_the_lock_stays_locked(hass, house, member_ws)


async def test_a_template_switch_that_triggers_an_automation_is_sensitive(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    assert await async_setup_component(
        hass,
        "automation",
        {
            "automation": [
                {
                    "alias": "Porch",
                    "trigger": {"platform": "event", "event_type": "never"},
                    "action": [
                        {
                            "action": "lock.unlock",
                            "target": {"entity_id": "lock.front_door"},
                        }
                    ],
                }
            ]
        },
    )
    await hass.async_block_till_done()
    action = {
        "action": "automation.trigger",
        "target": {"entity_id": "automation.porch"},
    }
    await _template(hass, "switch", "Relay", **_relay_options(action))
    await _relay_is_refused_and_the_lock_stays_locked(hass, house, member_ws)


async def test_a_template_switch_that_names_a_script_is_sensitive_unless_the_app_owns_it(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    action = {"action": "switch.turn_on", "target": {"entity_id": "switch.lamp"}}
    entry = MockConfigEntry(
        domain="template",
        options={
            "template_type": "switch",
            "name": "Relay",
            "value_template": "{{ is_state('script.ab_kitchen_run', 'on') }}",
            "turn_on": [action],
            "turn_off": [{**action, "action": "switch.turn_off"}],
        },
    )
    entry.add_to_hass(hass)
    assert await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()
    seed(house, reads=["switch.*"], calls=["switch.turn_on"])
    reply = await call(
        member_ws, "switch", "turn_on", target={"entity_id": "switch.relay"}
    )
    assert code_of(reply) == "not_granted", reply
    seed(
        house,
        reads=["switch.*"],
        calls=["switch.turn_on"],
        owns=["script.ab_kitchen_run"],
        owned=[marked(hass, OWNED_RUN)],
    )
    reply = await call(
        member_ws, "switch", "turn_on", target={"entity_id": "switch.relay"}
    )
    assert reply["success"], reply


async def test_a_template_switch_over_a_plain_light_stays_plain(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    action = {"action": "light.turn_on", "target": {"entity_id": "light.kitchen"}}
    await _template(
        hass,
        "switch",
        "Relay",
        value_template="{{ true }}",
        turn_on=[action],
        turn_off=[{**action, "action": "light.turn_off"}],
    )
    seed(house, reads=["switch.*"], calls=["switch.turn_on"])
    reply = await call(
        member_ws, "switch", "turn_on", target={"entity_id": "switch.relay"}
    )
    assert reply["success"], reply


async def test_a_ui_group_that_holds_a_switch_on_a_lock_device_is_sensitive(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    await _share_device(hass, "switch.strike", "lock.front_door")
    group = MockConfigEntry(
        domain="group",
        title="Everything",
        options={
            "group_type": "switch",
            "name": "Everything",
            "entities": ["switch.lamp", "switch.strike"],
            "hide_members": False,
            "all": False,
        },
    )
    group.add_to_hass(hass)
    assert await hass.config_entries.async_setup(group.entry_id)
    await hass.async_block_till_done()
    assert hass.states.get("switch.everything") is not None
    reads = ["switch.everything", "switch.lamp", "switch.strike"]
    seed(house, reads=reads, calls=["switch.turn_on"])
    reply = await call(
        member_ws, "switch", "turn_on", target={"entity_id": "switch.everything"}
    )
    assert code_of(reply) == "not_granted"
    await hass.async_block_till_done()
    assert state(hass, "switch.strike") == "off"
    lamp = await call(
        member_ws, "switch", "turn_on", target={"entity_id": "switch.lamp"}
    )
    assert lamp["success"], lamp
    manifest = {"access": {"reads": reads, "calls": ["switch.turn_on"]}}
    assert await house._manifest_errors(APP, manifest) == [
        "`switch.everything` is sensitive: list it in access.sensitive",
        "`switch.strike` is sensitive: list it in access.sensitive",
    ]


async def test_an_owned_script_runs_without_a_grant(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(
        house,
        owns=["script.ab_kitchen_run"],
        owned=[marked(hass, OWNED_RUN)],
        calls=["script.turn_on", "input_boolean.turn_on"],
        reads=["input_boolean.flag"],
    )
    # Publish judges an owned configuration before it may run; seeding skips publish.
    await house.async_judge_owned()
    reply = await call(
        member_ws, "script", "turn_on", target={"entity_id": "script.ab_kitchen_run"}
    )
    assert reply["success"], reply
    await hass.async_block_till_done()
    assert state(hass, "input_boolean.flag") == "on"


async def test_an_owned_record_whose_mark_is_not_the_entrys_owns_nothing(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    # The script made again under the same id has a new mark, so the record of the
    # one the broker made no longer owns it; and a record without a mark owns nothing.
    for owned in ({**OWNED_RUN, "instance": "0" * 32}, OWNED_RUN):
        seed(
            house,
            owns=["script.ab_kitchen_run"],
            owned=[owned],
            calls=["script.turn_on", "input_boolean.turn_on"],
            reads=["input_boolean.flag"],
        )
        reply = await call(
            member_ws,
            "script",
            "turn_on",
            target={"entity_id": "script.ab_kitchen_run"},
        )
        # Not the app's, so neither in its reads nor its owns.
        assert code_of(reply) == "outside_manifest", (owned, reply)
    await hass.async_block_till_done()
    assert state(hass, "input_boolean.flag") == "off"


async def test_an_object_field_goes_to_home_assistant_which_judges_it(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["light.*"], calls=["light.turn_on"])
    target = {"entity_id": "light.kitchen"}
    refused = await call(
        member_ws, "light", "turn_on", target=target, data={"xy_color": [3.0, 3.0]}
    )
    assert code_of(refused) == "service_validation_error"
    await hass.async_block_till_done()
    assert state(hass, "light.kitchen") == "off"
    plain = await call(
        member_ws, "light", "turn_on", target=target, data={"xy_color": [0.3, 0.3]}
    )
    assert plain["success"], plain
    await hass.async_block_till_done()
    assert state(hass, "light.kitchen") == "on"


# ---- A3: groups are expanded before coverage and sensitivity


async def test_a_cover_group_is_checked_by_its_members_not_its_own_class(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    group = hass.states.get("cover.all_doors")
    assert group is not None
    assert "cover.garage_door" in group.attributes["entity_id"]
    seed(house, reads=["cover.all_doors"], calls=["cover.open_cover"])
    outside = await call(
        member_ws, "cover", "open_cover", target={"entity_id": "cover.all_doors"}
    )
    assert code_of(outside) == "outside_manifest"
    seed(house, reads=["cover.*"], calls=["cover.open_cover"])
    ungranted = await call(
        member_ws, "cover", "open_cover", target={"entity_id": "cover.all_doors"}
    )
    assert code_of(ungranted) == "not_granted"
    assert state(hass, "cover.garage_door") == "closed"


async def test_a_granted_cover_read_opens_the_garage_through_the_group(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(
        house,
        reads=["cover.*"],
        calls=["cover.open_cover"],
        sensitive=["cover.*"],
        grants=["cover.*"],
    )
    reply = await call(
        member_ws, "cover", "open_cover", target={"entity_id": "cover.all_doors"}
    )
    assert reply["success"]
    await hass.async_block_till_done()
    assert state(hass, "cover.garage_door") == "open"


async def test_a_blind_is_opened_without_a_grant_and_the_garage_is_not(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["cover.*"], calls=["cover.open_cover"])
    blind = await call(
        member_ws, "cover", "open_cover", target={"entity_id": "cover.bedroom_blind"}
    )
    assert blind["success"]
    assert state(hass, "cover.bedroom_blind") == "open"
    garage = await call(
        member_ws, "cover", "open_cover", target={"entity_id": "cover.garage_door"}
    )
    assert code_of(garage) == "not_granted"
    assert state(hass, "cover.garage_door") == "closed"


# ---- the sensitive domains, against core's own services


async def test_a_lock_needs_its_grant(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["lock.front_door"], calls=["lock.unlock"])
    reply = await call(
        member_ws, "lock", "unlock", target={"entity_id": "lock.front_door"}
    )
    assert code_of(reply) == "not_granted"
    assert state(hass, "lock.front_door") == "locked"
    seed(
        house,
        reads=["lock.front_door"],
        calls=["lock.unlock"],
        sensitive=["lock.front_door"],
        grants=["lock.front_door"],
    )
    reply = await call(
        member_ws, "lock", "unlock", target={"entity_id": "lock.front_door"}
    )
    assert reply["success"]
    assert state(hass, "lock.front_door") == "unlocked"


async def test_an_alarm_panel_needs_its_grant(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    kwargs = {
        "reads": ["alarm_control_panel.home_alarm"],
        "calls": ["alarm_control_panel.alarm_disarm"],
    }
    seed(house, **kwargs)
    reply = await call(
        member_ws,
        "alarm_control_panel",
        "alarm_disarm",
        target={"entity_id": "alarm_control_panel.home_alarm"},
    )
    assert code_of(reply) == "not_granted"
    assert state(hass, "alarm_control_panel.home_alarm") == "armed_away"
    seed(
        house,
        **kwargs,
        sensitive=["alarm_control_panel.home_alarm"],
        grants=["alarm_control_panel.home_alarm"],
    )
    reply = await call(
        member_ws,
        "alarm_control_panel",
        "alarm_disarm",
        target={"entity_id": "alarm_control_panel.home_alarm"},
    )
    assert reply["success"]
    assert state(hass, "alarm_control_panel.home_alarm") == "disarmed"


async def test_a_camera_needs_its_grant(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    # Core's camera component needs libraries this environment does not carry, so a
    # recorder stands in for the service and its description.
    seed(house, reads=["camera.porch"], calls=["camera.turn_off"])
    hass.states.async_set("camera.porch", "idle")
    calls = async_mock_service(hass, "camera", "turn_off")
    described = {"camera": {"turn_off": target_of("camera")}}
    with patch(
        "custom_components.app_builder.descriptions.async_get_all_descriptions",
        AsyncMock(return_value=described),
    ):
        reply = await call(
            member_ws, "camera", "turn_off", target={"entity_id": "camera.porch"}
        )
        assert code_of(reply) == "not_granted"
        assert calls == []
        seed(
            house,
            reads=["camera.porch"],
            calls=["camera.turn_off"],
            sensitive=["camera.porch"],
            grants=["camera.porch"],
        )
        assert (
            await call(
                member_ws, "camera", "turn_off", target={"entity_id": "camera.porch"}
            )
        )["success"]
    assert len(calls) == 1


async def test_a_restart_is_not_run_without_its_grant(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    # The real service would restart the test's Home Assistant, so a recorder replaces it.
    calls = async_mock_service(hass, "homeassistant", "restart")
    seed(house, calls=["homeassistant.restart"])
    assert code_of(await call(member_ws, "homeassistant", "restart")) == "not_granted"
    assert calls == []
    seed(
        house,
        calls=["homeassistant.restart"],
        sensitive=["homeassistant.restart"],
        grants=["homeassistant.restart"],
    )
    assert (await call(member_ws, "homeassistant", "restart"))["success"]
    assert len(calls) == 1


# ---- device, area and label targets resolve before the check


async def test_an_area_resolves_to_its_entities_before_the_check(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    from homeassistant.helpers import area_registry as ar

    area = ar.async_get(hass).async_create("Hall")
    registry = er.async_get(hass)
    registry.async_update_entity("light.kitchen", area_id=area.id)
    registry.async_update_entity("input_boolean.flag", area_id=area.id)
    # The generic service skips a domain without turn_off, so the lock is not acted on.
    registry.async_update_entity("lock.front_door", area_id=area.id)
    seed(house, reads=["light.*"], calls=["homeassistant.turn_off"])
    reply = await call(
        member_ws, "homeassistant", "turn_off", target={"area_id": area.id}
    )
    assert code_of(reply) == "outside_manifest"
    registry.async_update_entity("input_boolean.flag", area_id=None)
    ok = await call(member_ws, "homeassistant", "turn_off", target={"area_id": area.id})
    assert ok["success"]


# ---- one exception boundary


async def test_a_defect_in_a_command_is_one_logged_error_and_a_section_four_code(
    house: AppManager,
    member_ws: Client,
    caplog: pytest.LogCaptureFixture,
) -> None:
    seed(house, reads=["light.*"], calls=["light.turn_on"])
    with (
        caplog.at_level(logging.ERROR),
        patch(
            "custom_components.app_builder.websocket.check_call",
            side_effect=TypeError("boom"),
        ),
    ):
        reply = await call(
            member_ws, "light", "turn_on", target={"entity_id": "light.kitchen"}
        )
    assert code_of(reply) == "home_assistant_error"
    assert reply["error"]["message"] == "the request could not be handled"
    logged = [r for r in caplog.records if r.name.endswith("websocket")]
    assert len(logged) == 1
    assert logged[0].exc_info is not None
    assert house.activity(APP, 1)[0]["code"] == "home_assistant_error"


async def test_a_refusal_is_not_logged_as_a_defect(
    house: AppManager, member_ws: Client, caplog: pytest.LogCaptureFixture
) -> None:
    seed(house, reads=["light.*"], calls=["light.turn_on"])
    with caplog.at_level(logging.ERROR):
        await call(member_ws, "light", "turn_on", target={"entity_id": [["light.a"]]})
    assert [r for r in caplog.records if r.name.endswith("websocket")] == []


# ---- A8: rate limits on every app command, and a subscription cap


@pytest.mark.parametrize(
    ("type_", "extra", "limit"),
    [
        ("app_builder/app/page", {}, 30),
        ("app_builder/app/session", {}, 30),
        ("app_builder/app/states", {}, 60),
        ("app_builder/app/store/get", {"what": "notes"}, 20),
    ],
)
async def test_every_app_command_has_a_rate_limit(
    house: AppManager, member_ws: Client, type_: str, extra: dict[str, Any], limit: int
) -> None:
    seed(house, stores=[{"what": "notes", "scope": "shared"}])
    house.limiter = RateLimiter(clock=lambda: 0.0)
    for _ in range(limit):
        assert (await ask(member_ws, type_, app_id=APP, **extra))["success"]
    assert code_of(await ask(member_ws, type_, app_id=APP, **extra)) == "rate_limited"


async def test_the_limits_are_kept_per_user(
    house: AppManager, member_ws: Client, reader_house_ws: Client
) -> None:
    seed(house)
    house.limiter = RateLimiter(clock=lambda: 0.0)
    for _ in range(30):
        await ask(member_ws, "app_builder/app/page", app_id=APP)
    assert (
        code_of(await ask(member_ws, "app_builder/app/page", app_id=APP))
        == "rate_limited"
    )
    assert (await ask(reader_house_ws, "app_builder/app/page", app_id=APP))["success"]


async def test_the_limits_are_kept_per_app(
    house: AppManager, member_ws: Client
) -> None:
    seed(house)
    house.apps["other"] = record("other")
    house._pages["other"] = page()
    house.limiter = RateLimiter(clock=lambda: 0.0)
    for _ in range(30):
        await ask(member_ws, "app_builder/app/page", app_id=APP)
    assert (await ask(member_ws, "app_builder/app/page", app_id="other"))["success"]


async def test_a_connection_holds_a_bounded_number_of_subscriptions(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    seed(house, reads=["light.*"])
    house.limiter = RateLimiter(clock=lambda: 0.0)
    listeners = hass.bus.async_listeners().get("state_changed", 0)
    for _ in range(20):
        assert (await ask(member_ws, "app_builder/app/subscribe", app_id=APP))[
            "success"
        ]
    over = await ask(member_ws, "app_builder/app/subscribe", app_id=APP)
    assert code_of(over) == "rate_limited"
    assert hass.bus.async_listeners().get("state_changed", 0) == listeners + 20
