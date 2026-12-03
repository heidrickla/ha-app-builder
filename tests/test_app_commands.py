"""The app commands: what each one returns for an app that may do it."""

import asyncio
from datetime import timedelta
from typing import Any
from unittest.mock import patch

import aiohttp
from homeassistant.core import HomeAssistant
from homeassistant.helpers import area_registry as ar
from homeassistant.helpers import device_registry as dr
from homeassistant.helpers import entity_registry as er
from homeassistant.helpers import label_registry as lr
from homeassistant.setup import async_setup_component
from homeassistant.util import dt as dt_util
from pytest_homeassistant_custom_component.common import (
    MockConfigEntry,
    MockUser,
    async_fire_time_changed,
    async_mock_service,
)
from pytest_homeassistant_custom_component.test_util.aiohttp import AiohttpClientMocker
from pytest_homeassistant_custom_component.typing import MockHAClientWebSocket

from custom_components.app_builder.const import DOMAIN
from custom_components.app_builder.limits import RateLimiter
from custom_components.app_builder.manager import AppManager

from .conftest import ask, code_of
from .helpers import page, record

APP = "kitchen"
Client = MockHAClientWebSocket


def seed(manager: AppManager, **kwargs: Any) -> None:
    manager.apps[APP] = record(APP, **kwargs)
    manager._pages[APP] = page()


def call_fields(domain: str, service: str, **extra: Any) -> dict[str, Any]:
    return {"app_id": APP, "domain": domain, "service": service, **extra}


# ---- page and session


async def test_page_returns_the_stored_html(
    manager: AppManager, reader_ws: Client
) -> None:
    seed(manager)
    manager._pages[APP] = page("<p>kitchen</p>")
    reply = await ask(reader_ws, "app_builder/app/page", app_id=APP)
    assert reply["result"] == {
        "app_id": APP,
        "version": 1,
        "name": "Kitchen",
        "icon": "mdi:chef-hat",
        "html": page("<p>kitchen</p>"),
    }


async def test_page_loads_from_storage(
    hass_storage: dict[str, Any], manager: AppManager, reader_ws: Client
) -> None:
    seed(manager)
    manager._pages.pop(APP)
    hass_storage["app_builder.page.kitchen"] = {
        "version": 1,
        "key": "app_builder.page.kitchen",
        "data": {"html": page("<p>saved</p>")},
    }
    reply = await ask(reader_ws, "app_builder/app/page", app_id=APP)
    assert reply["result"]["html"] == page("<p>saved</p>")


async def test_unknown_app_is_not_found(reader_ws: Client) -> None:
    reply = await ask(reader_ws, "app_builder/app/page", app_id="nothing")
    assert code_of(reply) == "app_not_found"


async def test_session_names_the_user_and_the_setup(
    hass: HomeAssistant,
    manager: AppManager,
    reader_ws: Client,
    hass_read_only_user: MockUser,
) -> None:
    seed(manager)
    result = (await ask(reader_ws, "app_builder/app/session", app_id=APP))["result"]
    assert result["app"] == {"id": APP, "name": "Kitchen", "version": 1, "calls": []}
    assert result["user"] == {
        "id": hass_read_only_user.id,
        "name": hass_read_only_user.name,
        "is_admin": False,
    }
    assert result["config"]["time_zone"] == hass.config.time_zone
    assert result["config"]["currency"] == hass.config.currency


async def test_commands_answer_unknown_command_without_an_entry(
    hass: HomeAssistant, hass_ws_client: Any
) -> None:
    assert await async_setup_component(hass, DOMAIN, {})
    client = await hass_ws_client(hass)
    assert (
        code_of(await ask(client, "app_builder/app/page", app_id=APP))
        == "unknown_command"
    )
    assert code_of(await ask(client, "app_builder/admin/list")) == "unknown_command"


# ---- states, subscribe, entities


