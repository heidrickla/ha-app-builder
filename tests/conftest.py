"""Fixtures shared by the integration tests."""

import asyncio
from collections.abc import Iterator
from contextlib import contextmanager
from typing import Any
from unittest.mock import patch

import homeassistant.config
import pytest
from homeassistant.auth.const import GROUP_ID_READ_ONLY, GROUP_ID_USER
from homeassistant.auth.models import Credentials
from homeassistant.core import HomeAssistant
from pytest_homeassistant_custom_component.common import MockConfigEntry, MockUser
from pytest_homeassistant_custom_component.plugins import CLIENT_ID
from pytest_homeassistant_custom_component.test_util.aiohttp import AiohttpClientMocker
from pytest_homeassistant_custom_component.typing import (
    MockHAClientWebSocket,
    WebSocketGenerator,
)

from custom_components.app_builder import gate as gates
from custom_components.app_builder.const import CONF_BUILDER_URL, DOMAIN
from custom_components.app_builder.manager import AppManager

from .helpers import DESCRIPTIONS, STORED, StubResolver
from .house import build_house


@pytest.fixture(autouse=True)
def auto_enable_custom_integrations(enable_custom_integrations: Any) -> None:
    """Let Home Assistant load the integration from this checkout."""


@pytest.fixture(autouse=True)
def run_path_restored() -> Iterator[None]:
    """Each test starts and ends on Home Assistant's own run path: the test home is stopped,
    not unloaded, so an entry a test left loaded would leave the hooks on the classes."""
    yield
    gates.uninstall_hooks()


@pytest.fixture(autouse=True)
def stored_config() -> Iterator[None]:
    """Home Assistant's configuration files, with the automations and scripts a test stored.

    A reload reads the configuration back, so an entity a test stored is kept by it, as one
    in automations.yaml is, and one that was not stored is removed by it. The test home has
    no configuration file of its own.
    """
    STORED.clear()
    real = homeassistant.config.load_yaml_config_file

    def load(*args: Any, **kwargs: Any) -> dict[str, Any]:
        return dict(STORED) if STORED else real(*args, **kwargs)

    with patch("homeassistant.config.load_yaml_config_file", load):
        yield
    STORED.clear()


@pytest.fixture(autouse=True)
async def enable_event_loop_debug() -> None:
    """asyncio's debug checks, as Home Assistant's own plugin turns them on, without the traces.

    The loop reads its flag to refuse a call from another thread, a wrong callback and a
    blocking socket. Futures, tasks and handles ask `get_debug` whether to record the whole
    stack that made them, which took half of the suite's time and is only printed with an error.
    """
    loop = asyncio.get_running_loop()
    loop.set_debug(True)
    loop.get_debug = lambda: False  # type: ignore[method-assign]


@contextmanager
def mocked_session(mocker: AiohttpClientMocker) -> Iterator[None]:
    """Replace the fetch session and the system resolver, so nothing reaches the network.

    Every host name resolves to one public address unless a test changes the stub.
    """
    with (
        patch(
            "custom_components.app_builder.create_session",
            side_effect=lambda hass, **_: mocker.create_session(hass.loop),
        ),
        patch(
            "custom_components.app_builder.default_resolver",
            side_effect=StubResolver,
        ),
    ):
        yield


@pytest.fixture
def entry() -> MockConfigEntry:
    """An entry as the user step creates it."""
    return MockConfigEntry(
        domain=DOMAIN,
        title="App Builder",
        unique_id=DOMAIN,
        data={CONF_BUILDER_URL: "/abc123_app_builder"},
    )


@pytest.fixture
def catalogue() -> Iterator[None]:
    """Home Assistant's service descriptions, replaced by a fixed set."""

    async def descriptions(hass: HomeAssistant, *args: Any) -> dict[str, Any]:
        return DESCRIPTIONS

    with patch(
        "custom_components.app_builder.descriptions.async_get_all_descriptions",
        descriptions,
    ):
        yield


