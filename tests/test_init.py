"""Setup, unload and the saved app records."""

from typing import Any
from unittest.mock import patch

import pytest
from homeassistant.config_entries import ConfigEntryState
from homeassistant.core import HomeAssistant
from homeassistant.exceptions import HomeAssistantError
from homeassistant.setup import async_setup_component
from pytest_homeassistant_custom_component.common import MockConfigEntry

from custom_components.app_builder import AppBuilderData
from custom_components.app_builder.const import DOMAIN, STORAGE_KEY
from custom_components.app_builder.store import AppStore

from .helpers import record


async def test_setup_loads_an_empty_store(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    entry.add_to_hass(hass)
    assert await hass.config_entries.async_setup(entry.entry_id)
    assert entry.state is ConfigEntryState.LOADED
    assert isinstance(entry.runtime_data, AppBuilderData)
    assert entry.runtime_data.store.apps == {}
    assert DOMAIN not in hass.data


async def test_setup_loads_saved_records(
    hass: HomeAssistant, hass_storage: dict[str, Any], entry: MockConfigEntry
) -> None:
    saved = record("garage", name="Garage")
    hass_storage[STORAGE_KEY] = {
        "version": 1,
        "key": STORAGE_KEY,
        "data": {"apps": {"garage": saved}},
    }
    entry.add_to_hass(hass)
    assert await hass.config_entries.async_setup(entry.entry_id)
    assert entry.runtime_data.store.apps == {"garage": saved}
    assert "ab-garage" in hass.data["frontend_panels"]


async def test_store_round_trips(
    hass: HomeAssistant, hass_storage: dict[str, Any]
) -> None:
    store = AppStore(hass)
    await store.async_load()
    store.apps["clock"] = {"name": "Clock", "version": 2}
    await store.async_save()
    assert hass_storage[STORAGE_KEY]["data"] == {
        "apps": {"clock": {"name": "Clock", "version": 2}}
    }
    reloaded = AppStore(hass)
    await reloaded.async_load()
    assert reloaded.apps == {"clock": {"name": "Clock", "version": 2}}


async def test_unreadable_store_retries_setup(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    entry.add_to_hass(hass)
    with patch(
        "custom_components.app_builder.store.AppStore.async_load",
        side_effect=HomeAssistantError("disk"),
    ):
        assert not await hass.config_entries.async_setup(entry.entry_id)
    assert entry.state is ConfigEntryState.SETUP_RETRY
    assert entry.reason is not None
    assert "could not be read" in entry.reason


async def test_unload_and_reload(hass: HomeAssistant, entry: MockConfigEntry) -> None:
    entry.add_to_hass(hass)
    await hass.config_entries.async_setup(entry.entry_id)
    assert await hass.config_entries.async_unload(entry.entry_id)
    assert entry.state is ConfigEntryState.NOT_LOADED
    assert await hass.config_entries.async_setup(entry.entry_id)
    assert entry.state is ConfigEntryState.LOADED


async def test_the_domain_sets_up_without_an_entry(hass: HomeAssistant) -> None:
    assert await async_setup_component(hass, DOMAIN, {})


@pytest.mark.parametrize("dependency", ["frontend", "http", "websocket_api"])
async def test_dependencies_are_loaded(
    hass: HomeAssistant, entry: MockConfigEntry, dependency: str
) -> None:
    entry.add_to_hass(hass)
    await hass.config_entries.async_setup(entry.entry_id)
    assert dependency in hass.config.components