async def test_states_returns_the_covered_entities(
    hass: HomeAssistant, manager: AppManager, reader_ws: Client
) -> None:
    seed(manager, reads=["light.*"])
    hass.states.async_set("light.kitchen", "on")
    hass.states.async_set("lock.front_door", "locked")
    reply = await ask(reader_ws, "app_builder/app/states", app_id=APP)
    assert [s["entity_id"] for s in reply["result"]["states"]] == ["light.kitchen"]


async def test_states_refuses_a_read_outside_the_manifest(
    hass: HomeAssistant, manager: AppManager, reader_ws: Client
) -> None:
    seed(manager, reads=["light.kitchen"])
    for entity_id in ("light.kitchen", "light.porch", "lock.front_door"):
        hass.states.async_set(entity_id, "on")
    reply = await ask(reader_ws, "app_builder/app/states", app_id=APP)
    assert [s["entity_id"] for s in reply["result"]["states"]] == ["light.kitchen"]


async def test_states_matches_the_live_device_class(
    hass: HomeAssistant, manager: AppManager, reader_ws: Client
) -> None:
    seed(manager, reads=["sensor.*[temperature]"])
    hass.states.async_set("sensor.hall", "20", {"device_class": "temperature"})
    hass.states.async_set("sensor.mains", "230", {"device_class": "voltage"})
    reply = await ask(reader_ws, "app_builder/app/states", app_id=APP)
    assert [s["entity_id"] for s in reply["result"]["states"]] == ["sensor.hall"]


async def test_a_camera_read_needs_its_grant(
    hass: HomeAssistant, manager: AppManager, reader_ws: Client
) -> None:
    hass.states.async_set("camera.porch", "idle")
    seed(manager, reads=["camera.porch"])
    reply = await ask(reader_ws, "app_builder/app/states", app_id=APP)
    assert reply["result"]["states"] == []
    seed(
        manager,
        reads=["camera.porch"],
        sensitive=["camera.porch"],
        grants=["camera.porch"],
    )
    reply = await ask(reader_ws, "app_builder/app/states", app_id=APP)
    assert [s["entity_id"] for s in reply["result"]["states"]] == ["camera.porch"]


async def test_subscribe_forwards_state_changes(
    hass: HomeAssistant, manager: AppManager, reader_ws: Client
) -> None:
    seed(manager, reads=["light.*"])
    assert (await ask(reader_ws, "app_builder/app/subscribe", app_id=APP))["success"]
    hass.states.async_set("light.kitchen", "on")
    event = await reader_ws.receive_json()
    assert event["event"]["entity_id"] == "light.kitchen"
    assert event["event"]["new_state"]["state"] == "on"
    assert event["event"]["old_state"] is None


async def test_subscribe_sends_the_states_first_on_its_stream(
    hass: HomeAssistant, manager: AppManager, reader_ws: Client
) -> None:
    seed(manager, reads=["light.*"])
    hass.states.async_set("light.kitchen", "on")
    hass.states.async_set("lock.front_door", "locked")
    sub = await ask(reader_ws, "app_builder/app/subscribe", app_id=APP, snapshot=True)
    assert sub["success"]
    hass.states.async_set("light.kitchen", "off")
    first, change = await reader_ws.receive_json(), await reader_ws.receive_json()
    assert [s["entity_id"] for s in first["event"]["states"]] == ["light.kitchen"]
    assert change["event"]["new_state"]["state"] == "off"


async def test_subscribe_refuses_a_read_outside_the_manifest(
    hass: HomeAssistant, manager: AppManager, reader_ws: Client
) -> None:
    seed(manager, reads=["light.*"])
    assert (await ask(reader_ws, "app_builder/app/subscribe", app_id=APP))["success"]
    hass.states.async_set("lock.front_door", "locked")
    hass.states.async_set("light.kitchen", "on")
    event = await reader_ws.receive_json()
    assert event["event"]["entity_id"] == "light.kitchen"


