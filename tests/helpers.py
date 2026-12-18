"""Builders shared by the enforcement, command and publish tests."""

from __future__ import annotations

import base64
import copy
import hashlib
import ipaddress
import socket
import uuid
from collections.abc import Iterable, Mapping
from typing import Any

from aiohttp.abc import AbstractResolver, ResolveResult
from homeassistant.core import HomeAssistant
from homeassistant.helpers import entity_registry as er
from homeassistant.setup import async_setup_component

from custom_components.app_builder.const import DOMAIN
from custom_components.app_builder.instances import instance_of
from custom_components.app_builder.integrity import (
    HEAD_PREFIX,
    PAGE_OPEN,
    SCRIPT_POLICY_OPEN,
    sri,
)
from custom_components.app_builder.manager import panel_path


def page(body: str = "<p>hello</p>", scripts: Iterable[str] = ()) -> str:
    """A page as the composer writes it: the prefix, the script policy, an empty import map and
    `scripts` as marked modules at the end."""
    map_text = '{"imports":{},"integrity":{}}'
    texts = [map_text, *scripts]
    policy = " ".join(f"'{sri(t.encode())}'" for t in texts)
    modules = "".join(f'<script type="text/ab-module">{t}</script>' for t in scripts)
    return (
        f'{PAGE_OPEN}{HEAD_PREFIX}{SCRIPT_POLICY_OPEN}{policy}">'
        f'<script type="text/ab-importmap">{map_text}</script>'
        f"<title>t</title></head><body>{body}{modules}</body></html>"
    )


def marked(hass: HomeAssistant, owned: Mapping[str, Any]) -> dict[str, Any]:
    """An owned record with the mark its entity's registry entry has now, as the add-on's
    broker fills it in for an item it made. An entry the integration did not mark (its id is
    not of the form the broker makes items under now) gets one first, as an earlier version
    marked every entry, which its app record then keeps."""
    registry = er.async_get(hass)
    entry = registry.async_get(owned["entity_id"])
    if entry is not None and instance_of(entry) is None:
        options = {**(entry.options.get(DOMAIN) or {}), "instance": uuid.uuid4().hex}
        entry = registry.async_update_entity_options(entry.entity_id, DOMAIN, options)
    return {**owned, "instance": instance_of(entry)}


def target_of(*domains: str) -> dict[str, Any]:
    """A service description whose target takes entities of these domains."""
    return {"fields": {}, "target": {"entity": [{"domain": list(domains)}]}}


def any_target() -> dict[str, Any]:
    return {"fields": {}, "target": {"entity": [{}]}}


DESCRIPTIONS: dict[str, dict[str, dict[str, Any]]] = {
    "light": {
        "turn_on": {
            "fields": {"brightness": {"selector": {"number": {}}}},
            "target": {"entity": [{"domain": ["light"]}]},
        },
        "turn_off": target_of("light"),
    },
    "lock": {"unlock": target_of("lock"), "lock": target_of("lock")},
    "alarm_control_panel": {"alarm_disarm": target_of("alarm_control_panel")},
    "cover": {"open_cover": target_of("cover"), "close_cover": target_of("cover")},
    "camera": {"turn_off": target_of("camera")},
    "homeassistant": {"restart": {"fields": {}}, "turn_on": any_target()},
    "weather": {
        "get_forecasts": {
            "fields": {"type": {"selector": {"select": {}}}},
            "target": {"entity": [{"domain": ["weather"]}]},
        }
    },
    "script": {"turn_on": target_of("script")},
    "automation": {"trigger": target_of("automation")},
    "persistent_notification": {"create": {"fields": {"message": {}}}},
    "notify": {"mobile_app_pixel": {"fields": {"message": {}, "title": {}}}},
    "demo": {
        "pick": {
            "fields": {
                "light": {"selector": {"entity": {"domain": "light"}}},
                "where": {"selector": {"target": {}}},
            }
        }
    },
}


def record(
    app_id: str = "kitchen",
    *,
    reads: Iterable[str] = (),
    calls: Iterable[str] = (),
    owns: Iterable[str] = (),
    internet: Iterable[str] = (),
    sensitive: Iterable[str] = (),
    stores: Iterable[dict[str, str]] = (),
    grants: Iterable[str] = (),
    access: str = "everyone",
    users: Iterable[str] = (),
    owned: Iterable[dict[str, str]] = (),
    name: str = "Kitchen",
) -> dict[str, Any]:
    """A stored app record, as publish writes it."""
    return {
        "app_id": app_id,
        "name": name,
        "icon": "mdi:chef-hat",
        "version": 1,
        "manifest": {
            "access": {
                "reads": list(reads),
                "calls": list(calls),
                "owns": list(owns),
                "internet": list(internet),
                "sensitive": list(sensitive),
                "stores": list(stores),
            }
        },
        "grants": [{"item": i, "by": "admin", "at": "now"} for i in grants],
        "access": access,
        "users": list(users),
        "owned": list(owned),
        "url_path": panel_path(app_id),
        "sha256": "0" * 64,
        "published_at": "2026-10-26T00:00:00+00:00",
        "published_by": "admin",
    }


