"""Persistent records of published apps."""

from __future__ import annotations

from typing import Any, TypedDict

from homeassistant.core import HomeAssistant
from homeassistant.helpers.storage import Store

from .const import STORAGE_KEY, STORAGE_VERSION


class StoredApps(TypedDict):
    """The shape written to `.storage/app_builder.apps`."""

    apps: dict[str, dict[str, Any]]


class AppStore:
    """Published app records keyed by app id, saved through HA's Store."""

    def __init__(self, hass: HomeAssistant) -> None:
        """Bind the store; nothing is read until `async_load`."""
        self._store: Store[StoredApps] = Store(hass, STORAGE_VERSION, STORAGE_KEY)
        self.apps: dict[str, dict[str, Any]] = {}

    async def async_load(self) -> None:
        """Read the saved records; a missing file is an empty set."""
        data = await self._store.async_load()
        self.apps = dict(data["apps"]) if data else {}

    async def async_save(self) -> None:
        """Write the current records."""
        await self._store.async_save({"apps": self.apps})
