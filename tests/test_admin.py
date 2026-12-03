"""The admin commands the builder sends: upload, publish, unpublish, access, owned, activity, issues."""

import base64
from typing import Any
from unittest.mock import patch

import pytest
from homeassistant.auth.const import GROUP_ID_ADMIN
from homeassistant.const import EVENT_HOMEASSISTANT_FINAL_WRITE
from homeassistant.core import HomeAssistant
from homeassistant.helpers import issue_registry as ir
from pytest_homeassistant_custom_component.common import MockUser, async_mock_service

from custom_components.app_builder.const import DOMAIN
from custom_components.app_builder.integrity import HEAD_PREFIX
from custom_components.app_builder.manager import MAX_CHUNK, AppManager

from .conftest import ask, code_of
from .helpers import chunks, digest, load_owned, page, record

Client = Any
OWNED = {
    "entity_id": "automation.ab_clock_morning",
    "kind": "automation",
    "unique_id": "ab_clock_morning",
    "item_id": "1",
}


def manifest(**access: Any) -> dict[str, Any]:
    base: dict[str, Any] = {"reads": ["light.*"], "calls": ["light.turn_on"]}
    base.update(access)
    return {"access": base}


def message(admin: MockUser, html: str, **over: Any) -> dict[str, Any]:
    msg: dict[str, Any] = {
        "app_id": "clock",
        "version": 1,
        "name": "Clock",
        "icon": "mdi:clock",
        "manifest": manifest(),
        "grants": [],
        "access": "everyone",
        "users": [],
        "owned": [],
        "upload_id": "up",
        "sha256": digest(html),
        "size": len(html.encode()),
        "acting_user_id": admin.id,
    }
    msg.update(over)
    return msg


async def push(
    client: Client, html: str, upload_id: str = "up", size: int = 40
) -> None:
    parts = chunks(html, size)
    for seq, part in enumerate(parts):
        reply = await ask(
            client,
            "app_builder/admin/upload",
            upload_id=upload_id,
            seq=seq,
            data=part,
            last=seq == len(parts) - 1,
        )
        assert reply["success"], reply


async def publish(
    client: Client, admin: MockUser, html: str | None = None, **over: Any
) -> dict[str, Any]:
    html = page() if html is None else html
    await push(client, html, over.get("upload_id", "up"))
    return await ask(
        client, "app_builder/admin/publish", **message(admin, html, **over)
    )


# ---- upload


async def test_upload_counts_the_bytes_received(
    admin_ws: Client, manager: AppManager
) -> None:
    first = await ask(
        admin_ws,
        "app_builder/admin/upload",
        upload_id="a",
        seq=0,
        data=base64.b64encode(b"abc").decode(),
        last=False,
    )
    second = await ask(
        admin_ws,
        "app_builder/admin/upload",
        upload_id="a",
        seq=1,
        data=base64.b64encode(b"de").decode(),
        last=True,
    )
    assert first["result"] == {"received": 3}
    assert second["result"] == {"received": 5}


async def test_upload_refuses_chunks_out_of_order_or_twice_or_after_the_last(
    admin_ws: Client, manager: AppManager
) -> None:
    data = base64.b64encode(b"abc").decode()
    fields = {"upload_id": "a", "data": data, "last": False}
    skipped = await ask(admin_ws, "app_builder/admin/upload", seq=1, **fields)
    assert code_of(skipped) == "upload_incomplete"
    assert (await ask(admin_ws, "app_builder/admin/upload", seq=0, **fields))["success"]
    repeated = await ask(admin_ws, "app_builder/admin/upload", seq=0, **fields)
    assert code_of(repeated) == "upload_incomplete"
    await ask(admin_ws, "app_builder/admin/upload", seq=1, **{**fields, "last": True})
    after = await ask(admin_ws, "app_builder/admin/upload", seq=2, **fields)
    assert code_of(after) == "upload_incomplete"


async def test_upload_refuses_text_that_is_not_base64(
    admin_ws: Client, manager: AppManager
) -> None:
    reply = await ask(
        admin_ws,
        "app_builder/admin/upload",
        upload_id="a",
        seq=0,
        data="not base64!",
        last=True,
    )
    assert code_of(reply) == "upload_incomplete"


async def test_upload_refuses_a_chunk_over_1_mib(
    admin_ws: Client, manager: AppManager
) -> None:
    reply = await ask(
        admin_ws,
        "app_builder/admin/upload",
        upload_id="a",
        seq=0,
        data=base64.b64encode(b"x" * (MAX_CHUNK + 1)).decode(),
        last=True,
    )
    assert code_of(reply) == "too_large"


