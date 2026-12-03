"""This home's service descriptions, the one way the integration reads them."""

from __future__ import annotations

from typing import Any

from homeassistant.core import HomeAssistant
from homeassistant.helpers.service import async_get_all_descriptions


async def home_descriptions(
    hass: HomeAssistant,
) -> dict[str, dict[str, dict[str, Any]]]:
    """Every service as Home Assistant describes it, by domain then service, so a call, a
    publish and the catalogue read the same descriptions."""
    return await async_get_all_descriptions(hass)
