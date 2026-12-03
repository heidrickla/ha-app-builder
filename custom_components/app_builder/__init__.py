"""App Builder: panels and enforcement for apps published by the builder add-on."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

import aiohttp
from homeassistant.components.http.server import StaticPathConfig
from homeassistant.config_entries import ConfigEntry
from homeassistant.const import EVENT_HOMEASSISTANT_CLOSE
from homeassistant.core import Event, HomeAssistant
from homeassistant.exceptions import ConfigEntryNotReady, HomeAssistantError
from homeassistant.helpers import config_validation as cv
from homeassistant.helpers.typing import ConfigType

from .const import CONF_BUILDER_URL, DOMAIN
from .fetch import create_session, default_resolver
from .gate import async_setup_gate
from .instances import async_track_instances
from .manager import PANEL_STATIC_URL, AppManager
from .store import AppStore
from .websocket import async_register_commands

CONFIG_SCHEMA = cv.config_entry_only_config_schema(DOMAIN)


@dataclass
class AppBuilderData:
    """What a loaded entry holds."""

    store: AppStore
    manager: AppManager
    session: aiohttp.ClientSession


type AppBuilderConfigEntry = ConfigEntry[AppBuilderData]


async def async_setup(hass: HomeAssistant, config: ConfigType) -> bool:
    """Register the websocket commands, the panel's script and the owned-run gate once.

    The commands answer `unknown_command` until an entry is loaded, and the gate holds
    every owned automation and script until an entry has judged it. The one action,
    `app_builder.call`, is registered as an admin service (`gate.py`). Every helper,
    automation and script entry is marked as it is made, for as long as Home Assistant runs,
    so what the add-on's broker made is told from a later item of the same id
    (`instances.py`).
    """
    async_track_instances(hass)
    async_register_commands(hass)
    async_setup_gate(hass)
    await hass.http.async_register_static_paths(
        [
            StaticPathConfig(
                PANEL_STATIC_URL, str(Path(__file__).parent / "frontend"), True
            )
        ]
    )
    return True


async def async_setup_entry(hass: HomeAssistant, entry: AppBuilderConfigEntry) -> bool:
    """Load the saved records and logs, then register the panels.

    Everything that can fail to read runs before the first panel, so a retry
    starts from nothing registered.
    """
    store = AppStore(hass)
    # Fetches carry no cookies between apps or users and reach public addresses only;
    # the session closes when the entry unloads or Home Assistant stops.
    system = default_resolver()
    session = create_session(hass, resolver=system)
    entry.async_on_unload(session.close)
    entry.async_on_unload(system.close)

    async def close_session(_event: Event) -> None:
        await session.close()

    entry.async_on_unload(
        hass.bus.async_listen_once(EVENT_HOMEASSISTANT_CLOSE, close_session)
    )
    manager = AppManager(hass, entry.data.get(CONF_BUILDER_URL), store, session)
    try:
        await store.async_load()
        await manager.async_load()
    except HomeAssistantError as err:
        raise ConfigEntryNotReady(
            translation_domain=DOMAIN, translation_key="store_unreadable"
        ) from err
    manager.async_start()
    entry.runtime_data = AppBuilderData(store=store, manager=manager, session=session)
    await manager.async_judge_owned()
    return True


async def async_unload_entry(hass: HomeAssistant, entry: AppBuilderConfigEntry) -> bool:
    """Close the subscriptions and remove the panels; the records stay."""
    await entry.runtime_data.manager.async_stop()
    return True
