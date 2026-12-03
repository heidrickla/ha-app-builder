"""What outlives a command: subscriptions, the fetch session, setup order and the admin guards."""

import asyncio
import socket
from datetime import timedelta
from typing import Any
from unittest.mock import patch

import pytest
from aiohttp.abc import AbstractResolver, ResolveResult
from homeassistant.config_entries import ConfigEntryState
from homeassistant.core import HomeAssistant
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers import entity_registry as er
from homeassistant.helpers import issue_registry as ir
from homeassistant.helpers.aiohttp_client import async_get_clientsession
from homeassistant.util import dt as dt_util
from pytest_homeassistant_custom_component.common import (
    MockConfigEntry,
    MockUser,
    async_fire_time_changed,
)
from yarl import URL

from custom_components.app_builder import errors
from custom_components.app_builder.const import DOMAIN, STORAGE_KEY
from custom_components.app_builder.diagnostics import (
    async_get_config_entry_diagnostics,
)
from custom_components.app_builder.errors import AppError
from custom_components.app_builder.fetch import (
    NonPublicAddress,
    PublicResolver,
    async_fetch,
    create_session,
    public_address,
)
from custom_components.app_builder.limits import LIMITS, RateLimiter
from custom_components.app_builder.manager import AppManager
from custom_components.app_builder.repairs import REQUIRED_PLACEHOLDERS

from .conftest import ask, code_of
from .helpers import NON_PUBLIC, record, v4
from .test_admin import OWNED, manifest, publish

APP = "kitchen"
Client = Any


def seed(manager: AppManager, **kwargs: Any) -> None:
    manager.apps[APP] = record(APP, **kwargs)


async def quiet(client: Client) -> None:
    """Nothing was pushed to this connection: the next message is the answer to a ping."""
    await client.send_json_auto_id({"type": "ping"})
    assert (await client.receive_json())["type"] == "pong"


async def subscribe_both(client: Client) -> None:
    assert (await ask(client, "app_builder/app/subscribe", app_id=APP))["success"]
    assert (await ask(client, "app_builder/app/entities", app_id=APP))["success"]
    await client.receive_json()  # the first event of the entities subscription


async def change_everything(hass: HomeAssistant) -> None:
    """A state change and a registry change, with the debounce run out."""
    hass.states.async_set("light.kitchen", "on")
    er.async_get(hass).async_get_or_create(
        "light", "test", f"u{dt_util.utcnow().timestamp()}", suggested_object_id="u"
    )
    await hass.async_block_till_done()
    async_fire_time_changed(hass, dt_util.utcnow() + timedelta(seconds=2))
    await hass.async_block_till_done()


# ---- subscriptions end with their cause


async def test_unloading_the_entry_ends_every_subscription(
    hass: HomeAssistant, entry: MockConfigEntry, manager: AppManager, reader_ws: Client
) -> None:
    seed(manager, reads=["light.*"])
    await subscribe_both(reader_ws)
    listeners = hass.bus.async_listeners().get("state_changed", 0)
    assert await hass.config_entries.async_unload(entry.entry_id)
    assert hass.bus.async_listeners().get("state_changed", 0) == listeners - 1
    await change_everything(hass)
    await quiet(reader_ws)


async def test_a_reload_leaves_no_subscription_of_the_old_manager(
    hass: HomeAssistant, entry: MockConfigEntry, manager: AppManager, reader_ws: Client
) -> None:
    seed(manager, reads=["light.*"])
    await subscribe_both(reader_ws)
    assert await hass.config_entries.async_reload(entry.entry_id)
    await hass.async_block_till_done()
    await change_everything(hass)
    await quiet(reader_ws)


async def test_a_subscription_made_after_a_reload_ends_when_access_is_withdrawn(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    entry: MockConfigEntry,
    manager: AppManager,
    reader_ws: Client,
    admin_ws: Client,
) -> None:
    assert await hass.config_entries.async_reload(entry.entry_id)
    await hass.async_block_till_done()
    live = entry.runtime_data.manager
    assert live is not manager
    await publish(admin_ws, hass_admin_user, app_id="clock")
    assert (await ask(reader_ws, "app_builder/app/subscribe", app_id="clock"))[
        "success"
    ]
    hass.states.async_set("light.kitchen", "on")
    assert (await reader_ws.receive_json())["event"]["entity_id"] == "light.kitchen"
    listeners = hass.bus.async_listeners().get("state_changed", 0)
    reply = await ask(
        admin_ws,
        "app_builder/admin/set_access",
        app_id="clock",
        access="admins",
        users=[],
        acting_user_id=hass_admin_user.id,
    )
    assert reply["success"]
    assert hass.bus.async_listeners().get("state_changed", 0) == listeners - 1
    hass.states.async_set("light.kitchen", "off")
    await hass.async_block_till_done()
    await quiet(reader_ws)


