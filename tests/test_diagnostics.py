"""Diagnostics redaction."""

from typing import Any

from homeassistant.components.diagnostics import REDACTED
from homeassistant.core import HomeAssistant
from pytest_homeassistant_custom_component.common import MockConfigEntry

from custom_components.app_builder.const import (
    CONF_BUILDER_URL,
    INTEGRATION_VERSION,
    STORAGE_KEY,
)
from custom_components.app_builder.diagnostics import (
    async_get_config_entry_diagnostics,
)


async def test_diagnostics_redact_links_and_people(
    hass: HomeAssistant, hass_storage: dict[str, Any], entry: MockConfigEntry
) -> None:
    hass_storage[STORAGE_KEY] = {
        "version": 1,
        "key": STORAGE_KEY,
        "data": {
            "apps": {
                "kitchen": {
                    "app_id": "kitchen",
                    "name": "Kitchen",
                    "icon": "mdi:chef-hat",
                    "version": 1,
                    "manifest": {"access": {}},
                    "access": "users",
                    "users": ["u-alex"],
                    "owned": [],
                    "url_path": "ab-kitchen",
                    "sha256": "0" * 64,
                    "published_at": "2026-10-26T00:00:00+00:00",
                    "published_by": "u-sam",
                    "grants": [{"item": "camera.porch", "by": "u-sam", "at": "now"}],
                }
            }
        },
    }
    entry.add_to_hass(hass)
    await hass.config_entries.async_setup(entry.entry_id)

    result = await async_get_config_entry_diagnostics(hass, entry)

    assert result["version"] == INTEGRATION_VERSION
    assert result["entry"]["data"][CONF_BUILDER_URL] == REDACTED
    app = result["apps"]["kitchen"]
    assert app["name"] == "Kitchen"
    assert app["users"] == REDACTED
    assert app["published_by"] == REDACTED
    assert app["grants"][0]["by"] == REDACTED
    assert app["grants"][0]["item"] == "camera.porch"
    text = str(result)
    assert "u-alex" not in text
    assert "u-sam" not in text
    assert "abc123_app_builder" not in text
