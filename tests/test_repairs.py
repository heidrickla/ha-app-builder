"""The repair issue helper and its fix flow."""

import json
from http import HTTPStatus
from pathlib import Path
from typing import Any

import pytest
from homeassistant.components.repairs import DOMAIN as REPAIRS_DOMAIN
from homeassistant.core import HomeAssistant
from homeassistant.helpers import issue_registry as ir
from homeassistant.setup import async_setup_component
from pytest_homeassistant_custom_component.common import MockConfigEntry
from pytest_homeassistant_custom_component.typing import ClientSessionGenerator

from custom_components.app_builder.const import CONF_BUILDER_URL, DOMAIN
from custom_components.app_builder.repairs import (
    async_create_builder_issue,
    async_delete_builder_issue,
)

ISSUE = "provider_signed_out"


def _raise(hass: HomeAssistant) -> None:
    async_create_builder_issue(
        hass,
        ISSUE,
        severity=ir.IssueSeverity.ERROR,
        placeholders={"provider": "Claude"},
    )


async def _start(client: Any, issue_id: str = ISSUE) -> dict[str, Any]:
    response = await client.post(
        "/api/repairs/issues/fix", json={"handler": DOMAIN, "issue_id": issue_id}
    )
    assert response.status == HTTPStatus.OK
    return dict(await response.json())


async def test_helper_creates_and_clears_a_fixable_issue(hass: HomeAssistant) -> None:
    _raise(hass)
    issue = ir.async_get(hass).async_get_issue(DOMAIN, ISSUE)
    assert issue is not None
    assert issue.is_fixable
    assert not issue.is_persistent
    assert issue.translation_key == ISSUE
    assert issue.translation_placeholders == {"provider": "Claude"}
    assert issue.severity is ir.IssueSeverity.ERROR

    async_delete_builder_issue(hass, ISSUE)
    assert ir.async_get(hass).async_get_issue(DOMAIN, ISSUE) is None


async def test_fix_flow_points_to_the_builder_and_clears_the_issue(
    hass: HomeAssistant,
    hass_client: ClientSessionGenerator,
    entry: MockConfigEntry,
) -> None:
    entry.add_to_hass(hass)
    assert await hass.config_entries.async_setup(entry.entry_id)
    assert await async_setup_component(hass, REPAIRS_DOMAIN, {})
    _raise(hass)
    client = await hass_client()

    step = await _start(client)
    assert step["type"] == "form"
    assert step["step_id"] == "confirm"
    assert step["description_placeholders"] == {
        "provider": "Claude",
        "builder": "/abc123_app_builder",
    }

    response = await client.post(f"/api/repairs/issues/fix/{step['flow_id']}", json={})
    assert response.status == HTTPStatus.OK
    assert (await response.json())["type"] == "create_entry"
    assert ir.async_get(hass).async_get_issue(DOMAIN, ISSUE) is None


async def test_fix_flow_without_a_link_names_the_add_on(
    hass: HomeAssistant, hass_client: ClientSessionGenerator
) -> None:
    MockConfigEntry(
        domain=DOMAIN, unique_id=DOMAIN, data={CONF_BUILDER_URL: None}
    ).add_to_hass(hass)
    assert await async_setup_component(hass, DOMAIN, {})
    assert await async_setup_component(hass, REPAIRS_DOMAIN, {})
    _raise(hass)
    step = await _start(await hass_client())
    assert step["description_placeholders"]["builder"] == "the App Builder add-on"


@pytest.mark.parametrize(
    "issue_id",
    [
        "provider_signed_out",
        "disk_full",
        "chromium_missing",
        "local_model_unqualified",
        "sidebar_write_failed",
    ],
)
def test_each_issue_has_translated_fix_texts(issue_id: str) -> None:
    """Every issue the builder can raise has a title and a fix description."""
    texts = json.loads(
        (
            Path(__file__).parent.parent
            / "custom_components/app_builder/translations/en.json"
        ).read_text(encoding="utf-8")
    )["issues"][issue_id]
    assert texts["title"]
    assert texts["fix_flow"]["step"]["confirm"]["description"]