async def test_set_access_keeps_the_subscription_of_a_user_who_may_still_open(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    hass_read_only_user: MockUser,
    manager: AppManager,
    reader_ws: Client,
    admin_ws: Client,
) -> None:
    await publish(admin_ws, hass_admin_user, app_id="clock")
    assert (await ask(reader_ws, "app_builder/app/subscribe", app_id="clock"))[
        "success"
    ]
    await ask(
        admin_ws,
        "app_builder/admin/set_access",
        app_id="clock",
        access="users",
        users=[hass_read_only_user.id],
        acting_user_id=hass_admin_user.id,
    )
    hass.states.async_set("light.kitchen", "on")
    event = await asyncio.wait_for(reader_ws.receive_json(), 5)
    assert event["event"]["entity_id"] == "light.kitchen"


async def test_unpublishing_ends_the_subscriptions_of_the_app(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    manager: AppManager,
    reader_ws: Client,
    admin_ws: Client,
) -> None:
    await publish(admin_ws, hass_admin_user, app_id="clock")
    assert (await ask(reader_ws, "app_builder/app/subscribe", app_id="clock"))[
        "success"
    ]
    assert (await ask(reader_ws, "app_builder/app/entities", app_id="clock"))["success"]
    await reader_ws.receive_json()
    await ask(
        admin_ws,
        "app_builder/admin/unpublish",
        app_id="clock",
        acting_user_id=hass_admin_user.id,
    )
    await publish(admin_ws, hass_admin_user, app_id="clock", upload_id="up2")
    await change_everything(hass)
    await quiet(reader_ws)


async def test_a_republished_app_is_filtered_by_its_new_reads(
    hass: HomeAssistant, manager: AppManager, reader_ws: Client
) -> None:
    seed(manager, reads=["light.*"])
    assert (await ask(reader_ws, "app_builder/app/subscribe", app_id=APP))["success"]
    seed(manager, reads=["switch.*"])
    hass.states.async_set("light.kitchen", "on")
    await hass.async_block_till_done()
    await quiet(reader_ws)


async def test_an_ended_connection_is_forgotten(
    hass: HomeAssistant, manager: AppManager, reader_ws: Client
) -> None:
    seed(manager, reads=["light.*"])
    listeners = hass.bus.async_listeners().get("state_changed", 0)
    await subscribe_both(reader_ws)
    await reader_ws.close()
    await hass.async_block_till_done()
    assert hass.bus.async_listeners().get("state_changed", 0) == listeners
    assert manager.subscriptions._subs == {}


# ---- the fetch session