async def test_subscribe_stops_when_access_is_withdrawn(
    hass: HomeAssistant, manager: AppManager, reader_ws: Client
) -> None:
    seed(manager, reads=["light.*"])
    assert (await ask(reader_ws, "app_builder/app/subscribe", app_id=APP))["success"]
    seed(manager, reads=["light.*"], access="admins")
    hass.states.async_set("light.kitchen", "on")
    await hass.async_block_till_done()
    manager.apps[APP]["access"] = "everyone"
    hass.states.async_set("light.porch", "on")
    event = await reader_ws.receive_json()
    assert event["event"]["entity_id"] == "light.porch"


async def test_entities_sends_the_facts_as_result_and_first_event(
    hass: HomeAssistant, manager: AppManager, reader_ws: Client
) -> None:
    seed(manager, reads=["light.*"])
    hass.states.async_set("light.kitchen", "on")
    hass.states.async_set("lock.front_door", "locked")
    reply = await ask(reader_ws, "app_builder/app/entities", app_id=APP)
    first = await reader_ws.receive_json()
    assert [e["entity_id"] for e in reply["result"]["entities"]] == ["light.kitchen"]
    assert first["event"] == reply["result"]


async def test_entities_refuses_a_read_outside_the_manifest(
    hass: HomeAssistant, manager: AppManager, reader_ws: Client
) -> None:
    seed(manager, reads=["light.kitchen"])
    registry = er.async_get(hass)
    registry.async_get_or_create(
        "lock", "test", "front", suggested_object_id="front_door"
    )
    registry.async_get_or_create("light", "test", "k", suggested_object_id="kitchen")
    reply = await ask(reader_ws, "app_builder/app/entities", app_id=APP)
    assert [e["entity_id"] for e in reply["result"]["entities"]] == ["light.kitchen"]


async def test_entities_are_sent_again_after_a_registry_change(
    hass: HomeAssistant, manager: AppManager, reader_ws: Client
) -> None:
    seed(manager, reads=["light.*"])
    await ask(reader_ws, "app_builder/app/entities", app_id=APP)
    await reader_ws.receive_json()
    er.async_get(hass).async_get_or_create(
        "light", "test", "lamp", suggested_object_id="lamp"
    )
    await hass.async_block_till_done()
    async_fire_time_changed(hass, dt_util.utcnow() + timedelta(seconds=2))
    await hass.async_block_till_done()
    event = await reader_ws.receive_json()
    assert [e["entity_id"] for e in event["event"]["entities"]] == ["light.lamp"]


# ---- history


HISTORY = {
    "app_id": APP,
    "entity_id": "sensor.hall",
    "start": "2026-10-25T00:00:00+00:00",
    "end": "2026-10-26T00:00:00+00:00",
    "every": 3600,
}


async def test_history_returns_what_the_recorder_gives(
    manager: AppManager, reader_ws: Client
) -> None:
    seed(manager, reads=["sensor.*"])
    answer = {"entity_id": "sensor.hall", "points": []}
    with patch(
        "custom_components.app_builder.websocket.async_history", return_value=answer
    ) as history:
        reply = await ask(reader_ws, "app_builder/app/history", fn="max", **HISTORY)
    assert reply["result"] == answer
    assert history.await_args.args[4:] == (3600, "max", False)


async def test_history_refuses_a_read_outside_the_manifest(
    manager: AppManager, reader_ws: Client
) -> None:
    seed(manager, reads=["sensor.hall"])
    with patch("custom_components.app_builder.websocket.async_history") as history:
        reply = await ask(
            reader_ws,
            "app_builder/app/history",
            **{**HISTORY, "entity_id": "lock.front_door"},
        )
    assert code_of(reply) == "outside_manifest"
    history.assert_not_called()


async def test_history_is_rate_limited(manager: AppManager, reader_ws: Client) -> None:
    seed(manager, reads=["sensor.*"])
    manager.limiter = RateLimiter(clock=lambda: 0.0)
    with patch(
        "custom_components.app_builder.websocket.async_history", return_value={}
    ):
        for _ in range(30):
            assert (await ask(reader_ws, "app_builder/app/history", **HISTORY))[
                "success"
            ]
        reply = await ask(reader_ws, "app_builder/app/history", **HISTORY)
    assert code_of(reply) == "rate_limited"


