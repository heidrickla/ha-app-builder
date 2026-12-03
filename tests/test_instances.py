"""The mark the integration gives each registry entry an app can own (`instances.py`), measured
on the pinned Home Assistant: present whenever the entry is, replaced when Home Assistant
restores a deleted entry under the same id, and kept across a helper's update. The add-on's
HA broker makes each helper under a name no one else has and gives it its configuration after,
so every helper domain an app owns must take that create and that update."""

from __future__ import annotations

from typing import Any

import pytest
from homeassistant.core import Event, HomeAssistant, callback
from homeassistant.helpers import entity_registry as er
from homeassistant.setup import async_setup_component
from pytest_homeassistant_custom_component.typing import WebSocketGenerator

from custom_components.app_builder.instances import (
    OWNABLE,
    async_track_instances,
    instance_of,
)
from custom_components.app_builder.manager import AppManager

# Each helper domain the add-on's `HelperDomain` lists, with the least configuration its
# create takes besides the name.
HELPERS: dict[str, dict[str, Any]] = {
    "input_boolean": {},
    "input_button": {},
    "input_number": {"min": 0, "max": 10},
    "input_text": {},
    "input_select": {"options": ["a", "b"]},
    "input_datetime": {"has_date": True, "has_time": True},
    "counter": {},
    "timer": {"duration": "0:05:00"},
    "schedule": {},
}


def test_the_helpers_are_the_add_ons_and_every_ownable_domain() -> None:
    assert set(HELPERS) | {"automation", "script"} == OWNABLE


async def ask(ws: Any, n: int, message: dict[str, Any]) -> dict[str, Any]:
    await ws.send_json({"id": n, **message})
    reply: dict[str, Any] = await ws.receive_json()
    assert reply["success"], reply
    return reply


@pytest.mark.parametrize("domain", sorted(HELPERS))
async def test_a_helper_made_under_a_unique_name_takes_its_configuration_after(
    hass: HomeAssistant,
    manager: AppManager,
    hass_ws_client: WebSocketGenerator,
    domain: str,
) -> None:
    assert await async_setup_component(hass, domain, {})
    registry = er.async_get(hass)
    unmarked: list[str] = []

    # Registered after the integration's listener: what any other reader could see first.
    @callback
    def seen(event: Event[er.EventEntityRegistryUpdatedData]) -> None:
        if event.data["action"] == "create":
            entry = registry.async_get(event.data["entity_id"])
            if instance_of(entry) is None:
                unmarked.append(event.data["entity_id"])

    hass.bus.async_listen(er.EVENT_ENTITY_REGISTRY_UPDATED, seen)
    ws = await hass_ws_client(hass)
    extra = HELPERS[domain]
    temporary = "App Builder 0123456789abcdef0123456789abcdef"
    made = await ask(ws, 1, {"type": f"{domain}/create", "name": temporary, **extra})
    item_id = made["result"]["id"]
    await hass.async_block_till_done()
    entity_id = registry.async_get_entity_id(domain, domain, item_id)
    assert entity_id is not None
    first = registry.async_get(entity_id)
    mark = instance_of(first)
    assert mark is not None
    assert unmarked == [], "an entry was seen without its mark"
    # The configuration it was made for, name included, as an update of the same item.
    updated = await ask(
        ws,
        2,
        {
            "type": f"{domain}/update",
            f"{domain}_id": item_id,
            "name": "Door wait",
            **extra,
        },
    )
    assert updated["result"]["id"] == item_id
    assert updated["result"]["name"] == "Door wait"
    await hass.async_block_till_done()
    assert instance_of(registry.async_get(entity_id)) == mark
    # Deleted and made again under the same name: Home Assistant gives back the entry's id,
    # and the mark is new.
    await ask(ws, 3, {"type": f"{domain}/delete", f"{domain}_id": item_id})
    await hass.async_block_till_done()
    again = await ask(ws, 4, {"type": f"{domain}/create", "name": temporary, **extra})
    assert again["result"]["id"] == item_id
    await hass.async_block_till_done()
    second = registry.async_get(entity_id)
    assert second is not None and first is not None
    assert second.id == first.id, "the control: Home Assistant restored the entry"
    assert instance_of(second) not in (None, mark)


@pytest.mark.parametrize("domain", ["automation", "script"])
async def test_an_automation_or_script_entry_made_again_gets_a_new_mark(
    hass: HomeAssistant, manager: AppManager, domain: str
) -> None:
    registry = er.async_get(hass)
    entry = registry.async_get_or_create(domain, domain, "ab_door_night")
    mark = instance_of(registry.async_get(entry.entity_id))
    assert mark is not None
    registry.async_remove(entry.entity_id)
    again = registry.async_get_or_create(domain, domain, "ab_door_night")
    assert again.id == entry.id, "the control: Home Assistant restored the entry"
    assert instance_of(registry.async_get(again.entity_id)) not in (None, mark)


async def test_an_entry_there_before_the_integration_is_marked_once_and_others_never(
    hass: HomeAssistant,
) -> None:
    registry = er.async_get(hass)
    timer = registry.async_get_or_create("timer", "timer", "early")
    lock = registry.async_get_or_create("lock", "demo", "front")
    # A timer entity of another integration is not a helper an app can own.
    other = registry.async_get_or_create("timer", "demo", "late")
    unsub = async_track_instances(hass)
    mark = instance_of(registry.async_get(timer.entity_id))
    assert mark is not None
    assert instance_of(registry.async_get(lock.entity_id)) is None
    assert instance_of(registry.async_get(other.entity_id)) is None
    # A second sweep leaves a mark it finds.
    async_track_instances(hass)()
    assert instance_of(registry.async_get(timer.entity_id)) == mark
    unsub()