async def test_upload_refuses_a_page_over_16_mib_and_drops_it(
    admin_ws: Client, manager: AppManager
) -> None:
    data = base64.b64encode(b"x" * 1000).decode()
    with patch("custom_components.app_builder.manager.MAX_PAGE", 1500):
        first = await ask(
            admin_ws,
            "app_builder/admin/upload",
            upload_id="a",
            seq=0,
            data=data,
            last=False,
        )
        second = await ask(
            admin_ws,
            "app_builder/admin/upload",
            upload_id="a",
            seq=1,
            data=data,
            last=True,
        )
    assert first["success"]
    assert code_of(second) == "too_large"
    assert "a" not in manager._uploads


async def test_an_idle_upload_expires(admin_ws: Client, manager: AppManager) -> None:
    data = base64.b64encode(b"abc").decode()
    await ask(
        admin_ws,
        "app_builder/admin/upload",
        upload_id="a",
        seq=0,
        data=data,
        last=False,
    )
    manager._uploads["a"].touched -= 601
    reply = await ask(
        admin_ws, "app_builder/admin/upload", upload_id="a", seq=1, data=data, last=True
    )
    assert code_of(reply) == "upload_incomplete"


# ---- publish


async def test_publish_stores_the_app_and_registers_its_panel(
    hass: HomeAssistant,
    hass_storage: dict[str, Any],
    hass_admin_user: MockUser,
    admin_ws: Client,
    reader_ws: Client,
    manager: AppManager,
) -> None:
    html = page("<p>clock</p>")
    await load_owned(hass, {"ab_clock_morning": [{"delay": {"seconds": 1}}]})
    reply = await publish(
        admin_ws,
        hass_admin_user,
        html,
        manifest=manifest(owns=[OWNED["entity_id"]]),
        owned=[OWNED],
    )
    assert reply["success"], reply
    rec = reply["result"]
    assert rec["app_id"] == "clock"
    assert rec["url_path"] == "ab-clock"
    assert rec["sha256"] == digest(html)
    assert rec["published_by"] == hass_admin_user.id
    assert rec["grants"] == []
    assert manager.apps["clock"] == rec

    panel = hass.data["frontend_panels"]["ab-clock"]
    assert panel.sidebar_title == "Clock"
    assert panel.sidebar_icon == "mdi:clock"
    assert not panel.require_admin
    assert panel.config["_panel_custom"]["name"] == "app-builder-panel"

    assert hass_storage["app_builder.page.clock"]["data"] == {"html": html}
    assert hass_storage["app_builder.apps"]["data"]["apps"]["clock"] == rec
    page_reply = await ask(reader_ws, "app_builder/app/page", app_id="clock")
    assert page_reply["result"]["html"] == html
    assert (await ask(admin_ws, "app_builder/admin/get", app_id="clock"))[
        "result"
    ] == rec
    listing = await ask(admin_ws, "app_builder/admin/list")
    assert listing["result"] == {"apps": [rec]}


async def test_publish_again_replaces_the_version(
    hass_admin_user: MockUser, admin_ws: Client, manager: AppManager
) -> None:
    await publish(admin_ws, hass_admin_user)
    second = page("<p>two</p>")
    await push(admin_ws, second, "two")
    reply = await ask(
        admin_ws,
        "app_builder/admin/publish",
        **message(hass_admin_user, second, version=2, upload_id="two"),
    )
    assert reply["result"]["version"] == 2
    assert manager.apps["clock"]["version"] == 2
    assert await manager.async_page("clock") == second


async def test_publish_admins_only_app_needs_an_admin_in_the_sidebar(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    admin_ws: Client,
    manager: AppManager,
) -> None:
    await publish(admin_ws, hass_admin_user, access="admins")
    panel = hass.data["frontend_panels"]["ab-clock"]
    assert panel.require_admin
    assert panel.sidebar_default_visible


async def test_publish_refuses_an_upload_that_is_missing_or_unfinished(
    hass_admin_user: MockUser, admin_ws: Client, manager: AppManager
) -> None:
    html = page()
    missing = await ask(
        admin_ws, "app_builder/admin/publish", **message(hass_admin_user, html)
    )
    assert code_of(missing) == "upload_incomplete"
    await ask(
        admin_ws,
        "app_builder/admin/upload",
        upload_id="up",
        seq=0,
        data=base64.b64encode(html.encode()).decode(),
        last=False,
    )
    open_ = await ask(
        admin_ws, "app_builder/admin/publish", **message(hass_admin_user, html)
    )
    assert code_of(open_) == "upload_incomplete"


