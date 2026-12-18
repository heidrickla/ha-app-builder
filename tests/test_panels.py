"""Panels, the named-user sidebar entries, the repair that retries them, and unload."""

import re
from http import HTTPStatus
from pathlib import Path
from typing import Any
from unittest.mock import patch

from homeassistant.components.frontend.storage import async_user_store
from homeassistant.components.repairs import DOMAIN as REPAIRS_DOMAIN
from homeassistant.core import HomeAssistant
from homeassistant.helpers import issue_registry as ir
from homeassistant.setup import async_setup_component
from pytest_homeassistant_custom_component.common import MockConfigEntry, MockUser
from pytest_homeassistant_custom_component.typing import ClientSessionGenerator

from custom_components.app_builder.const import DOMAIN
from custom_components.app_builder.manager import (
    AppManager,
    _with_panel,
    _without_panel,
)

from .conftest import ask
from .helpers import record

PATH = "ab-kitchen"
BREAK = "homeassistant.components.frontend.storage.async_user_store"


async def sidebar(hass: HomeAssistant, user_id: str) -> Any:
    return (await async_user_store(hass, user_id)).data.get("sidebar")


async def set_access(
    client: Any, admin: MockUser, access: str, users: list[str], app: str = "kitchen"
) -> dict[str, Any]:
    return await ask(
        client,
        "app_builder/admin/set_access",
        app_id=app,
        access=access,
        users=users,
        acting_user_id=admin.id,
    )


def test_panel_order_helpers() -> None:
    added = _with_panel({"panelOrder": ["a"], "hiddenPanels": ["b"]}, "ab-x")
    assert added == {"panelOrder": ["a", "ab-x"], "hiddenPanels": ["b"]}
    assert _with_panel(None, "ab-x") == {"panelOrder": ["ab-x"]}
    assert _with_panel(added, "ab-x")["panelOrder"] == ["a", "ab-x"]
    assert _without_panel(added, "ab-x")["panelOrder"] == ["a"]
    assert _without_panel("odd", "ab-x") == {"panelOrder": []}


def test_a_panel_the_user_hid_stays_hidden() -> None:
    """The user's hidden panels are theirs: the builder never un-hides or lists one."""
    hidden = {"panelOrder": ["a"], "hiddenPanels": ["ab-x", "b"]}
    assert _with_panel(hidden, "ab-x") == hidden


async def test_named_users_get_the_panel_in_their_sidebar_unless_they_hid_it(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    hass_read_only_user: MockUser,
    admin_ws: Any,
    manager: AppManager,
) -> None:
    manager.apps["kitchen"] = record("kitchen")
    chose = {"panelOrder": ["lovelace"], "hiddenPanels": [PATH]}
    store = await async_user_store(hass, hass_read_only_user.id)
    await store.async_set_item("sidebar", chose)
    mine = await async_user_store(hass, hass_admin_user.id)
    await mine.async_set_item("sidebar", {"panelOrder": ["lovelace"]})

    users = [hass_read_only_user.id, hass_admin_user.id]
    reply = await set_access(admin_ws, hass_admin_user, "users", users)
    assert reply["success"]
    assert await sidebar(hass, hass_read_only_user.id) == chose
    assert await sidebar(hass, hass_admin_user.id) == {"panelOrder": ["lovelace", PATH]}
    assert ir.async_get(hass).async_get_issue(DOMAIN, "sidebar_write_failed") is None
    # The repair's retry writes every listed user's sidebar again, under the same rule.
    assert await manager.async_retry_sidebar()
    assert await sidebar(hass, hass_read_only_user.id) == chose


async def test_a_user_taken_off_the_list_loses_the_entry(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    hass_read_only_user: MockUser,
    admin_ws: Any,
    manager: AppManager,
) -> None:
    manager.apps["kitchen"] = record("kitchen")
    await set_access(admin_ws, hass_admin_user, "users", [hass_read_only_user.id])
    await set_access(admin_ws, hass_admin_user, "users", [])
    assert (await sidebar(hass, hass_read_only_user.id))["panelOrder"] == []


async def test_leaving_the_users_mode_removes_the_entries(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    hass_read_only_user: MockUser,
    admin_ws: Any,
    manager: AppManager,
) -> None:
    manager.apps["kitchen"] = record("kitchen")
    await set_access(admin_ws, hass_admin_user, "users", [hass_read_only_user.id])
    await set_access(admin_ws, hass_admin_user, "everyone", [])
    assert (await sidebar(hass, hass_read_only_user.id))["panelOrder"] == []


async def test_a_user_who_never_had_a_sidebar_is_left_alone(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    hass_read_only_user: MockUser,
    admin_ws: Any,
    manager: AppManager,
) -> None:
    manager.apps["kitchen"] = record(
        "kitchen", access="users", users=[hass_read_only_user.id]
    )
    await set_access(admin_ws, hass_admin_user, "everyone", [])
    assert await sidebar(hass, hass_read_only_user.id) is None


async def test_unpublish_removes_the_entries_of_named_users(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    hass_read_only_user: MockUser,
    admin_ws: Any,
    manager: AppManager,
) -> None:
    manager.apps["kitchen"] = record("kitchen")
    await set_access(admin_ws, hass_admin_user, "users", [hass_read_only_user.id])
    reply = await ask(
        admin_ws,
        "app_builder/admin/unpublish",
        app_id="kitchen",
        acting_user_id=hass_admin_user.id,
    )
    assert reply["success"]
    assert (await sidebar(hass, hass_read_only_user.id))["panelOrder"] == []