# ---- helpers for registry fixtures


def _house(hass: HomeAssistant) -> MockConfigEntry:
    config = MockConfigEntry(domain="test")
    config.add_to_hass(hass)
    return config


def _add(
    hass: HomeAssistant,
    config: MockConfigEntry,
    entity_id: str,
    *,
    device_id: str | None = None,
    area_id: str | None = None,
    labels: set[str] | None = None,
) -> None:
    domain, object_id = entity_id.split(".")
    registry = er.async_get(hass)
    entry = registry.async_get_or_create(
        domain,
        "test",
        object_id,
        suggested_object_id=object_id,
        config_entry=config,
        device_id=device_id,
    )
    if area_id or labels:
        registry.async_update_entity(
            entry.entity_id, area_id=area_id, labels=labels or set()
        )
    hass.states.async_set(entity_id, "on")


# ---- stores


STORES = [{"what": "notes", "scope": "shared"}, {"what": "mine", "scope": "user"}]


async def test_a_store_get_held_across_unpublish_and_republish_returns_nothing_old(
    manager: AppManager, reader_ws: Client
) -> None:
    disk: dict[str, Any] = {"shared": {"notes": "old"}, "users": {}}
    started, release = asyncio.Event(), asyncio.Event()

    class HeldStore:
        async def async_load(self) -> dict[str, Any] | None:
            started.set()
            await release.wait()
            return disk or None

        async def async_save(self, *args: Any) -> None:
            return None

        async def async_remove(self) -> None:
            disk.clear()

        def async_delay_save(self, *args: Any) -> None:
            return None

    manager._value_store = lambda app_id: HeldStore()  # type: ignore[method-assign,assignment,return-value]
    seed(manager, stores=STORES)
    await reader_ws.send_json_auto_id(
        {"type": "app_builder/app/store/get", "app_id": APP, "what": "notes"}
    )
    await asyncio.wait_for(started.wait(), 5)
    await manager.async_unpublish(APP)
    seed(manager, stores=STORES)
    release.set()
    held = dict(await reader_ws.receive_json())
    assert code_of(held) == "app_not_found", held
    assert APP not in manager._values
    again = await ask(reader_ws, "app_builder/app/store/get", app_id=APP, what="notes")
    assert again["result"] == {"value": None}


async def test_store_round_trips_a_shared_value(
    manager: AppManager, reader_ws: Client, admin_ws: Client
) -> None:
    seed(manager, stores=STORES)
    got = await ask(reader_ws, "app_builder/app/store/get", app_id=APP, what="notes")
    assert got["result"] == {"value": None}
    await ask(
        reader_ws, "app_builder/app/store/set", app_id=APP, what="notes", value={"a": 1}
    )
    for client in (reader_ws, admin_ws):
        got = await ask(client, "app_builder/app/store/get", app_id=APP, what="notes")
        assert got["result"] == {"value": {"a": 1}}


async def test_store_keeps_a_user_value_apart(
    manager: AppManager, reader_ws: Client, admin_ws: Client
) -> None:
    seed(manager, stores=STORES)
    await ask(
        reader_ws, "app_builder/app/store/set", app_id=APP, what="mine", value="r"
    )
    mine = await ask(reader_ws, "app_builder/app/store/get", app_id=APP, what="mine")
    theirs = await ask(admin_ws, "app_builder/app/store/get", app_id=APP, what="mine")
    assert mine["result"] == {"value": "r"}
    assert theirs["result"] == {"value": None}


