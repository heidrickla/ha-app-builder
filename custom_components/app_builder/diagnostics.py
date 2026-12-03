"""Diagnostics for the App Builder integration."""

from __future__ import annotations

from typing import Any

from homeassistant.components.diagnostics import async_redact_data
from homeassistant.config_entries import ConfigEntryState
from homeassistant.core import HomeAssistant

from . import AppBuilderConfigEntry
from .const import CONF_BUILDER_URL, INTEGRATION_VERSION

# The builder URL can carry an internal host; user ids name people.
TO_REDACT = {
    CONF_BUILDER_URL,
    "users",
    "published_by",
    "acting_user_id",
    "user_id",
    "by",
}


async def async_get_config_entry_diagnostics(
    hass: HomeAssistant, entry: AppBuilderConfigEntry
) -> dict[str, Any]:
    """Return the entry and the published app records with names redacted.

    An entry that is not loaded holds no records in memory, so it reports none.
    """
    loaded = entry.state is ConfigEntryState.LOADED
    return {
        "version": INTEGRATION_VERSION,
        "entry": async_redact_data(entry.as_dict(), TO_REDACT),
        "loaded": loaded,
        "apps": (
            async_redact_data(entry.runtime_data.store.apps, TO_REDACT)
            if loaded
            else {}
        ),
    }
