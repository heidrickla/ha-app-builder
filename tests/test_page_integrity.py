"""The page integrity check (architecture section 7): at publish and whenever a stored page loads."""

from __future__ import annotations

import base64
import json
from http import HTTPStatus
from pathlib import Path
from typing import Any

import pytest
from homeassistant.components.repairs import DOMAIN as REPAIRS_DOMAIN
from homeassistant.core import HomeAssistant
from homeassistant.helpers import issue_registry as ir
from homeassistant.setup import async_setup_component
from pytest_homeassistant_custom_component.common import MockConfigEntry, MockUser
from pytest_homeassistant_custom_component.typing import ClientSessionGenerator

from custom_components.app_builder.const import DOMAIN
from custom_components.app_builder.integrity import (
    HEAD_PREFIX,
    PAGE_OPEN,
    SCRIPT_POLICY_OPEN,
    page_problem,
    sri,
)
from custom_components.app_builder.manager import AppManager

from .conftest import ask, code_of
from .helpers import page
from .test_admin import publish

Client = Any
# Written by addon/crates/harness/tests/pins.rs from the real composer.
COMPOSED = (Path(__file__).parent / "fixtures" / "composed_page.html").read_text(
    encoding="utf-8"
)
# The published page of the previous round: the prefix and the bootstrap, no script policy.
OLD = f'{PAGE_OPEN}{HEAD_PREFIX}<title>t</title></head><body><script type="text/ab-module">new RTCPeerConnection()</script></body></html>'


def policy_of(html: str) -> str:
    start = html.index(SCRIPT_POLICY_OPEN)
    return html[start : html.index('">', start) + 2]


def with_policy(html: str, policy: str) -> str:
    return html.replace(policy_of(html), policy, 1)


def add_hash(html: str, text: str) -> str:
    """The page with one more hash in its policy, so only the mutation under test is wrong."""
    old = policy_of(html)
    return with_policy(html, old[:-2] + f" '{sri(text.encode())}'" + '">')


def map_of(html: str) -> str:
    start = html.index('<script type="text/ab-importmap">') + len(
        '<script type="text/ab-importmap">'
    )
    return html[start : html.index("</script>", start)]


def rehashed_map(html: str, value: dict[str, Any]) -> str:
    """The page with another import map, its hash swapped into the policy."""
    old_text = map_of(html)
    new_text = json.dumps(value, separators=(",", ":"))
    out = html.replace(old_text, new_text, 1)
    return out.replace(f"'{sri(old_text.encode())}'", f"'{sri(new_text.encode())}'", 1)


def test_the_page_open_is_the_pinned_document_start() -> None:
    assert PAGE_OPEN == "<!doctype html><html><head>"
    assert COMPOSED.startswith(PAGE_OPEN)


def test_the_composers_page_passes() -> None:
    assert page_problem(COMPOSED) is None
    assert page_problem(page("<p>x</p>", ["go()"])) is None


def _module_url(html: str) -> str:
    return next(iter(json.loads(map_of(html))["imports"].values()))


BAD: dict[str, Any] = {
    "the previous round's page": lambda h: OLD,
    "no script policy": lambda h: h.replace(policy_of(h), "", 1),
    "strict-dynamic in the script policy": lambda h: with_policy(
        h, policy_of(h)[:-2] + " 'strict-dynamic'\">"
    ),
    "a host in the script policy": lambda h: with_policy(
        h, policy_of(h)[:-2] + ' http://127.0.0.1:8765">'
    ),
    "data: in the script policy": lambda h: with_policy(
        h, policy_of(h)[:-2] + ' data:">'
    ),
    "a script the composer did not mark": lambda h: h.replace(
        "<p>hi</p>", "<p>hi</p><script>go()</script>", 1
    ),
    "a module script": lambda h: h.replace(
        "<p>hi</p>", '<p>hi</p><script type="module">go()</script>', 1
    ),
    "a marked script the policy does not list": lambda h: h.replace(
        "<p>hi</p>", '<p>hi</p><script type="text/ab-module">go()</script>', 1
    ),
    "a second import map": lambda h: add_hash(
        h.replace(
            "<p>hi</p>",
            '<p>hi</p><script type="text/ab-importmap">{"imports":{"leakx":"http://127.0.0.1/x.js"}}</script>',
            1,
        ),
        '{"imports":{"leakx":"http://127.0.0.1/x.js"}}',
    ),
    "a host in the import map": lambda h: rehashed_map(
        h,
        {
            "imports": {"@app/x.js": "http://127.0.0.1/x.js"},
            "integrity": {"http://127.0.0.1/x.js": sri(b"")},
        },
    ),
    "a bare name in the import map": lambda h: rehashed_map(
        h,
        {
            "imports": {"leakx": "data:text/javascript;base64,"},
            "integrity": {"data:text/javascript;base64,": sri(b"")},
        },
    ),
    "scopes in the import map": lambda h: rehashed_map(
        h,
        {
            **json.loads(map_of(h)),
            "scopes": {"data:": {"leaky": "http://127.0.0.1/s.js"}},
        },
    ),
    "a module that does not match its integrity": lambda h: rehashed_map(
        h,
        {
            "imports": {
                "@app/x.js": "data:text/javascript;base64,"
                + base64.b64encode(b"go()").decode()
            },
            "integrity": {
                "data:text/javascript;base64,"
                + base64.b64encode(b"go()").decode(): sri(b"other()")
            },
        },
    ),
    "a module the policy does not list": lambda h: with_policy(
        h,
        policy_of(h).replace(
            f" '{json.loads(map_of(h))['integrity'][_module_url(h)]}'", "", 1
        ),
    ),
    "a comment opener inside a script": lambda h: add_hash(
        h.replace(
            "<p>hi</p>",
            '<p>hi</p><script type="text/ab-module">"<!--"</script>',
            1,
        ),
        '"<!--"',
    ),
    "a script end tag with a space": lambda h: (
        h[: h.rindex("</script>")] + "</script >"
    ),
    "a CR inside a script": lambda h: add_hash(
        h.replace(
            "<p>hi</p>", '<p>hi</p><script type="text/ab-module">a\r\nb</script>', 1
        ),
        "a\r\nb",
    ),
    "an upper-case script tag": lambda h: h.replace(
        "<p>hi</p>", "<p>hi</p><SCRIPT>go()</SCRIPT>", 1
    ),
    "a hash the page does not use": lambda h: add_hash(h, "unused()"),
}