async def test_publish_refuses_an_upload_that_does_not_match_its_digest(
    hass_admin_user: MockUser, admin_ws: Client, manager: AppManager
) -> None:
    html = page()
    await push(admin_ws, html)
    wrong_hash = await ask(
        admin_ws,
        "app_builder/admin/publish",
        **message(hass_admin_user, html, sha256="0" * 64),
    )
    wrong_size = await ask(
        admin_ws,
        "app_builder/admin/publish",
        **message(hass_admin_user, html, size=len(html) + 1),
    )
    assert code_of(wrong_hash) == "upload_incomplete"
    assert code_of(wrong_size) == "upload_incomplete"
    assert manager.apps == {}


BAD_PAGES = {
    "no doctype": f"<html><head>{HEAD_PREFIX}</head></html>",
    "doctype but a different head": "<!doctype html><html><head><title>t</title></head></html>",
    "head with an attribute": f'<!doctype html><html><head lang="en">{HEAD_PREFIX}</head></html>',
    "html with an attribute": f'<!doctype html><html lang="en"><head>{HEAD_PREFIX}</head></html>',
    "upper-case doctype": f"<!DOCTYPE html><html><head>{HEAD_PREFIX}</head></html>",
    "a comment first": f"<!-- x --><!doctype html><html><head>{HEAD_PREFIX}</head></html>",
    "a script first": f"<script>1</script><!doctype html><html><head>{HEAD_PREFIX}</head></html>",
    "whitespace first": f"\n<!doctype html><html><head>{HEAD_PREFIX}</head></html>",
    "a byte order mark first": f"\ufeff<!doctype html><html><head>{HEAD_PREFIX}</head></html>",
    "a looser policy": f"<!doctype html><html><head>{HEAD_PREFIX.replace('none', 'self', 1)}</head></html>",
    "no head at all": "<html><body>no head at all</body></html>",
}


async def test_publish_refuses_every_page_that_does_not_start_with_the_head_prefix(
    hass_admin_user: MockUser, admin_ws: Client, manager: AppManager
) -> None:
    for number, (why, html) in enumerate(BAD_PAGES.items()):
        reply = await publish(admin_ws, hass_admin_user, html, upload_id=f"up{number}")
        assert code_of(reply) == "page_rejected", why
    assert manager.apps == {}
    assert manager._pages == {}


async def test_publish_accepts_a_page_as_the_composer_writes_it(
    hass_admin_user: MockUser, admin_ws: Client, manager: AppManager
) -> None:
    assert (await publish(admin_ws, hass_admin_user, page("x", ["go()"])))["success"]


async def test_publish_refuses_a_page_that_is_not_utf8(
    hass_admin_user: MockUser, admin_ws: Client, manager: AppManager
) -> None:
    raw = b"\xff\xfe\x00"
    await ask(
        admin_ws,
        "app_builder/admin/upload",
        upload_id="up",
        seq=0,
        data=base64.b64encode(raw).decode(),
        last=True,
    )
    import hashlib

    reply = await ask(
        admin_ws,
        "app_builder/admin/publish",
        **message(hass_admin_user, "", sha256=hashlib.sha256(raw).hexdigest(), size=3),
    )
    assert code_of(reply) == "page_rejected"


LOCK_MANIFEST = {
    "access": {
        "reads": ["lock.front_door"],
        "calls": ["lock.unlock"],
        "sensitive": ["lock.front_door"],
    },
    "grant": {"text": "Unlocks the <code>front door</code>", "err": "Cannot unlock"},
}


async def test_publish_refuses_a_missing_grant(
    hass_admin_user: MockUser, admin_ws: Client, manager: AppManager
) -> None:
    reply = await publish(admin_ws, hass_admin_user, manifest=LOCK_MANIFEST, grants=[])
    assert code_of(reply) == "grant_missing"
    assert "lock.front_door" in reply["error"]["message"]
    assert manager.apps == {}