async def test_store_saves_after_the_delay(
    hass: HomeAssistant,
    hass_storage: dict[str, Any],
    manager: AppManager,
    reader_ws: Client,
) -> None:
    seed(manager, stores=STORES)
    await ask(reader_ws, "app_builder/app/store/set", app_id=APP, what="notes", value=5)
    async_fire_time_changed(hass, dt_util.utcnow() + timedelta(seconds=2))
    await hass.async_block_till_done()
    assert hass_storage["app_builder.data.kitchen"]["data"]["shared"] == {"notes": 5}


async def test_store_refuses_a_store_outside_the_manifest(
    manager: AppManager, reader_ws: Client
) -> None:
    seed(manager, stores=STORES)
    got = await ask(reader_ws, "app_builder/app/store/get", app_id=APP, what="other")
    put = await ask(
        reader_ws, "app_builder/app/store/set", app_id=APP, what="other", value=1
    )
    assert code_of(got) == "outside_manifest"
    assert code_of(put) == "outside_manifest"


async def test_store_refuses_a_value_over_256_kib(
    manager: AppManager, reader_ws: Client
) -> None:
    seed(manager, stores=STORES)
    reply = await ask(
        reader_ws,
        "app_builder/app/store/set",
        app_id=APP,
        what="notes",
        value="x" * (256 * 1024 + 1),
    )
    assert code_of(reply) == "too_large"


# ---- fetch


def seed_fetch(manager: AppManager, *, grants: list[str] | None = None) -> None:
    seed(
        manager,
        internet=["example.com"],
        sensitive=["example.com"],
        grants=["example.com"] if grants is None else grants,
    )


async def fetch(client: Client, url: str, **extra: Any) -> dict[str, Any]:
    return await ask(client, "app_builder/app/fetch", app_id=APP, url=url, **extra)


async def test_fetch_returns_the_answer_of_an_allowed_host(
    manager: AppManager, reader_ws: Client, aioclient_mock: AiohttpClientMocker
) -> None:
    seed_fetch(manager)
    aioclient_mock.get(
        "https://example.com/data",
        text="hello",
        headers={"Content-Type": "text/plain; charset=utf-8"},
    )
    reply = await fetch(reader_ws, "https://example.com/data")
    assert reply["result"] == {
        "status": 200,
        "content_type": "text/plain; charset=utf-8",
        "body": "hello",
        "encoding": "text",
        "truncated": False,
    }


async def test_fetch_sends_only_the_forwarded_headers_and_a_post_body(
    manager: AppManager, reader_ws: Client, aioclient_mock: AiohttpClientMocker
) -> None:
    seed_fetch(manager)
    aioclient_mock.post(
        "https://example.com/api",
        text="{}",
        headers={"Content-Type": "application/json"},
    )
    reply = await fetch(
        reader_ws,
        "https://example.com/api",
        method="POST",
        headers={
            "Accept": "application/json",
            "Authorization": "secret",
            "X-Other": "1",
        },
        body='{"a":1}',
    )
    assert reply["success"]
    assert reply["result"]["encoding"] == "text"
    method, _url, data, headers = aioclient_mock.mock_calls[0]
    assert method == "POST"
    assert data == b'{"a":1}'
    assert headers == {"Accept": "application/json"}


async def test_fetch_encodes_a_binary_answer_as_base64(
    manager: AppManager, reader_ws: Client, aioclient_mock: AiohttpClientMocker
) -> None:
    seed_fetch(manager)
    aioclient_mock.get(
        "https://example.com/i.png",
        content=b"\x89PNG",
        headers={"Content-Type": "image/png"},
    )
    reply = await fetch(reader_ws, "https://example.com/i.png")
    assert reply["result"]["encoding"] == "base64"
    assert reply["result"]["body"] == "iVBORw=="


async def test_fetch_truncates_an_answer_over_1_mib(
    manager: AppManager, reader_ws: Client, aioclient_mock: AiohttpClientMocker
) -> None:
    seed_fetch(manager)
    aioclient_mock.get(
        "https://example.com/big",
        content=b"a" * (1024 * 1024 + 10),
        headers={"Content-Type": "text/plain"},
    )
    reply = await fetch(reader_ws, "https://example.com/big")
    assert reply["result"]["truncated"] is True
    assert len(reply["result"]["body"]) == 1024 * 1024