# The check that must catch each change, so no check hides behind a later one.
FOLLOWS = "the script policy does not follow the head prefix"
NOT_HASHES = "the script policy lists something other than hashes"
UNMARKED = "the page has a script the composer did not mark"
NOT_EXACT = "the script policy does not list exactly the page's scripts and modules"
CHANGED = "a script in the page holds text the parser would change"
REASON: dict[str, str] = {
    "the previous round's page": FOLLOWS,
    "no script policy": FOLLOWS,
    "strict-dynamic in the script policy": NOT_HASHES,
    "a host in the script policy": NOT_HASHES,
    "data: in the script policy": NOT_HASHES,
    "a script the composer did not mark": UNMARKED,
    "a module script": UNMARKED,
    "an upper-case script tag": UNMARKED,
    "a marked script the policy does not list": NOT_EXACT,
    "a module the policy does not list": NOT_EXACT,
    "a hash the page does not use": NOT_EXACT,
    "a second import map": "the page has no import map or more than one",
    "a host in the import map": "the import map points `@app/x.js` at something other than a data: module",
    "a bare name in the import map": "the import map names `leakx`, which is not an app module",
    "scopes in the import map": "the import map has other keys than imports and integrity",
    "a module that does not match its integrity": "the module `@app/x.js` does not match its integrity",
    "a comment opener inside a script": CHANGED,
    "a CR inside a script": CHANGED,
    "a script end tag with a space": "a script in the page does not end with </script>",
}


@pytest.mark.parametrize("why", sorted(BAD))
def test_a_changed_page_is_refused(why: str) -> None:
    html = BAD[why](COMPOSED)
    assert html != COMPOSED
    assert page_problem(html) == REASON[why], why


EMBEDS = (
    '<link rel="stylesheet" href="https://x.test/a.css">',
    '<LINK rel="prefetch" href="/api/x">',
    '<iframe src="/api/x"></iframe>',
    "<Frame src=x>",
    '<object data="/api/x"></object>',
    '<EMBED src="/api/x">',
    '<portal src="https://x.test">',
    "<fencedframe></fencedframe>",
)


@pytest.mark.parametrize("element", EMBEDS)
def test_a_page_with_an_element_that_loads_another_resource_is_refused(
    element: str,
) -> None:
    html = COMPOSED.replace("<p>hi</p>", f"<p>hi</p>{element}", 1)
    assert html != COMPOSED
    assert page_problem(html) == "the page holds an element that loads another resource"


async def test_publish_refuses_a_page_with_a_second_import_map(
    hass_admin_user: MockUser, admin_ws: Client, manager: AppManager
) -> None:
    html = BAD["a second import map"](COMPOSED)
    reply = await publish(admin_ws, hass_admin_user, html)
    assert code_of(reply) == "page_rejected"
    assert manager.apps == {}


async def _store_page(
    manager: AppManager, hass_storage: dict[str, Any], html: str
) -> None:
    """Replace the stored page as an older integration would have left it."""
    hass_storage["app_builder.page.clock"] = {
        "version": 1,
        "minor_version": 1,
        "key": "app_builder.page.clock",
        "data": {"html": html},
    }
    manager._pages.pop("clock", None)