async def test_publish_keeps_only_the_grants_it_needs(
    hass_admin_user: MockUser, admin_ws: Client, manager: AppManager
) -> None:
    grants = [
        {"item": "lock.front_door", "by": hass_admin_user.id, "at": "now"},
        {"item": "camera.porch", "by": hass_admin_user.id, "at": "now"},
    ]
    reply = await publish(
        admin_ws, hass_admin_user, manifest=LOCK_MANIFEST, grants=grants
    )
    assert reply["success"], reply
    assert [g["item"] for g in reply["result"]["grants"]] == ["lock.front_door"]


async def test_publish_refuses_an_owned_id_outside_the_prefix(
    hass_admin_user: MockUser, admin_ws: Client, manager: AppManager
) -> None:
    outside = {**OWNED, "entity_id": "automation.morning"}
    reply = await publish(
        admin_ws,
        hass_admin_user,
        manifest=manifest(owns=["automation.morning"]),
        owned=[outside],
    )
    assert code_of(reply) == "owned_conflict"
    assert "ab_clock_" in reply["error"]["message"]
    assert manager.apps == {}


async def test_publish_refuses_owns_outside_the_prefix_even_without_owned_entries(
    hass_admin_user: MockUser, admin_ws: Client, manager: AppManager
) -> None:
    reply = await publish(
        admin_ws, hass_admin_user, manifest=manifest(owns=["input_boolean.mine"])
    )
    assert code_of(reply) == "owned_conflict"


async def test_publish_refuses_an_owned_entry_not_in_owns(
    hass_admin_user: MockUser, admin_ws: Client, manager: AppManager
) -> None:
    reply = await publish(admin_ws, hass_admin_user, owned=[OWNED])
    assert code_of(reply) == "owned_conflict"
    assert "not in access.owns" in reply["error"]["message"]


async def test_publish_refuses_an_app_id_whose_name_prefix_contains_anothers(
    hass_admin_user: MockUser, admin_ws: Client, manager: AppManager
) -> None:
    assert (await publish(admin_ws, hass_admin_user, app_id="kitchen-run"))["success"]
    reply = await publish(admin_ws, hass_admin_user, app_id="kitchen", upload_id="up2")
    assert code_of(reply) == "owned_conflict"
    assert "start one another" in reply["error"]["message"]
    assert list(manager.apps) == ["kitchen-run"]


async def test_publish_refuses_an_entity_owned_by_another_app(
    hass_admin_user: MockUser, admin_ws: Client, manager: AppManager
) -> None:
    taken = {**OWNED, "entity_id": "automation.ab_clock_two_x"}
    manager.apps["clock-two"] = record(
        "clock-two", owns=["automation.ab_clock_two_x"], owned=[taken]
    )
    reply = await publish(
        admin_ws,
        hass_admin_user,
        manifest=manifest(owns=["automation.ab_clock_two_x"]),
        owned=[taken],
    )
    assert code_of(reply) == "owned_conflict"
    assert "clock-two" in reply["error"]["message"]


async def test_publish_refuses_an_owned_unique_id_another_app_holds(
    hass_admin_user: MockUser, admin_ws: Client, manager: AppManager
) -> None:
    """The same unique id under another app's entity id: no prefix or owns check sees it."""
    manager.apps["porch"] = record(
        "porch",
        owns=["automation.ab_porch_x"],
        owned=[{**OWNED, "entity_id": "automation.ab_porch_x"}],
    )
    reply = await publish(
        admin_ws,
        hass_admin_user,
        manifest=manifest(owns=[OWNED["entity_id"]]),
        owned=[OWNED],
    )
    assert code_of(reply) == "owned_conflict"
    assert "belongs to the app `porch`" in reply["error"]["message"], reply