async def test_fetch_follows_a_redirect_on_the_same_host(
    manager: AppManager, reader_ws: Client, aioclient_mock: AiohttpClientMocker
) -> None:
    seed_fetch(manager)
    aioclient_mock.get(
        "https://example.com/old", status=302, headers={"Location": "/new"}
    )
    aioclient_mock.get(
        "https://example.com/new", text="moved", headers={"Content-Type": "text/plain"}
    )
    reply = await fetch(reader_ws, "https://example.com/old")
    assert reply["result"]["body"] == "moved"


async def test_fetch_turns_a_post_into_a_get_when_a_redirect_says_see_other(
    manager: AppManager, reader_ws: Client, aioclient_mock: AiohttpClientMocker
) -> None:
    seed_fetch(manager)
    aioclient_mock.post(
        "https://example.com/form", status=303, headers={"Location": "/done"}
    )
    aioclient_mock.get(
        "https://example.com/done", text="ok", headers={"Content-Type": "text/plain"}
    )
    reply = await fetch(
        reader_ws,
        "https://example.com/form",
        method="POST",
        body="a=1",
        headers={"Content-Type": "text/plain"},
    )
    assert reply["result"]["body"] == "ok"
    assert [(m, str(u)) for m, u, *_ in aioclient_mock.mock_calls] == [
        ("POST", "https://example.com/form"),
        ("GET", "https://example.com/done"),
    ]


async def test_fetch_stops_after_three_redirects(
    manager: AppManager, reader_ws: Client, aioclient_mock: AiohttpClientMocker
) -> None:
    seed_fetch(manager)
    aioclient_mock.get(
        "https://example.com/loop", status=301, headers={"Location": "/loop"}
    )
    reply = await fetch(reader_ws, "https://example.com/loop")
    assert code_of(reply) == "host_not_allowed"
    assert aioclient_mock.call_count == 4


async def test_fetch_answers_a_redirect_without_a_location_as_it_is(
    manager: AppManager, reader_ws: Client, aioclient_mock: AiohttpClientMocker
) -> None:
    seed_fetch(manager)
    aioclient_mock.get("https://example.com/x", status=302)
    reply = await fetch(reader_ws, "https://example.com/x")
    assert reply["result"]["status"] == 302


async def test_fetch_times_out(
    manager: AppManager, reader_ws: Client, aioclient_mock: AiohttpClientMocker
) -> None:
    seed_fetch(manager)
    aioclient_mock.get("https://example.com/slow", exc=TimeoutError())
    assert (
        code_of(await fetch(reader_ws, "https://example.com/slow")) == "fetch_timeout"
    )


async def test_fetch_reports_a_failed_connection(
    manager: AppManager, reader_ws: Client, aioclient_mock: AiohttpClientMocker
) -> None:
    seed_fetch(manager)
    aioclient_mock.get("https://example.com/down", exc=aiohttp.ClientError())
    assert code_of(await fetch(reader_ws, "https://example.com/down")) == "fetch_failed"


async def test_fetch_refuses_a_host_not_allowed(
    manager: AppManager, reader_ws: Client, aioclient_mock: AiohttpClientMocker
) -> None:
    seed_fetch(manager)
    for url in (
        "https://other.example.org/",
        "http://example.com/",
        "https://example.com:8443/",
        "https://user:pw@example.com/",
        "https://example.com:bad/",
    ):
        assert code_of(await fetch(reader_ws, url)) == "host_not_allowed", url
    assert aioclient_mock.call_count == 0