@pytest.fixture
async def manager(
    hass: HomeAssistant,
    entry: MockConfigEntry,
    catalogue: None,
    aioclient_mock: AiohttpClientMocker,
) -> AppManager:
    """The set-up integration's manager; its fetch session is the mocker's, so no test reaches the network."""
    entry.add_to_hass(hass)
    with mocked_session(aioclient_mock):
        assert await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()
    return entry.runtime_data.manager  # type: ignore[no-any-return]


@pytest.fixture
async def live_manager(
    hass: HomeAssistant, entry: MockConfigEntry, aioclient_mock: AiohttpClientMocker
) -> AppManager:
    """The set-up integration's manager, with Home Assistant's own service descriptions."""
    entry.add_to_hass(hass)
    with mocked_session(aioclient_mock):
        assert await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()
    return entry.runtime_data.manager  # type: ignore[no-any-return]


@pytest.fixture
async def house(hass: HomeAssistant, live_manager: AppManager) -> AppManager:
    """The real-integration home, with the integration set up over it."""
    await build_house(hass)
    return live_manager


async def _token(hass: HomeAssistant, user: MockUser, name: str) -> str:
    credential = Credentials(
        id=f"cred-{name}",
        auth_provider_type="homeassistant",
        auth_provider_id=None,
        data={"username": name},
        is_new=False,
    )
    user.credentials.append(credential)
    refresh = await hass.auth.async_create_refresh_token(
        user, CLIENT_ID, credential=credential
    )
    return hass.auth.async_create_access_token(refresh)


@pytest.fixture
async def stranger(hass: HomeAssistant, local_auth: Any) -> tuple[MockUser, str]:
    """A second ordinary user and a token for them."""
    group = await hass.auth.async_get_group(GROUP_ID_READ_ONLY)
    user = MockUser(name="Stranger", groups=[group]).add_to_hass(hass)
    return user, await _token(hass, user, "stranger")


@pytest.fixture
async def member(hass: HomeAssistant, local_auth: Any) -> tuple[MockUser, str]:
    """An ordinary user (the system-users group, which may control entities) and a token."""
    group = await hass.auth.async_get_group(GROUP_ID_USER)
    user = MockUser(name="Member", groups=[group]).add_to_hass(hass)
    return user, await _token(hass, user, "member")


@pytest.fixture
async def member_ws(
    hass: HomeAssistant,
    hass_ws_client: WebSocketGenerator,
    member: tuple[MockUser, str],
    house: AppManager,
) -> MockHAClientWebSocket:
    return await hass_ws_client(hass, member[1])


@pytest.fixture
async def reader_house_ws(
    hass: HomeAssistant,
    hass_ws_client: WebSocketGenerator,
    hass_read_only_access_token: str,
    house: AppManager,
) -> MockHAClientWebSocket:
    """A read-only user, whom Home Assistant itself refuses to let control entities."""
    return await hass_ws_client(hass, hass_read_only_access_token)


@pytest.fixture
async def admin_ws(
    hass: HomeAssistant, hass_ws_client: WebSocketGenerator, manager: AppManager
) -> MockHAClientWebSocket:
    return await hass_ws_client(hass)


@pytest.fixture
async def reader_ws(
    hass: HomeAssistant,
    hass_ws_client: WebSocketGenerator,
    hass_read_only_access_token: str,
    manager: AppManager,
) -> MockHAClientWebSocket:
    return await hass_ws_client(hass, hass_read_only_access_token)


@pytest.fixture
async def stranger_ws(
    hass: HomeAssistant,
    hass_ws_client: WebSocketGenerator,
    stranger: tuple[MockUser, str],
    manager: AppManager,
) -> MockHAClientWebSocket:
    return await hass_ws_client(hass, stranger[1])


async def ask(
    client: MockHAClientWebSocket, type_: str, **fields: Any
) -> dict[str, Any]:
    """Send one command and return its reply."""
    await client.send_json_auto_id({"type": type_, **fields})
    return dict(await client.receive_json())


def code_of(reply: dict[str, Any]) -> str | None:
    """The error code of a failed reply, else None."""
    return None if reply["success"] else str(reply["error"]["code"])