@pytest.mark.parametrize(
    ("over", "text"),
    [
        ({"app_id": "Bad_Id"}, "kebab-case"),
        ({"app_id": "a" * 41}, "kebab-case"),
        ({"manifest": {}}, "manifest.access is missing"),
        ({"manifest": {"access": {"reads": "light.*"}}}, "list of text"),
        ({"manifest": {"access": {"stores": ["x"]}}}, "stores"),
        ({"manifest": manifest(reads=["nonsense"])}, "nonsense"),
        ({"manifest": manifest(calls=["light.nothing"])}, "not a service"),
        ({"manifest": manifest(calls=["bad"])}, "not a service"),
        ({"manifest": manifest(internet=["203.0.113.1"])}, "bare host"),
        ({"manifest": manifest(owns=["light.x"])}, "owns automations"),
        # Every state with calls that act on entities: the grant covers it (M1).
        ({"manifest": manifest(reads=["*"])}, "`*` is sensitive"),
        ({"manifest": manifest(sensitive=["light.*"])}, "nothing here makes it"),
        (
            {"manifest": manifest(stores=[{"what": "", "scope": "x"}])},
            "scope",
        ),
        ({"manifest": {**manifest(), "grant": {"text": "x"}}}, "only for sensitive"),
        (
            {
                "manifest": {
                    **LOCK_MANIFEST,
                    "grant": {"text": "<b>bold</b>", "err": "x"},
                }
            },
            "markup",
        ),
        (
            {"manifest": {k: v for k, v in LOCK_MANIFEST.items() if k != "grant"}},
            "needs a `grant`",
        ),
    ],
)
async def test_publish_refuses_a_manifest_that_breaks_a_rule(
    hass_admin_user: MockUser,
    admin_ws: Client,
    manager: AppManager,
    over: dict[str, Any],
    text: str,
) -> None:
    reply = await publish(admin_ws, hass_admin_user, **over)
    assert code_of(reply) == "invalid_manifest"
    assert text in reply["error"]["message"]
    assert manager.apps == {}


async def test_publish_takes_a_phone_notify_service_no_phone_registered_as_sensitive(
    hass_admin_user: MockUser, admin_ws: Client, manager: AppManager
) -> None:
    phone = "notify.mobile_app_phone"
    reply = await publish(
        admin_ws, hass_admin_user, manifest=manifest(calls=[phone], reads=["person.*"])
    )
    assert code_of(reply) == "invalid_manifest"
    assert f"`{phone}` is sensitive" in reply["error"]["message"]
    reply = await publish(
        admin_ws,
        hass_admin_user,
        manifest={
            **manifest(calls=[phone], reads=["person.*"], sensitive=[phone]),
            "grant": {"text": "Sends a notification to your phone", "err": "Cannot"},
        },
        grants=[{"item": phone, "by": hass_admin_user.id, "at": "now"}],
        # The refused publish left the first upload unused.
        upload_id="up2",
    )
    assert reply["success"], reply


@pytest.mark.parametrize("who", ["unknown", "reader", "inactive"])
async def test_publish_refuses_an_acting_user_who_is_not_an_active_admin(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    hass_read_only_user: MockUser,
    admin_ws: Client,
    manager: AppManager,
    who: str,
) -> None:
    if who == "inactive":
        group = await hass.auth.async_get_group(GROUP_ID_ADMIN)
        acting = MockUser(is_active=False, groups=[group]).add_to_hass(hass)
        acting_id = acting.id
    else:
        acting_id = {"unknown": "nobody", "reader": hass_read_only_user.id}[who]
    html = page()
    await push(admin_ws, html)
    reply = await ask(
        admin_ws,
        "app_builder/admin/publish",
        **message(hass_admin_user, html, acting_user_id=acting_id),
    )
    assert code_of(reply) == "unauthorized"
    assert manager.apps == {}


# ---- unpublish, access and owned


async def test_unpublish_removes_everything_the_app_held(
    hass: HomeAssistant,
    hass_storage: dict[str, Any],
    hass_admin_user: MockUser,
    admin_ws: Client,
    manager: AppManager,
) -> None:
    await publish(
        admin_ws,
        hass_admin_user,
        manifest=manifest(stores=[{"what": "n", "scope": "shared"}]),
    )
    await ask(admin_ws, "app_builder/app/store/set", app_id="clock", what="n", value=1)
    await hass.async_block_till_done()
    reply = await ask(
        admin_ws,
        "app_builder/admin/unpublish",
        app_id="clock",
        acting_user_id=hass_admin_user.id,
    )
    assert reply["success"]
    assert manager.apps == {}
    assert "ab-clock" not in hass.data["frontend_panels"]
    assert "app_builder.page.clock" not in hass_storage
    assert hass_storage["app_builder.apps"]["data"]["apps"] == {}
    assert (await ask(admin_ws, "app_builder/app/page", app_id="clock"))["error"][
        "code"
    ] == "app_not_found"


async def test_unpublish_of_an_unknown_app_is_not_found(
    hass_admin_user: MockUser, admin_ws: Client, manager: AppManager
) -> None:
    reply = await ask(
        admin_ws,
        "app_builder/admin/unpublish",
        app_id="nothing",
        acting_user_id=hass_admin_user.id,
    )
    assert code_of(reply) == "app_not_found"