async def test_fetch_refuses_an_ip_literal_host(
    manager: AppManager, reader_ws: Client, aioclient_mock: AiohttpClientMocker
) -> None:
    hosts = ["203.0.113.5", "::1", "127.1", "0x7f.0.0.1"]
    seed(manager, internet=hosts, grants=hosts)
    for url in (
        "https://203.0.113.5/",
        "https://[::1]/",
        "https://127.1/",
        "https://0x7f.0.0.1/",
    ):
        assert code_of(await fetch(reader_ws, url)) == "host_not_allowed", url
    assert aioclient_mock.call_count == 0


async def test_fetch_refuses_a_redirect_to_another_host(
    manager: AppManager, reader_ws: Client, aioclient_mock: AiohttpClientMocker
) -> None:
    hosts = ["example.com", "other.example.org"]
    seed(manager, internet=hosts, sensitive=hosts, grants=hosts)
    aioclient_mock.get(
        "https://example.com/go",
        status=302,
        headers={"Location": "https://other.example.org/"},
    )
    aioclient_mock.get("https://other.example.org/", text="elsewhere")
    reply = await fetch(reader_ws, "https://example.com/go")
    assert code_of(reply) == "host_not_allowed"
    assert aioclient_mock.call_count == 1


async def test_fetch_refuses_a_redirect_to_an_ip_literal(
    manager: AppManager, reader_ws: Client, aioclient_mock: AiohttpClientMocker
) -> None:
    seed_fetch(manager)
    aioclient_mock.get(
        "https://example.com/go",
        status=302,
        headers={"Location": "https://203.0.113.5/"},
    )
    assert (
        code_of(await fetch(reader_ws, "https://example.com/go")) == "host_not_allowed"
    )


async def test_fetch_refuses_a_host_without_a_grant(
    manager: AppManager, reader_ws: Client, aioclient_mock: AiohttpClientMocker
) -> None:
    seed_fetch(manager, grants=[])
    assert code_of(await fetch(reader_ws, "https://example.com/")) == "not_granted"
    assert aioclient_mock.call_count == 0


async def test_fetch_refuses_a_body_over_64_kib(
    manager: AppManager, reader_ws: Client, aioclient_mock: AiohttpClientMocker
) -> None:
    seed_fetch(manager)
    reply = await fetch(
        reader_ws, "https://example.com/", method="POST", body="x" * (64 * 1024 + 1)
    )
    assert code_of(reply) == "too_large"
    assert aioclient_mock.call_count == 0


# ---- who may open an app


async def test_a_user_not_on_the_list_is_refused(
    hass: HomeAssistant,
    manager: AppManager,
    hass_read_only_user: MockUser,
    stranger_ws: Client,
    reader_ws: Client,
) -> None:
    seed(
        manager,
        reads=["light.*"],
        calls=["light.turn_on"],
        access="users",
        users=[hass_read_only_user.id],
    )
    hass.states.async_set("light.kitchen", "on")
    calls = async_mock_service(hass, "light", "turn_on")
    for type_, extra in (
        ("page", {}),
        ("session", {}),
        ("states", {}),
        ("subscribe", {}),
        ("entities", {}),
        ("store/get", {"what": "x"}),
        (
            "call",
            call_fields("light", "turn_on", target={"entity_id": "light.kitchen"}),
        ),
    ):
        reply = await ask(
            stranger_ws, f"app_builder/app/{type_}", **{"app_id": APP, **extra}
        )
        assert code_of(reply) == "access_denied", type_
    assert calls == []
    assert (await ask(reader_ws, "app_builder/app/page", app_id=APP))["success"]
    assert manager.activity(APP, 100) == []


async def test_a_non_admin_is_refused_on_an_admins_app(
    manager: AppManager, reader_ws: Client, admin_ws: Client
) -> None:
    seed(manager, access="admins")
    assert (
        code_of(await ask(reader_ws, "app_builder/app/page", app_id=APP))
        == "access_denied"
    )
    assert (await ask(admin_ws, "app_builder/app/page", app_id=APP))["success"]