async def test_a_stored_page_from_before_the_checks_is_not_served_and_raises_a_repair(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    hass_storage: dict[str, Any],
    admin_ws: Client,
    manager: AppManager,
) -> None:
    assert (await publish(admin_ws, hass_admin_user, page()))["success"]
    await _store_page(manager, hass_storage, OLD)
    reply = await ask(admin_ws, "app_builder/app/page", app_id="clock")
    assert code_of(reply) == "page_rejected"
    issue = ir.async_get(hass).async_get_issue(DOMAIN, "page_needs_republish")
    assert issue is not None
    assert issue.translation_placeholders == {"app": "Clock"}
    assert issue.severity == ir.IssueSeverity.ERROR

    # Publishing again serves the new page and clears the issue.
    good = page("<p>again</p>")
    assert (await publish(admin_ws, hass_admin_user, good, upload_id="up2"))["success"]
    reply = await ask(admin_ws, "app_builder/app/page", app_id="clock")
    assert reply["result"]["html"] == good
    assert ir.async_get(hass).async_get_issue(DOMAIN, "page_needs_republish") is None


async def test_unpublishing_a_flagged_app_clears_its_repair(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    hass_storage: dict[str, Any],
    admin_ws: Client,
    manager: AppManager,
) -> None:
    assert (await publish(admin_ws, hass_admin_user, page()))["success"]
    await _store_page(manager, hass_storage, OLD)
    assert code_of(await ask(admin_ws, "app_builder/app/page", app_id="clock")) == (
        "page_rejected"
    )
    assert ir.async_get(hass).async_get_issue(DOMAIN, "page_needs_republish")
    reply = await ask(
        admin_ws,
        "app_builder/admin/unpublish",
        app_id="clock",
        acting_user_id=hass_admin_user.id,
    )
    assert reply["success"], reply
    assert ir.async_get(hass).async_get_issue(DOMAIN, "page_needs_republish") is None


# ---- the repair follows the stored pages


ISSUE = "page_needs_republish"


def _issue(hass: HomeAssistant) -> Any:
    return ir.async_get(hass).async_get_issue(DOMAIN, ISSUE)


async def _reload_over_an_old_page(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    hass_storage: dict[str, Any],
    admin_ws: Client,
    manager: AppManager,
    entry: MockConfigEntry,
) -> AppManager:
    assert (await publish(admin_ws, hass_admin_user, page()))["success"]
    await _store_page(manager, hass_storage, OLD)
    assert _issue(hass) is None
    assert await hass.config_entries.async_reload(entry.entry_id)
    await hass.async_block_till_done()
    return entry.runtime_data.manager  # type: ignore[no-any-return]


async def test_a_reload_raises_the_repair_for_a_stored_page_nobody_opened(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    hass_storage: dict[str, Any],
    admin_ws: Client,
    manager: AppManager,
    entry: MockConfigEntry,
) -> None:
    await _reload_over_an_old_page(
        hass, hass_admin_user, hass_storage, admin_ws, manager, entry
    )
    issue = _issue(hass)
    assert issue is not None
    assert issue.translation_placeholders == {"app": "Clock"}


async def test_publishing_again_clears_the_repair_without_opening_the_app(
    hass: HomeAssistant,
    hass_admin_user: MockUser,
    hass_storage: dict[str, Any],
    admin_ws: Client,
    manager: AppManager,
    entry: MockConfigEntry,
) -> None:
    await _reload_over_an_old_page(
        hass, hass_admin_user, hass_storage, admin_ws, manager, entry
    )
    assert _issue(hass) is not None
    assert (
        await publish(admin_ws, hass_admin_user, page("<p>again</p>"), upload_id="up2")
    )["success"]
    assert _issue(hass) is None


async def _fix(client: Any, body: dict[str, Any] | None = None, flow: str = "") -> Any:
    if not flow:
        response = await client.post(
            "/api/repairs/issues/fix", json={"handler": DOMAIN, "issue_id": ISSUE}
        )
    else:
        response = await client.post(f"/api/repairs/issues/fix/{flow}", json=body or {})
    assert response.status == HTTPStatus.OK
    return await response.json()


async def test_the_fix_flow_checks_the_page_again_and_the_issue_stays_while_it_fails(
    hass: HomeAssistant,
    hass_client: ClientSessionGenerator,
    hass_admin_user: MockUser,
    hass_storage: dict[str, Any],
    admin_ws: Client,
    manager: AppManager,
    entry: MockConfigEntry,
) -> None:
    assert await async_setup_component(hass, REPAIRS_DOMAIN, {})
    live = await _reload_over_an_old_page(
        hass, hass_admin_user, hass_storage, admin_ws, manager, entry
    )
    client = await hass_client()
    step = await _fix(client)
    assert step["type"] == "form"
    refused = await _fix(client, {}, step["flow_id"])
    assert refused["type"] == "abort"
    assert refused["reason"] == "still_failing"
    assert _issue(hass) is not None

    # The stored page is mended outside the builder: the flow reads it again and clears the issue.
    await _store_page(live, hass_storage, page("<p>fixed</p>"))
    live._pages["clock"] = OLD  # memory still holds the old text
    step = await _fix(client)
    done = await _fix(client, {}, step["flow_id"])
    assert done["type"] == "create_entry"
    assert _issue(hass) is None
    assert (await live.async_page("clock")) == page("<p>fixed</p>")
