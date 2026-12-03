"""Writes across an unpublish, concurrent admin commands and the checks they depend on."""

import asyncio
import base64
from types import SimpleNamespace
from typing import Any

import pytest
from homeassistant.core import HomeAssistant
from pytest_homeassistant_custom_component.common import MockUser

from custom_components.app_builder.errors import AppError
from custom_components.app_builder.manager import AppManager
from custom_components.app_builder.websocket import _logged

from .helpers import page, record
from .test_admin import message


async def test_a_call_in_flight_across_unpublish_leaves_no_activity(
    hass: HomeAssistant, hass_read_only_user: MockUser, manager: AppManager
) -> None:
    manager.apps["clock"] = record("clock")
    release = asyncio.Event()

    async def slow() -> None:
        await release.wait()

    connection = SimpleNamespace(user=hass_read_only_user)
    task = hass.async_create_task(
        _logged(manager, manager.apps["clock"], connection, "call", "x.y", [], slow)  # type: ignore[arg-type]
    )
    await asyncio.sleep(0)
    await manager.async_unpublish("clock")
    release.set()
    await task
    assert "clock" not in manager._activity
    manager.apps["clock"] = record("clock")
    await manager._async_load_activity("clock")
    assert manager.activity("clock", 10) == []


async def test_a_refused_call_in_flight_across_unpublish_leaves_no_activity(
    hass: HomeAssistant, hass_read_only_user: MockUser, manager: AppManager
) -> None:
    manager.apps["clock"] = record("clock")
    release = asyncio.Event()

    async def slow() -> None:
        await release.wait()
        raise AppError("outside_manifest", "no")

    connection = SimpleNamespace(user=hass_read_only_user)
    task = hass.async_create_task(
        _logged(manager, manager.apps["clock"], connection, "call", "x.y", [], slow)  # type: ignore[arg-type]
    )
    await asyncio.sleep(0)
    await manager.async_unpublish("clock")
    release.set()
    with pytest.raises(AppError):
        await task
    assert "clock" not in manager._activity


async def test_a_value_write_that_began_before_an_unpublish_is_dropped(
    manager: AppManager,
) -> None:
    manager.apps["clock"] = record("clock")
    token = manager.token("clock")
    await manager.async_unpublish("clock")
    manager.apps["clock"] = record("clock")
    with pytest.raises(AppError) as raised:
        await manager.async_store_set("clock", "shared", "u", "n", 1, token)
    assert raised.value.code == "app_not_found"
    assert "clock" not in manager._values


async def test_values_that_finish_loading_after_an_unpublish_are_not_kept(
    hass: HomeAssistant, manager: AppManager
) -> None:
    release = asyncio.Event()

    class SlowStore:
        async def async_load(self) -> None:
            await release.wait()

        async def async_save(self, *args: Any) -> None:
            return None

        async def async_remove(self) -> None:
            return None

        def async_delay_save(self, *args: Any) -> None:
            return None

    manager._value_store = lambda app_id: SlowStore()  # type: ignore[method-assign,assignment,return-value]
    manager.apps["clock"] = record("clock")
    token = manager.token("clock")
    task = hass.async_create_task(
        manager.async_store_set("clock", "shared", "u", "n", 1, token)
    )
    await asyncio.sleep(0)
    await manager.async_unpublish("clock")
    release.set()
    with pytest.raises(AppError):
        await task
    assert "clock" not in manager._values


async def test_concurrent_publishes_of_prefix_conflicting_ids_let_one_through(
    hass_admin_user: MockUser, manager: AppManager
) -> None:
    html = page()
    msgs = []
    for app_id, upload_id in (("kitchen", "up1"), ("kitchen-run", "up2")):
        manager.add_chunk(upload_id, 0, base64.b64encode(html.encode()).decode(), True)
        msgs.append(message(hass_admin_user, html, app_id=app_id, upload_id=upload_id))
    acting = SimpleNamespace(id=hass_admin_user.id)
    load = manager._async_load_activity

    async def yielding(app_id: str) -> None:
        # The first real suspension between the checks and the write.
        await asyncio.sleep(0)
        await load(app_id)

    manager._async_load_activity = yielding  # type: ignore[method-assign]
    results = await asyncio.gather(
        *(manager.async_publish(m, acting) for m in msgs), return_exceptions=True
    )
    errors = [r for r in results if isinstance(r, AppError)]
    assert [e.code for e in errors] == ["owned_conflict"], results
    assert len(manager.apps) == 1