def test_may_open_refuses_an_inactive_or_missing_user_and_system_users(
    manager: AppManager,
) -> None:
    rec = record(APP, access="everyone")
    assert not manager.may_open(rec, None)
    assert not manager.may_open(rec, MockUser(is_active=False))
    assert not manager.may_open(rec, MockUser(system_generated=True))
    assert manager.may_open(rec, MockUser())


# ---- entity facts


async def test_entities_carry_the_registry_facts_of_covered_entities(
    hass: HomeAssistant, manager: AppManager, reader_ws: Client
) -> None:
    from homeassistant.helpers import floor_registry as fr

    seed(manager, reads=["light.*", "sensor.plain"])
    config = _house(hass)
    floor = fr.async_get(hass).async_create("Ground")
    area = ar.async_get(hass).async_create("Hall", floor_id=floor.floor_id)
    label = lr.async_get(hass).async_create("Night")
    device = dr.async_get(hass).async_get_or_create(
        config_entry_id=config.entry_id, identifiers={("test", "d1")}, name="Hall Lamp"
    )
    dr.async_get(hass).async_update_device(device.id, area_id=area.id)
    registry = er.async_get(hass)
    entry = registry.async_get_or_create(
        "light",
        "test",
        "lamp",
        suggested_object_id="lamp",
        config_entry=config,
        device_id=device.id,
        original_name="Hall Lamp Brightness",
        original_device_class="light",
    )
    registry.async_update_entity(
        entry.entity_id, labels={label.label_id}, hidden_by=er.RegistryEntryHider.USER
    )
    hass.states.async_set("light.lamp", "on")
    hass.states.async_set(
        "sensor.plain", "1", {"friendly_name": "Plain", "unit_of_measurement": "W"}
    )

    reply = await ask(reader_ws, "app_builder/app/entities", app_id=APP)
    facts = reply["result"]
    lamp, plain = facts["entities"]
    assert lamp["entity_id"] == "light.lamp"
    assert lamp["name"] == "Brightness"
    assert lamp["device_name"] == "Hall Lamp"
    assert lamp["area_id"] == area.id
    assert lamp["floor_id"] == floor.floor_id
    assert lamp["labels"] == [label.label_id]
    assert lamp["hidden"] is True
    assert plain["name"] == "Plain"
    assert plain["unit"] == "W"
    assert facts["areas"] == [
        {"area_id": area.id, "name": "Hall", "floor_id": floor.floor_id}
    ]
    assert facts["floors"] == [
        {"floor_id": floor.floor_id, "name": "Ground", "level": None}
    ]
    assert facts["labels"] == [{"label_id": label.label_id, "name": "Night"}]


async def test_entities_stop_when_the_subscription_ends(
    hass: HomeAssistant, manager: AppManager, reader_ws: Client
) -> None:
    seed(manager, reads=["light.*"])
    reply = await ask(reader_ws, "app_builder/app/entities", app_id=APP)
    await reader_ws.receive_json()
    await reader_ws.send_json_auto_id(
        {"type": "unsubscribe_events", "subscription": reply["id"]}
    )
    assert (await reader_ws.receive_json())["success"]
    er.async_get(hass).async_get_or_create(
        "light", "test", "x", suggested_object_id="x"
    )
    await hass.async_block_till_done()
    assert (await ask(reader_ws, "app_builder/app/page", app_id=APP))["success"]


async def test_entities_are_not_sent_after_the_app_is_gone(
    hass: HomeAssistant, manager: AppManager, reader_ws: Client
) -> None:
    seed(manager, reads=["light.*"])
    await ask(reader_ws, "app_builder/app/entities", app_id=APP)
    await reader_ws.receive_json()
    del manager.apps[APP]
    er.async_get(hass).async_get_or_create(
        "light", "test", "y", suggested_object_id="y"
    )
    await hass.async_block_till_done()
    async_fire_time_changed(hass, dt_util.utcnow() + timedelta(seconds=2))
    await hass.async_block_till_done()
    manager.apps[APP] = record(APP)
    assert (await ask(reader_ws, "app_builder/app/page", app_id=APP))["success"]