async def test_set_access_changes_who_may_open_the_app(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    hass_read_only_user: MockUser,
    admin_ws: Client,
    reader_ws: Client,
    manager: AppManager,
) -> None:
    await publish(admin_ws, hass_admin_user)
    reply = await ask(
        admin_ws,
        "app_builder/admin/set_access",
        app_id="clock",
        access="admins",
        users=[],
        acting_user_id=hass_admin_user.id,
    )
    assert reply["result"]["access"] == "admins"
    assert hass.data["frontend_panels"]["ab-clock"].require_admin
    assert (
        code_of(await ask(reader_ws, "app_builder/app/page", app_id="clock"))
        == "access_denied"
    )
    await ask(
        admin_ws,
        "app_builder/admin/set_access",
        app_id="clock",
        access="users",
        users=[hass_read_only_user.id],
        acting_user_id=hass_admin_user.id,
    )
    assert (await ask(reader_ws, "app_builder/app/page", app_id="clock"))["success"]
    assert not hass.data["frontend_panels"]["ab-clock"].sidebar_default_visible


async def test_set_access_of_an_unknown_app_is_not_found(
    hass_admin_user: MockUser, admin_ws: Client, manager: AppManager
) -> None:
    reply = await ask(
        admin_ws,
        "app_builder/admin/set_access",
        app_id="nothing",
        access="everyone",
        users=[],
        acting_user_id=hass_admin_user.id,
    )
    assert code_of(reply) == "app_not_found"


async def test_set_owned_replaces_the_owned_entries(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    admin_ws: Client,
    manager: AppManager,
) -> None:
    await load_owned(hass, {"ab_clock_morning": [{"delay": {"seconds": 1}}]})
    await publish(
        admin_ws, hass_admin_user, manifest=manifest(owns=[OWNED["entity_id"]])
    )
    reply = await ask(
        admin_ws,
        "app_builder/admin/set_owned",
        app_id="clock",
        owned=[OWNED],
        acting_user_id=hass_admin_user.id,
    )
    assert reply["result"]["owned"] == [OWNED]
    assert manager.apps["clock"]["owned"] == [OWNED]


async def test_set_owned_refuses_an_id_outside_the_prefix_or_the_domains(
    hass_admin_user: MockUser, admin_ws: Client, manager: AppManager
) -> None:
    await publish(
        admin_ws, hass_admin_user, manifest=manifest(owns=[OWNED["entity_id"]])
    )
    for entity_id in ("automation.other", "sensor.ab_clock_x"):
        reply = await ask(
            admin_ws,
            "app_builder/admin/set_owned",
            app_id="clock",
            owned=[{**OWNED, "entity_id": entity_id}],
            acting_user_id=hass_admin_user.id,
        )
        assert code_of(reply) == "owned_conflict", entity_id
    assert manager.apps["clock"]["owned"] == []


# ---- activity


async def test_activity_lists_allowed_and_refused_operations_newest_first(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    hass_read_only_user: MockUser,
    admin_ws: Client,
    reader_ws: Client,
    manager: AppManager,
) -> None:
    await publish(admin_ws, hass_admin_user)
    hass.states.async_set("light.kitchen", "off")
    async_mock_service(hass, "light", "turn_on")
    target = {"entity_id": "light.kitchen"}
    await ask(
        reader_ws,
        "app_builder/app/call",
        app_id="clock",
        domain="light",
        service="turn_on",
        target=target,
    )
    await ask(
        reader_ws,
        "app_builder/app/call",
        app_id="clock",
        domain="light",
        service="turn_off",
        target=target,
    )
    reply = await ask(admin_ws, "app_builder/admin/activity", app_id="clock")
    entries = reply["result"]["entries"]
    assert [(e["op"], e["item"], e["result"], e["code"]) for e in entries] == [
        ("call", "light.turn_off", "refused", "outside_manifest"),
        ("call", "light.turn_on", "allowed", None),
    ]
    assert entries[0]["user_id"] == hass_read_only_user.id
    assert entries[1]["targets"] == ["light.kitchen"]
    limited = await ask(admin_ws, "app_builder/admin/activity", app_id="clock", limit=1)
    assert len(limited["result"]["entries"]) == 1


