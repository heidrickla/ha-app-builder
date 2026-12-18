"""The mark the integration gives each registry entry the add-on's broker makes
(`instances.py`), measured on the pinned Home Assistant: present whenever the entry is,
replaced when Home Assistant restores a deleted entry under the same id, and kept across a
helper's update. The add-on's HA broker makes each helper under a name no one else has and
gives it its configuration after, so every helper domain an app owns must take that create and
that update. Every other entry is left as its owner made it, and a mark an earlier version put
on one is taken off at setup unless an app record holds it."""

from __future__ import annotations

from typing import Any

import pytest
from homeassistant.core import Event, HomeAssistant, callback
from homeassistant.helpers import entity_registry as er
from homeassistant.setup import async_setup_component
from pytest_homeassistant_custom_component.common import MockConfigEntry
from pytest_homeassistant_custom_component.test_util.aiohttp import AiohttpClientMocker
from pytest_homeassistant_custom_component.typing import WebSocketGenerator

from custom_components.app_builder.const import DOMAIN, STORAGE_KEY
from custom_components.app_builder.instances import (
    OWNABLE,
    async_clear_stray_marks,
    async_track_instances,
    instance_of,
)
from custom_components.app_builder.manager import AppManager

from .conftest import mocked_session
from .helpers import record

NONCE = "0123456789abcdef0123456789abcdef"
CONFIG_ID = f"ab_{NONCE}"
HELPER_ID = f"app_builder_{NONCE}"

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
    temporary = f"App Builder {NONCE}"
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
    entry = registry.async_get_or_create(domain, domain, CONFIG_ID)
    mark = instance_of(registry.async_get(entry.entity_id))
    assert mark is not None
    registry.async_remove(entry.entity_id)
    again = registry.async_get_or_create(domain, domain, CONFIG_ID)
    assert again.id == entry.id, "the control: Home Assistant restored the entry"
    assert instance_of(registry.async_get(again.entity_id)) not in (None, mark)


async def test_an_entry_there_before_the_integration_is_marked_once_and_others_never(
    hass: HomeAssistant,
) -> None:
    registry = er.async_get(hass)
    timer = registry.async_get_or_create("timer", "timer", HELPER_ID)
    lock = registry.async_get_or_create("lock", "demo", "front")
    # A timer entity of another integration is not a helper an app can own.
    other = registry.async_get_or_create("timer", "demo", HELPER_ID)
    # A person's own helper, whatever its id, is theirs.
    mine = registry.async_get_or_create("timer", "timer", "early")
    unsub = async_track_instances(hass)
    mark = instance_of(registry.async_get(timer.entity_id))
    assert mark is not None
    for untouched in (lock, other, mine):
        assert instance_of(registry.async_get(untouched.entity_id)) is None
    # A second sweep leaves a mark it finds.
    async_track_instances(hass)()
    assert instance_of(registry.async_get(timer.entity_id)) == mark
    unsub()


@pytest.mark.parametrize(
    ("domain", "unique_id"),
    [
        ("automation", "ab_lights"),
        ("script", "ab_lights"),
        ("automation", "1712345678901"),
        ("automation", f"ab_{NONCE.upper()}"),
        ("automation", HELPER_ID),
        ("input_boolean", CONFIG_ID),
        ("input_boolean", "door_wait"),
        ("input_boolean", "app_builder_door"),
    ],
)
async def test_a_persons_own_items_are_never_marked(
    hass: HomeAssistant, manager: AppManager, domain: str, unique_id: str
) -> None:
    """Only the ids the broker makes items under are marked; an `ab_` prefix is not one."""
    registry = er.async_get(hass)
    entry = registry.async_get_or_create(domain, domain, unique_id)
    assert instance_of(registry.async_get(entry.entity_id)) is None
    assert DOMAIN not in registry.async_get(entry.entity_id).options  # type: ignore[union-attr]


async def test_a_helper_a_person_makes_in_the_editor_is_never_marked(
    hass: HomeAssistant, manager: AppManager, hass_ws_client: WebSocketGenerator
) -> None:
    assert await async_setup_component(hass, "input_boolean", {})
    ws = await hass_ws_client(hass)
    made = await ask(ws, 1, {"type": "input_boolean/create", "name": "Door wait"})
    await hass.async_block_till_done()
    registry = er.async_get(hass)
    entity_id = registry.async_get_entity_id(
        "input_boolean", "input_boolean", made["result"]["id"]
    )
    assert entity_id is not None
    assert instance_of(registry.async_get(entity_id)) is None


def stray(
    registry: er.EntityRegistry, domain: str, unique_id: str, mark: str, **more: Any
) -> str:
    """An entry with a mark an earlier version wrote, and any other options it had."""
    entry = registry.async_get_or_create(domain, domain, unique_id)
    registry.async_update_entity_options(entry.entity_id, DOMAIN, {"instance": mark})
    for other, options in more.items():
        registry.async_update_entity_options(entry.entity_id, other, options)
    return entry.entity_id


async def test_marks_written_before_come_off_except_the_broker_made_and_recorded(
    hass: HomeAssistant,
) -> None:
    registry = er.async_get(hass)
    person = stray(registry, "automation", "1712345678901", "m1", cloud={"x": 1})
    recorded = stray(registry, "script", "ab_kitchen_run", "m2")
    made = stray(registry, "automation", CONFIG_ID, "m3")
    helper = stray(registry, "input_boolean", "door_wait", "m4")
    cleared = async_clear_stray_marks(hass, {"m2"})
    assert sorted(cleared) == sorted([person, helper])
    first = registry.async_get(person)
    assert first is not None
    assert DOMAIN not in first.options
    assert first.options["cloud"] == {"x": 1}
    assert instance_of(registry.async_get(helper)) is None
    assert instance_of(registry.async_get(recorded)) == "m2"
    assert instance_of(registry.async_get(made)) == "m3"
    assert async_clear_stray_marks(hass, {"m2"}) == []


async def test_setting_up_the_entry_takes_stray_marks_off(
    hass: HomeAssistant,
    hass_storage: dict[str, Any],
    entry: MockConfigEntry,
    catalogue: None,
    aioclient_mock: AiohttpClientMocker,
) -> None:
    """An existing install is left as its people made it from its first setup on, and keeps
    what its apps own."""
    registry = er.async_get(hass)
    person = stray(registry, "automation", "1712345678901", "m1")
    owned = stray(registry, "script", "ab_kitchen_run", "m2")
    saved = record(
        "kitchen",
        owns=[owned],
        owned=[
            {
                "entity_id": owned,
                "kind": "script",
                "unique_id": "ab_kitchen_run",
                "item_id": "ab_kitchen_run",
                "instance": "m2",
            }
        ],
    )
    hass_storage[STORAGE_KEY] = {
        "version": 1,
        "key": STORAGE_KEY,
        "data": {"apps": {"kitchen": saved}},
    }
    entry.add_to_hass(hass)
    with mocked_session(aioclient_mock):
        await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()
    assert instance_of(registry.async_get(person)) is None
    assert instance_of(registry.async_get(owned)) == "m2"