async def test_a_failed_sidebar_write_raises_an_issue_and_keeps_the_app(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    hass_read_only_user: MockUser,
    admin_ws: Any,
    manager: AppManager,
) -> None:
    manager.apps["kitchen"] = record("kitchen")
    with patch(BREAK, side_effect=OSError("disk")):
        reply = await set_access(
            admin_ws, hass_admin_user, "users", [hass_read_only_user.id]
        )
    assert reply["success"]
    assert manager.apps["kitchen"]["access"] == "users"
    issue = ir.async_get(hass).async_get_issue(DOMAIN, "sidebar_write_failed")
    assert issue is not None
    assert issue.is_fixable
    assert issue.translation_placeholders == {"app": "Kitchen"}


async def test_a_good_write_clears_the_issue(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    hass_read_only_user: MockUser,
    admin_ws: Any,
    manager: AppManager,
) -> None:
    manager.apps["kitchen"] = record("kitchen")
    with patch(BREAK, side_effect=OSError("disk")):
        await set_access(admin_ws, hass_admin_user, "users", [hass_read_only_user.id])
    await set_access(admin_ws, hass_admin_user, "users", [hass_read_only_user.id])
    assert ir.async_get(hass).async_get_issue(DOMAIN, "sidebar_write_failed") is None


async def test_unpublish_drops_one_failure_and_keeps_the_others(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    hass_read_only_user: MockUser,
    admin_ws: Any,
    manager: AppManager,
) -> None:
    manager.apps["kitchen"] = record("kitchen")
    manager.apps["garage"] = record("garage", name="Garage")
    users = [hass_read_only_user.id]
    with patch(BREAK, side_effect=OSError("disk")):
        await set_access(admin_ws, hass_admin_user, "users", users)
        await set_access(admin_ws, hass_admin_user, "users", users, app="garage")
        issue = ir.async_get(hass).async_get_issue(DOMAIN, "sidebar_write_failed")
        assert issue is not None
        assert issue.translation_placeholders == {"app": "Garage, Kitchen"}
        await ask(
            admin_ws,
            "app_builder/admin/unpublish",
            app_id="kitchen",
            acting_user_id=hass_admin_user.id,
        )
    issue = ir.async_get(hass).async_get_issue(DOMAIN, "sidebar_write_failed")
    assert issue is not None
    assert issue.translation_placeholders == {"app": "Garage"}


async def _fix(
    client: Any, body: dict[str, Any] | None = None, flow: str | None = None
) -> Any:
    if flow is None:
        response = await client.post(
            "/api/repairs/issues/fix",
            json={"handler": DOMAIN, "issue_id": "sidebar_write_failed"},
        )
    else:
        response = await client.post(f"/api/repairs/issues/fix/{flow}", json=body or {})
    assert response.status == HTTPStatus.OK
    return await response.json()


async def test_the_repair_retries_the_write_and_clears_the_issue(
    hass: HomeAssistant,
    hass_client: ClientSessionGenerator,
    hass_admin_user: MockUser,
    hass_read_only_user: MockUser,
    admin_ws: Any,
    manager: AppManager,
) -> None:
    assert await async_setup_component(hass, REPAIRS_DOMAIN, {})
    manager.apps["kitchen"] = record("kitchen")
    with patch(BREAK, side_effect=OSError("disk")):
        await set_access(admin_ws, hass_admin_user, "users", [hass_read_only_user.id])
    client = await hass_client()

    step = await _fix(client)
    assert step["type"] == "form"
    assert step["step_id"] == "confirm"
    assert step["description_placeholders"] == {
        "app": "Kitchen",
        "builder": "/abc123_app_builder",
    }

    with patch(BREAK, side_effect=OSError("disk")):
        refused = await _fix(client, {}, step["flow_id"])
    assert refused["type"] == "abort"
    assert refused["reason"] == "still_failing"
    assert (
        ir.async_get(hass).async_get_issue(DOMAIN, "sidebar_write_failed") is not None
    )

    step = await _fix(client)
    done = await _fix(client, {}, step["flow_id"])
    assert done["type"] == "create_entry"
    assert ir.async_get(hass).async_get_issue(DOMAIN, "sidebar_write_failed") is None
    assert (await sidebar(hass, hass_read_only_user.id))["panelOrder"] == [PATH]


async def test_retry_skips_apps_open_to_everyone(
    hass: HomeAssistant, manager: AppManager
) -> None:
    manager.apps["kitchen"] = record("kitchen")
    assert await manager.async_retry_sidebar()


async def test_unload_removes_the_panels_and_keeps_the_records(
    hass: HomeAssistant, entry: MockConfigEntry, manager: AppManager
) -> None:
    manager.apps["kitchen"] = record("kitchen")
    manager._register_panel(manager.apps["kitchen"])
    assert PATH in hass.data["frontend_panels"]
    assert await hass.config_entries.async_unload(entry.entry_id)
    assert PATH not in hass.data["frontend_panels"]
    assert await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()


async def test_the_script_is_served_from_the_static_path(
    hass: HomeAssistant, hass_client: ClientSessionGenerator, manager: AppManager
) -> None:
    client = await hass_client()
    response = await client.get("/app_builder_static/panel.js")
    assert response.status == HTTPStatus.OK
    assert "app-builder-panel" in await response.text()


def test_the_panel_fills_the_window_whatever_its_parent_height() -> None:
    # ha-panel-custom has no height, so a host at 100% shrank the app's frame to 150 px (live, 2026-12-03).
    script = (
        Path(__file__).parent.parent / "custom_components/app_builder/frontend/panel.js"
    ).read_text()
    host = re.search(r":host \{([^}]*)\}", script)
    assert host is not None
    assert "height: 100dvh" in host.group(1)
    assert "height: 100%" not in host.group(1)