async def test_activity_keeps_the_last_hundred_and_saves_them(
    hass: HomeAssistant,
    hass_storage: dict[str, Any],
    hass_read_only_user: MockUser,
    manager: AppManager,
) -> None:
    manager.apps["clock"] = record("clock")
    for i in range(130):
        manager.record_activity(
            "clock", hass_read_only_user, "call", f"x.{i}", [], None
        )
    assert len(manager.activity("clock", 1000)) == 100
    assert manager.activity("clock", 1)[0]["item"] == "x.129"
    # The save is delayed 30 s; Home Assistant writes what is pending when it stops.
    hass.bus.async_fire(EVENT_HOMEASSISTANT_FINAL_WRITE)
    await hass.async_block_till_done()
    assert len(hass_storage["app_builder.activity.clock"]["data"]["entries"]) == 100


async def test_activity_of_an_unknown_app_is_not_found(
    admin_ws: Client, manager: AppManager
) -> None:
    reply = await ask(admin_ws, "app_builder/admin/activity", app_id="nothing")
    assert code_of(reply) == "app_not_found"


async def test_activity_loads_the_saved_log_on_start(
    hass: HomeAssistant, hass_storage: dict[str, Any], entry: Any, catalogue: None
) -> None:
    hass_storage["app_builder.apps"] = {
        "version": 1,
        "key": "app_builder.apps",
        "data": {"apps": {"clock": record("clock")}},
    }
    saved = {"at": "t", "op": "call", "item": "light.turn_on", "result": "allowed"}
    hass_storage["app_builder.activity.clock"] = {
        "version": 1,
        "key": "app_builder.activity.clock",
        "data": {"entries": [saved]},
    }
    entry.add_to_hass(hass)
    assert await hass.config_entries.async_setup(entry.entry_id)
    assert entry.runtime_data.manager.activity("clock", 10) == [saved]


# ---- issues


async def test_issue_create_and_delete(
    hass: HomeAssistant, admin_ws: Client, manager: AppManager
) -> None:
    reply = await ask(
        admin_ws,
        "app_builder/admin/issue/create",
        issue_id="disk_full",
        placeholders={"free": "100 MB"},
    )
    assert reply["success"]
    issue = ir.async_get(hass).async_get_issue(DOMAIN, "disk_full")
    assert issue is not None
    assert issue.severity is ir.IssueSeverity.ERROR
    assert issue.translation_placeholders == {"free": "100 MB"}
    await ask(admin_ws, "app_builder/admin/issue/delete", issue_id="disk_full")
    assert ir.async_get(hass).async_get_issue(DOMAIN, "disk_full") is None


async def test_issue_create_refuses_an_issue_id_it_does_not_know(
    admin_ws: Client, manager: AppManager
) -> None:
    reply = await ask(admin_ws, "app_builder/admin/issue/create", issue_id="anything")
    assert code_of(reply) == "invalid_format"


# ---- every admin command refuses a non-admin


ADMIN_COMMANDS: list[tuple[str, dict[str, Any]]] = [
    ("list", {}),
    ("get", {"app_id": "kitchen"}),
    ("upload", {"upload_id": "u", "seq": 0, "data": "", "last": True}),
    (
        "publish",
        {
            "app_id": "kitchen",
            "version": 1,
            "name": "K",
            "icon": "mdi:x",
            "manifest": {},
            "grants": [],
            "access": "everyone",
            "users": [],
            "owned": [],
            "upload_id": "u",
            "sha256": "0" * 64,
            "size": 0,
            "acting_user_id": "x",
        },
    ),
    ("unpublish", {"app_id": "kitchen", "acting_user_id": "x"}),
    (
        "set_access",
        {"app_id": "kitchen", "access": "everyone", "users": [], "acting_user_id": "x"},
    ),
    ("set_owned", {"app_id": "kitchen", "owned": [], "acting_user_id": "x"}),
    (
        "judge",
        {
            "app_id": "kitchen",
            "acting_user_id": "x",
            "manifest": {},
            "grants": [],
            "access": "everyone",
            "users": [],
            "effect": {"kind": "read", "entity_id": "lock.front_door"},
        },
    ),
    ("activity", {"app_id": "kitchen"}),
    ("issue/create", {"issue_id": "disk_full"}),
    ("issue/delete", {"issue_id": "disk_full"}),
]


@pytest.mark.parametrize(
    ("name", "fields"), ADMIN_COMMANDS, ids=[c[0] for c in ADMIN_COMMANDS]
)
async def test_admin_command_is_refused_for_a_non_admin(
    hass: HomeAssistant,
    reader_ws: Client,
    manager: AppManager,
    name: str,
    fields: dict[str, Any],
) -> None:
    manager.apps["kitchen"] = record("kitchen")
    before = dict(manager.apps)
    reply = await ask(reader_ws, f"app_builder/admin/{name}", **fields)
    assert code_of(reply) == "unauthorized"
    assert manager.apps == before
    assert manager._uploads == {}
    assert ir.async_get(hass).async_get_issue(DOMAIN, "disk_full") is None