async def test_the_fetch_session_keeps_no_cookies_and_is_closed_on_unload(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    entry.add_to_hass(hass)
    assert await hass.config_entries.async_setup(entry.entry_id)
    session = entry.runtime_data.session
    shared = async_get_clientsession(hass)
    assert session is not shared
    url = URL("https://example.com/")
    for client in (session, shared):
        client.cookie_jar.update_cookies({"sid": "secret"}, url)
    # The shared session's jar would send it: the check can fail.
    assert "sid" in shared.cookie_jar.filter_cookies(url)
    assert len(session.cookie_jar.filter_cookies(url)) == 0
    assert len(session.cookie_jar) == 0
    assert not session.closed
    assert await hass.config_entries.async_unload(entry.entry_id)
    assert session.closed


# ---- setup and diagnostics


async def test_diagnostics_of_an_entry_that_is_not_loaded_report_no_apps(
    hass: HomeAssistant, entry: MockConfigEntry, manager: AppManager
) -> None:
    seed(manager)
    assert await hass.config_entries.async_unload(entry.entry_id)
    assert entry.state is ConfigEntryState.NOT_LOADED
    result = await async_get_config_entry_diagnostics(hass, entry)
    assert result["loaded"] is False
    assert result["apps"] == {}


async def test_an_unreadable_activity_log_stops_setup_before_any_panel(
    hass: HomeAssistant, hass_storage: dict[str, Any], entry: MockConfigEntry
) -> None:
    saved = record("garage", name="Garage")
    hass_storage[STORAGE_KEY] = {
        "version": 1,
        "key": STORAGE_KEY,
        "data": {"apps": {"garage": saved}},
    }
    entry.add_to_hass(hass)
    with patch(
        "custom_components.app_builder.manager.AppManager._async_load_activity",
        side_effect=HomeAssistantError("disk"),
    ):
        assert not await hass.config_entries.async_setup(entry.entry_id)
    assert entry.state is ConfigEntryState.SETUP_RETRY
    assert "ab-garage" not in hass.data.get("frontend_panels", {})
    assert await hass.config_entries.async_reload(entry.entry_id)
    assert "ab-garage" in hass.data["frontend_panels"]


async def test_a_page_is_stored_without_serialising_it_on_the_loop(
    manager: AppManager,
) -> None:
    assert manager._page_store("clock")._serialize_in_event_loop is False


# ---- issues


@pytest.mark.parametrize("issue_id", sorted(REQUIRED_PLACEHOLDERS))
async def test_an_issue_without_its_placeholders_is_refused_and_not_raised(
    hass: HomeAssistant, admin_ws: Client, manager: AppManager, issue_id: str
) -> None:
    needed = REQUIRED_PLACEHOLDERS[issue_id]
    reply = await ask(admin_ws, "app_builder/admin/issue/create", issue_id=issue_id)
    if needed:
        assert code_of(reply) == "service_validation_error"
        assert ir.async_get(hass).async_get_issue(DOMAIN, issue_id) is None
    else:
        assert reply["success"]
    full = {name: "x" for name in needed}
    reply = await ask(
        admin_ws,
        "app_builder/admin/issue/create",
        issue_id=issue_id,
        placeholders=full,
    )
    assert reply["success"]
    issue = ir.async_get(hass).async_get_issue(DOMAIN, issue_id)
    assert issue is not None
    assert issue.translation_placeholders == full


# ---- the translations name every code


def test_every_error_code_has_a_translated_message() -> None:
    import json
    from pathlib import Path

    texts = json.loads(
        (
            Path(__file__).parent.parent
            / "custom_components"
            / "app_builder"
            / "translations"
            / "en.json"
        ).read_text(encoding="utf-8")
    )["exceptions"]
    codes = {
        value
        for name, value in vars(errors).items()
        if name.isupper() and name != "DOMAIN" and isinstance(value, str)
    }
    assert codes
    assert codes <= set(texts)
    assert all("{detail}" in texts[c]["message"] for c in codes)


def test_an_app_error_carries_its_code_as_the_translation_key() -> None:
    err = errors.AppError(errors.NOT_GRANTED, "`lock.front` needs an admin grant")
    assert err.translation_key == "not_granted"
    assert err.translation_domain == DOMAIN
    assert err.translation_placeholders == {
        "detail": "`lock.front` needs an admin grant"
    }


# ---- the rate-limit window and what unpublishing clears


def test_the_rate_limit_window_slides() -> None:
    now = [0.0]
    limiter = RateLimiter(clock=lambda: now[0])
    limit, window = LIMITS["call"]
    assert all(limiter.allow("a", "u", "call") for _ in range(limit))
    assert not limiter.allow("a", "u", "call")
    now[0] = window - 0.1
    assert not limiter.allow("a", "u", "call")
    now[0] = window
    assert limiter.allow("a", "u", "call")


def test_a_refused_flood_does_not_grow_the_counter() -> None:
    limiter = RateLimiter(clock=lambda: 0.0)
    limit, _ = LIMITS["call"]
    for _ in range(limit * 10):
        limiter.allow("a", "u", "call")
    assert len(limiter._hits[("a", "u", "call")]) == limit


async def test_unpublishing_clears_the_limits_values_and_activity_of_the_app(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    manager: AppManager,
    admin_ws: Client,
) -> None:
    stores = [{"what": "n", "scope": "shared"}]
    kwargs = {"manifest": manifest(stores=stores)}
    await publish(admin_ws, hass_admin_user, **kwargs)
    manager.limiter = RateLimiter(clock=lambda: 0.0)
    await ask(admin_ws, "app_builder/app/store/set", app_id="clock", what="n", value=7)
    for _ in range(LIMITS["page"][0]):
        await ask(admin_ws, "app_builder/app/page", app_id="clock")
    assert (
        code_of(await ask(admin_ws, "app_builder/app/page", app_id="clock"))
        == "rate_limited"
    )
    entries = await ask(admin_ws, "app_builder/admin/activity", app_id="clock")
    assert entries["result"]["entries"]
    await ask(
        admin_ws,
        "app_builder/admin/unpublish",
        app_id="clock",
        acting_user_id=hass_admin_user.id,
    )
    await publish(admin_ws, hass_admin_user, upload_id="up2", **kwargs)
    assert (await ask(admin_ws, "app_builder/app/page", app_id="clock"))["success"]
    got = await ask(admin_ws, "app_builder/app/store/get", app_id="clock", what="n")
    assert got["result"] == {"value": None}
    after = await ask(admin_ws, "app_builder/admin/activity", app_id="clock")
    assert after["result"]["entries"] == []


# ---- the admin guards, by effect


async def test_a_non_admin_acting_user_changes_nothing(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    hass_read_only_user: MockUser,
    manager: AppManager,
    admin_ws: Client,
) -> None:
    await publish(
        admin_ws, hass_admin_user, manifest=manifest(owns=[OWNED["entity_id"]])
    )
    before = dict(manager.apps["clock"])
    for type_, extra in (
        ("unpublish", {}),
        ("set_access", {"access": "admins", "users": []}),
        ("set_owned", {"owned": [OWNED]}),
    ):
        reply = await ask(
            admin_ws,
            f"app_builder/admin/{type_}",
            app_id="clock",
            acting_user_id=hass_read_only_user.id,
            **extra,
        )
        assert code_of(reply) == "unauthorized", type_
    assert manager.apps["clock"] == before
    assert "ab-clock" in hass.data["frontend_panels"]


async def test_the_internet_site_of_a_manifest_needs_its_grant_at_publish(
    hass_admin_user: MockUser, manager: AppManager, admin_ws: Client
) -> None:
    internet = {
        **manifest(internet=["example.com"]),
        "grant": {"text": "Reads <code>example.com</code>", "err": "No data"},
    }
    reply = await publish(admin_ws, hass_admin_user, manifest=internet, grants=[])
    assert code_of(reply) == "grant_missing", reply
    assert manager.apps == {}


# ---- the fetch session reaches public addresses only


@pytest.mark.parametrize("address", [*NON_PUBLIC, "not an address"])
def test_a_non_public_address_is_refused(address: str) -> None:
    assert not public_address(address)


@pytest.mark.parametrize(
    "address", ["8.8.8.8", "93.184.216.34", "2606:4700:4700::1111", "::ffff:8.8.8.8"]
)
def test_a_public_address_is_accepted(address: str) -> None:
    assert public_address(address)


class FakeResolver(AbstractResolver):
    """Answers each lookup from a list, last answer repeating."""

    def __init__(self, *answers: list[str]) -> None:
        self.answers = list(answers)
        self.calls = 0

    async def resolve(
        self, host: str, port: int = 0, family: int = 0
    ) -> list[ResolveResult]:
        answer = self.answers[min(self.calls, len(self.answers) - 1)]
        self.calls += 1
        return [
            ResolveResult(
                hostname=host,
                host=address,
                port=port,
                family=socket.AF_INET6 if ":" in address else socket.AF_INET,
                proto=0,
                flags=0,
            )
            for address in answer
        ]

    async def close(self) -> None:
        return None


async def test_the_resolver_refuses_every_lookup_that_answers_a_non_public_address() -> (
    None
):
    fake = FakeResolver(["8.8.8.8"], ["127.0.0.1"], ["8.8.8.8", v4(0x0A000001)])
    resolver = PublicResolver(fake)
    assert [r["host"] for r in await resolver.resolve("a.example")] == ["8.8.8.8"]
    for _ in range(2):
        with pytest.raises(NonPublicAddress):
            await resolver.resolve("a.example")
    assert fake.calls == 3


async def test_a_fetch_to_a_host_that_resolves_to_the_lan_is_refused(
    hass: HomeAssistant,
) -> None:
    fake = FakeResolver([v4(0xC0A8010A)])
    session = create_session(hass, resolver=fake)
    try:
        with pytest.raises(AppError) as raised:
            await async_fetch(
                session, ["example.com"], "https://example.com/", "GET", {}, None
            )
        assert raised.value.code == "host_not_allowed"
        assert "non-public" in raised.value.message
        assert fake.calls == 1
    finally:
        await session.close()


async def test_the_fetch_session_resolves_every_connection_afresh(
    hass: HomeAssistant,
) -> None:
    fake = FakeResolver([v4(0x0A000001)])
    session = create_session(hass, resolver=fake)
    try:
        for _ in range(2):
            with pytest.raises(AppError):
                await async_fetch(
                    session, ["example.com"], "https://example.com/", "GET", {}, None
                )
        assert fake.calls == 2
        assert session.connector is not None
        assert session.connector.use_dns_cache is False  # type: ignore[attr-defined]
    finally:
        await session.close()