def chunks(html: str, size: int) -> list[str]:
    """The page as base64 chunks of at most `size` bytes."""
    raw = html.encode()
    return [
        base64.b64encode(raw[i : i + size]).decode() for i in range(0, len(raw), size)
    ] or [""]


def digest(html: str) -> str:
    return hashlib.sha256(html.encode()).hexdigest()


# ---- what the class tests need to read from Home Assistant's service descriptions


def field_table(desc: dict[str, Any]) -> dict[str, tuple[str | None, dict[str, Any]]]:
    """Every field of a description as name to (selector type, selector config).

    Collapsed sections are flattened. A field with no selector has type None.
    """
    out: dict[str, tuple[str | None, dict[str, Any]]] = {}
    for name, spec in (desc.get("fields") or {}).items():
        if isinstance(spec, dict) and isinstance(spec.get("fields"), dict):
            out.update(field_table(spec))
            continue
        selector = spec.get("selector") if isinstance(spec, dict) else None
        if not selector:
            out[name] = (None, {})
            continue
        kind = next(iter(selector))
        out[name] = (kind, dict(selector[kind] or {}))
    return out


class StubResolver(AbstractResolver):
    """Resolves host names from a table; a name not in it takes `default`.

    `default` is what an unlisted name gets (one public address when None); an empty list
    makes it fail to resolve, as a name with no record does.
    """

    def __init__(
        self,
        names: dict[str, list[str]] | None = None,
        default: list[str] | None = None,
    ) -> None:
        self.names = dict(names or {})
        self.default = ["93.184.216.34"] if default is None else default
        self.asked: list[str] = []

    async def resolve(
        self, host: str, port: int = 0, family: int = 0
    ) -> list[ResolveResult]:
        self.asked.append(host)
        found = self.names.get(host, self.default)
        if not found:
            raise OSError(f"{host} does not resolve")
        return [
            ResolveResult(
                hostname=host,
                host=address,
                port=port,
                family=socket.AF_INET6 if ":" in address else socket.AF_INET,
                proto=0,
                flags=0,
            )
            for address in found
        ]

    async def close(self) -> None:
        return None


async def load_owned(
    hass: HomeAssistant,
    automations: Mapping[str, Any] | None = None,
    scripts: Mapping[str, Any] | None = None,
    legacy: Mapping[str, Any] | None = None,
) -> None:
    """Load automations and scripts as the builder writes them, by object id to action list.

    `legacy` automations keep their steps under the old `action` key. Each is a config
    Home Assistant loaded, so `hass.data[domain].get_entity(...)` has it.
    """
    entries = [
        {
            "id": slug,
            "alias": slug,
            "triggers": [{"trigger": "event", "event_type": "go"}],
            "actions": actions,
        }
        for slug, actions in (automations or {}).items()
    ] + [
        {
            "id": slug,
            "alias": slug,
            "trigger": [{"platform": "event", "event_type": "go"}],
            "action": actions,
        }
        for slug, actions in (legacy or {}).items()
    ]
    if entries:
        await _load(hass, "automation", entries)
    if scripts:
        await _load(hass, "script", {s: {"sequence": a} for s, a in scripts.items()})
    await hass.async_block_till_done()


# The automations and scripts the test home stores, by domain, as Home Assistant keeps them in
# automations.yaml and scripts.yaml. A reload reads them back (see `stored_config`).
STORED: dict[str, Any] = {}


async def _load(hass: HomeAssistant, domain: str, config: Any) -> None:
    """Store this config, then set the domain up or reload it when the home already has it."""
    STORED[domain] = copy.deepcopy(config)
    if domain not in hass.config.components:
        assert await async_setup_component(hass, domain, {domain: config})
        return
    await hass.services.async_call(domain, "reload", blocking=True)


def v4(number: int) -> str:
    """A dotted address built from its number, so no private literal sits in a file."""
    return str(ipaddress.IPv4Address(number))


def v6_tail(number: int) -> str:
    """The last two groups of an IPv6 address that embeds an IPv4 number."""
    return f"{number >> 16:x}:{number & 0xFFFF:x}"


# Every address the fetch resolver refuses, in each form it takes.
NON_PUBLIC = [
    "127.0.0.1",
    v4(0x0A000001),
    v4(0xAC100504),
    v4(0xC0A80101),
    "169.254.169.254",
    "100.64.0.1",
    "0.0.0.0",
    "224.0.0.1",
    "255.255.255.255",
    "::1",
    "::",
    "fe80::1",
    "fc00::1",
    "fec0::1",
    "ff02::1",
    "::ffff:127.0.0.1",
    f"::ffff:{v4(0x0A000001)}",
    "2002:7f00:1::",
    "64:ff9b::7f00:1",
    f"::ffff:0:{v6_tail(0x0A000001)}",
    f"::{v6_tail(0x0A000001)}",
    f"64:ff9b::{v6_tail(0x0A000001)}",
    f"64:ff9b:1::{v6_tail(0x0A000001)}",
    f"fe80::5efe:{v6_tail(0x0A000001)}",
    f"::200:5efe:{v6_tail(0xC0A80101)}",
    "2001:0:4136:e378:8000:63bf:3fff:fdd2",
]