def test_every_admin_command_is_in_the_refusal_table() -> None:
    from custom_components.app_builder.websocket import COMMANDS

    admin = sorted(
        c.__name__.removeprefix("ws_admin_").replace("issue_", "issue/")
        for c in COMMANDS
        if c.__name__.startswith("ws_admin_")
    )
    assert admin == sorted(name for name, _ in ADMIN_COMMANDS)


# ---- sensitivity by live device class, and the catalogue rules


def door_manifest(*, listed: bool) -> dict[str, Any]:
    access: dict[str, Any] = {
        "reads": ["cover.main_door"],
        "calls": ["cover.open_cover"],
    }
    out: dict[str, Any] = {"access": access}
    if listed:
        access["sensitive"] = ["cover.main_door"]
        out["grant"] = {"text": "Opens the <code>main door</code>", "err": "No"}
    return out


GRANT = [{"item": "cover.main_door", "by": "admin", "at": "now"}]


async def test_publish_accepts_a_cover_whose_live_class_is_garage_when_listed(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    admin_ws: Client,
    manager: AppManager,
) -> None:
    hass.states.async_set("cover.main_door", "closed", {"device_class": "garage"})
    reply = await publish(
        admin_ws, hass_admin_user, manifest=door_manifest(listed=True), grants=GRANT
    )
    assert reply["success"], reply
    assert [g["item"] for g in reply["result"]["grants"]] == ["cover.main_door"]


async def test_publish_refuses_a_cover_whose_live_class_is_garage_when_not_listed(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    admin_ws: Client,
    manager: AppManager,
) -> None:
    hass.states.async_set("cover.main_door", "closed", {"device_class": "garage"})
    reply = await publish(
        admin_ws, hass_admin_user, manifest=door_manifest(listed=False)
    )
    assert code_of(reply) == "invalid_manifest"
    assert "`cover.main_door` is sensitive" in reply["error"]["message"]


async def test_publish_refuses_a_listed_cover_whose_live_class_is_a_blind(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    admin_ws: Client,
    manager: AppManager,
) -> None:
    hass.states.async_set("cover.main_door", "closed", {"device_class": "blind"})
    reply = await publish(
        admin_ws, hass_admin_user, manifest=door_manifest(listed=True), grants=GRANT
    )
    assert code_of(reply) == "invalid_manifest"
    assert "nothing here makes it sensitive" in reply["error"]["message"]


async def test_publish_checks_the_domain_and_device_class_of_a_read(
    hass_admin_user: MockUser, admin_ws: Client, manager: AppManager
) -> None:
    for number, (read, text) in enumerate(
        (
            ("toaster.*", "not an entity domain"),
            ("sensor.*[loud]", "not a sensor device class"),
        )
    ):
        reply = await publish(
            admin_ws,
            hass_admin_user,
            manifest=manifest(reads=[read], calls=[]),
            upload_id=f"d{number}",
        )
        assert code_of(reply) == "invalid_manifest"
        assert text in reply["error"]["message"]
    ok = await publish(
        admin_ws,
        hass_admin_user,
        manifest=manifest(reads=["sensor.*[temperature]"], calls=[]),
        upload_id="d9",
    )
    assert ok["success"], ok


async def test_publish_needs_requires_for_a_service_outside_core(
    hass_admin_user: MockUser, admin_ws: Client, manager: AppManager
) -> None:
    reply = await publish(
        admin_ws,
        hass_admin_user,
        manifest=manifest(reads=["light.*"], calls=["demo.pick"]),
    )
    assert code_of(reply) == "invalid_manifest"
    assert "add it to `requires`" in reply["error"]["message"]
    bad = await publish(
        admin_ws,
        hass_admin_user,
        manifest={**manifest(), "requires": ["light"]},
        upload_id="r2",
    )
    assert "not an integration with services outside core" in bad["error"]["message"]
    untyped = await publish(
        admin_ws,
        hass_admin_user,
        manifest={**manifest(), "requires": "demo"},
        upload_id="r3",
    )
    assert "requires is a list of text" in untyped["error"]["message"]
