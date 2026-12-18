"""Home Assistant's automation and script run path: wrapped while an entry is loaded, and
exactly Home Assistant's own again after unload, a reload's unload, a failed setup and
removal (`gate.install_hooks`, `gate.uninstall_hooks`)."""

from __future__ import annotations

from typing import Any
from unittest.mock import patch

from homeassistant.components.automation import AutomationEntity
from homeassistant.config_entries import ConfigEntryState
from homeassistant.core import HomeAssistant
from homeassistant.helpers.script import _ScriptRun
from pytest_homeassistant_custom_component.common import MockConfigEntry
from pytest_homeassistant_custom_component.test_util.aiohttp import AiohttpClientMocker

from custom_components.app_builder import gate as gates
from custom_components.app_builder.gate import ScriptEntity

from .conftest import mocked_session

# Read when the tests are collected, before any entry has loaded.
METHODS: tuple[tuple[type, str], ...] = (
    (AutomationEntity, "async_trigger"),
    (ScriptEntity, "_async_start_run"),
    (_ScriptRun, "_async_step"),
)
ORIGINAL: dict[tuple[type, str], Any] = {m: m[0].__dict__[m[1]] for m in METHODS}


def own_methods() -> bool:
    """Whether each class holds exactly the method Home Assistant defined."""
    return all(
        owner.__dict__[name] is ORIGINAL[(owner, name)] for owner, name in METHODS
    )


def wrapped() -> bool:
    return all(
        owner.__dict__[name] is not ORIGINAL[(owner, name)] for owner, name in METHODS
    )


async def setup(
    hass: HomeAssistant, entry: MockConfigEntry, mocker: AiohttpClientMocker
) -> bool:
    with mocked_session(mocker):
        loaded = await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()
    return loaded


async def test_the_run_path_is_home_assistants_own_after_unload_reload_and_removal(
    hass: HomeAssistant, entry: MockConfigEntry, aioclient_mock: AiohttpClientMocker
) -> None:
    entry.add_to_hass(hass)
    assert own_methods()
    assert await setup(hass, entry, aioclient_mock)
    assert wrapped()
    assert await hass.config_entries.async_unload(entry.entry_id)
    assert own_methods()
    assert await setup(hass, entry, aioclient_mock)
    with mocked_session(aioclient_mock):
        assert await hass.config_entries.async_reload(entry.entry_id)
    await hass.async_block_till_done()
    assert wrapped()
    # One layer only: a reload's unload puts the originals back before it wraps again.
    assert len(gates._PATCHES) == len(METHODS)
    assert await hass.config_entries.async_remove(entry.entry_id)
    await hass.async_block_till_done()
    assert own_methods()


async def test_a_setup_that_fails_after_wrapping_puts_the_originals_back(
    hass: HomeAssistant, entry: MockConfigEntry, aioclient_mock: AiohttpClientMocker
) -> None:
    entry.add_to_hass(hass)
    with patch(
        "custom_components.app_builder.manager.AppManager.async_judge_owned",
        side_effect=RuntimeError("boom"),
    ):
        assert not await setup(hass, entry, aioclient_mock)
    assert entry.state is ConfigEntryState.SETUP_ERROR
    assert own_methods()


def test_install_and_uninstall_are_idempotent() -> None:
    gates.uninstall_hooks()
    assert own_methods()
    gates.install_hooks()
    first = {m: m[0].__dict__[m[1]] for m in METHODS}
    gates.install_hooks()
    assert {m: m[0].__dict__[m[1]] for m in METHODS} == first
    gates.uninstall_hooks()
    gates.uninstall_hooks()
    assert own_methods()


def test_uninstall_leaves_a_method_it_did_not_put_there() -> None:
    """Only what this module installed is taken off: a later wrapper someone else put on
    top stays, and one put there while ours were off is never touched."""

    async def theirs(*_: Any) -> None:
        return None

    with patch.object(AutomationEntity, "async_trigger", theirs):
        gates.uninstall_hooks()
        assert AutomationEntity.__dict__["async_trigger"] is theirs
    assert own_methods()
    gates.install_hooks()
    try:
        AutomationEntity.async_trigger = theirs  # type: ignore[method-assign]
        gates.uninstall_hooks()
        assert AutomationEntity.__dict__["async_trigger"] is theirs
        assert ScriptEntity.__dict__["_async_start_run"] is ORIGINAL[METHODS[1]]
        assert _ScriptRun.__dict__["_async_step"] is ORIGINAL[METHODS[2]]
    finally:
        AutomationEntity.async_trigger = ORIGINAL[METHODS[0]]  # type: ignore[method-assign]
    assert own_methods()
