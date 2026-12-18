"""Published apps: records, pages, uploads, panels, sidebar entries, stores and activity."""

from __future__ import annotations

import asyncio
import base64
import binascii
import hashlib
import time
from collections import deque
from collections.abc import Iterable, Mapping
from dataclasses import dataclass, field
from enum import StrEnum
from typing import Any, Final

from aiohttp import ClientSession
from homeassistant.components import frontend
from homeassistant.const import Platform
from homeassistant.const import __version__ as HA_VERSION
from homeassistant.core import HomeAssistant
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers import entity_registry as er
from homeassistant.helpers import issue_registry as ir
from homeassistant.helpers.storage import Store
from homeassistant.loader import IntegrationNotFound, async_get_integration
from homeassistant.util import dt as dt_util

from . import gate as gates
from . import reads
from .const import CONF_BUILDER_URL, DOMAIN, INTEGRATION_VERSION
from .descriptions import home_descriptions
from .enforce import device_class_of, device_graph, reachable
from .errors import (
    ACCESS_DENIED,
    APP_NOT_FOUND,
    GRANT_MISSING,
    INVALID_MANIFEST,
    OWNED_CONFLICT,
    PAGE_REJECTED,
    TOO_LARGE,
    UNAUTHORIZED,
    UPLOAD_INCOMPLETE,
    AppError,
)
from .integrity import page_problem
from .limits import RateLimiter
from .repairs import async_create_builder_issue, async_delete_builder_issue
from .rules import (
    HELPER_DOMAINS,
    OWNABLE,
    Catalogue,
    ServiceInfo,
    access_errors,
    all_field_specs,
    catalogue_spec,
    flat_fields,
    grant_errors,
    is_kebab,
    owns_errors,
    parse_entity,
    parse_sel,
    requires_errors,
    target_domains,
)
from .store import AppStore
from .subscriptions import Subscriptions

MAX_CHUNK: Final = 1_048_576
MAX_PAGE: Final = 16 * 1024 * 1024
UPLOAD_TTL: Final = 600.0
MAX_VALUE: Final = 256 * 1024
ACTIVITY_KEEP: Final = 100
ACTIVITY_SAVE_DELAY: Final = 30
LIST_KEYS: Final = ("reads", "calls", "owns", "internet", "sensitive")
ACCESS_MODES: Final = ("admins", "everyone", "users")
PANEL_STATIC_URL: Final = "/app_builder_static"


@dataclass
class _Upload:
    data: bytearray = field(default_factory=bytearray)
    next_seq: int = 0
    complete: bool = False
    touched: float = 0.0


def panel_path(app_id: str) -> str:
    return f"ab-{app_id}"


def _with_panel(value: Any, path: str) -> dict[str, Any]:
    """The user's sidebar with the panel listed, unless the user hid it: a hidden panel is
    the user's choice, which the builder never undoes."""
    out = dict(value) if isinstance(value, dict) else {}
    if path in (out.get("hiddenPanels") or []):
        return out
    order = [p for p in (out.get("panelOrder") or []) if isinstance(p, str)]
    if path not in order:
        order.append(path)
    out["panelOrder"] = order
    return out


def _without_panel(value: Any, path: str) -> dict[str, Any]:
    out = dict(value) if isinstance(value, dict) else {}
    out["panelOrder"] = [p for p in (out.get("panelOrder") or []) if p != path]
    return out


async def _async_remove_store(store: Store[Any], empty: dict[str, Any]) -> None:
    # Store.async_remove takes no write lock, so a delayed save already under way could land
    # after it; a save first queues behind that write and consumes any pending data.
    await store.async_save(empty)
    await store.async_remove()


class AppManager:
    """Everything the integration holds about the apps it serves."""

    def __init__(
        self,
        hass: HomeAssistant,
        builder_url: str | None,
        store: AppStore,
        session: ClientSession,
    ) -> None:
        self.hass = hass
        self.builder_url = builder_url
        self.store = store
        self.session = session
        self.limiter = RateLimiter()
        self.subscriptions = Subscriptions(hass, self)
        self._activity_dirty: set[str] = set()
        self._values_dirty: set[str] = set()
        self._uploads: dict[str, _Upload] = {}
        self._pages: dict[str, str] = {}
        self._page_checked: dict[str, str] = {}
        self._page_failed: dict[str, str] = {}
        self._activity: dict[str, deque[dict[str, Any]]] = {}
        self._activity_stores: dict[str, Store[dict[str, Any]]] = {}
        self._values: dict[str, dict[str, Any]] = {}
        self._value_stores: dict[str, Store[dict[str, Any]]] = {}
        self._sidebar_failed: dict[str, str] = {}
        # One lock for publish, set_owned, set_access and unpublish: their checks and
        # their writes are one step.
        self._admin_lock = asyncio.Lock()
        # A token per live app, new at each first publish; a write that began under
        # another token (the app was unpublished, maybe republished) is dropped.
        self._tokens: dict[str, object] = {}

    # ---- lookup and access

    @property
    def apps(self) -> dict[str, dict[str, Any]]:
        return self.store.apps

    def get(self, app_id: str) -> dict[str, Any]:
        if (record := self.apps.get(app_id)) is None:
            raise AppError(APP_NOT_FOUND, f"no published app `{app_id}`")
        return record

    def may_open(self, record: Mapping[str, Any], user: Any) -> bool:
        """The per-app access setting applied to one user."""
        if user is None or not user.is_active:
            return False
        mode = record["access"]
        if mode == "admins":
            return bool(user.is_admin)
        if mode == "everyone":
            return not user.system_generated
        return user.id in record["users"]

    def require_access(self, record: Mapping[str, Any], user: Any) -> None:
        if not self.may_open(record, user):
            raise AppError(ACCESS_DENIED, "you may not open this app")

    async def require_admin_user(self, user_id: str) -> Any:
        """The acting person named by the builder: an active admin."""
        user = await self.hass.auth.async_get_user(user_id)
        if user is None or not user.is_active or not user.is_admin:
            raise AppError(UNAUTHORIZED, "acting_user_id is not an active admin")
        return user

    # ---- lifecycle

    async def async_load(self) -> None:
        """Read every stored app's activity log and check its page; setup stops here if one is unreadable."""
        for app_id in list(self.apps):
            await self._async_load_activity(app_id)
            await self._async_check_page(app_id)

    def recorded_marks(self) -> set[str]:
        """The registry marks the records hold: the items the broker made for an app."""
        return {
            mark
            for record in self.apps.values()
            for item in record["owned"]
            if isinstance(mark := item.get("instance"), str) and mark
        }

    def async_start(self) -> None:
        """Register every stored app's panel, and have the gate judge the owned runs."""
        for record in self.apps.values():
            self._register_panel(record)
        if (gate := self.gate) is not None:
            gate.attach(self)

    async def async_stop(self) -> None:
        """Close every subscription, remove the panels and write what is pending.

        The records stay in storage; with no entry loaded the gate holds nothing.
        """
        if (gate := self.gate) is not None and gate.manager is self:
            gate.detach()
        self.subscriptions.close_all()
        for app_id in self.apps:
            frontend.async_remove_panel(
                self.hass, panel_path(app_id), warn_if_unknown=False
            )
        self._uploads.clear()
        for app_id in sorted(self._activity_dirty):
            log = self._activity.get(app_id, ())
            await self._activity_store(app_id).async_save({"entries": list(log)})
        for app_id in sorted(self._values_dirty):
            await self._value_store(app_id).async_save(self._values[app_id])
        self._activity_dirty.clear()
        self._values_dirty.clear()

    def members_of(self, entity_id: str) -> list[str]:
        """What an entity's state is made from (a group's members, a template helper's
        reads), for the rules that take a member lookup."""
        return sorted(reads.entity_sources(self.hass, entity_id))

    @property
    def gate(self) -> gates.Gate | None:
        return gates.gate_of(self.hass)

    async def async_judge_owned(self) -> None:
        """Judge every owned automation and script now, rather than after the pause."""
        if (gate := self.gate) is not None:
            gate.changed()
            await gate.async_recompute()

    def entities_of(self, domain: str) -> list[str]:
        """Every known entity of a domain, from the states and the registry."""
        known = set(self.hass.states.async_entity_ids(domain))
        known.update(
            e.entity_id
            for e in er.async_get(self.hass).entities.values()
            if e.domain == domain
        )
        return sorted(known)

    # ---- pages and uploads

    def _page_store(self, app_id: str) -> Store[dict[str, str]]:
        # A page can be 16 MiB, so it is serialised off the event loop.
        return Store(
            self.hass, 1, f"{DOMAIN}.page.{app_id}", serialize_in_event_loop=False
        )

    async def _async_check_page(self, app_id: str) -> str:
        """The stored page, loaded and checked once per stored text; the issue follows."""
        html = self._pages.get(app_id)
        if html is None:
            data = await self._page_store(app_id).async_load()
            html = (data or {}).get("html", "")
            if app_id in self.apps:
                # A publish that finished while this loaded keeps its page.
                html = self._pages.setdefault(app_id, html)
        if app_id in self.apps and self._page_checked.get(app_id) is not html:
            self._page_checked[app_id] = html
            if page_problem(html) is None:
                self._page_failed.pop(app_id, None)
            else:
                self._page_failed[app_id] = self.apps[app_id]["name"]
            self._sync_page_issue()
        return html

    async def async_page(self, app_id: str) -> str:
        """The stored page, served only while it passes the publish-time integrity check."""
        html = await self._async_check_page(app_id)
        if app_id in self._page_failed:
            raise AppError(
                PAGE_REJECTED,
                "this app's page does not pass the page checks; an admin must publish it again",
            )
        return html

    async def async_recheck_pages(self) -> bool:
        """Read and check every stored page again; True when none fails."""
        async with self._admin_lock:
            self._pages.clear()
            self._page_checked.clear()
            self._page_failed.clear()
            for app_id in list(self.apps):
                await self._async_check_page(app_id)
            self._sync_page_issue()
            return not self._page_failed

    def _sync_page_issue(self) -> None:
        # A page stored before the current checks is not served; an admin republishes it.
        failed = {a: n for a, n in self._page_failed.items() if a in self.apps}
        self._page_failed = failed
        self._page_checked = {
            a: h for a, h in self._page_checked.items() if a in self.apps
        }
        if failed:
            async_create_builder_issue(
                self.hass,
                "page_needs_republish",
                severity=ir.IssueSeverity.ERROR,
                placeholders={"app": ", ".join(sorted(failed.values()))},
            )
        else:
            async_delete_builder_issue(self.hass, "page_needs_republish")

    def _expire_uploads(self) -> None:
        now = time.monotonic()
        for key in [
            k for k, u in self._uploads.items() if now - u.touched > UPLOAD_TTL
        ]:
            del self._uploads[key]

    def add_chunk(self, upload_id: str, seq: int, data: str, last: bool) -> int:
        """Append one base64 chunk; the bytes received so far."""
        self._expire_uploads()
        upload = self._uploads.setdefault(upload_id, _Upload())
        if upload.complete or seq != upload.next_seq:
            raise AppError(UPLOAD_INCOMPLETE, "chunks arrive in order and once")
        try:
            raw = base64.b64decode(data, validate=True)
        except (binascii.Error, ValueError) as err:
            raise AppError(UPLOAD_INCOMPLETE, "a chunk is not base64") from err
        if len(raw) > MAX_CHUNK:
            raise AppError(TOO_LARGE, "a chunk is over 1 MiB")
        if len(upload.data) + len(raw) > MAX_PAGE:
            del self._uploads[upload_id]
            raise AppError(TOO_LARGE, "a page is at most 16 MiB")
        upload.data += raw
        upload.next_seq += 1
        upload.complete = last
        upload.touched = time.monotonic()
        return len(upload.data)

    # ---- publishing

    async def _device_classes(self, domains: Iterable[str]) -> dict[str, list[str]]:
        """The device classes each domain's integration defines, read from its module."""
        out: dict[str, list[str]] = {}
        for domain in sorted(set(domains)):
            try:
                integration = await async_get_integration(self.hass, domain)
                module = await integration.async_get_component()
            except IntegrationNotFound:
                continue
            except ImportError:
                continue
            found: set[str] = set()
            for obj in vars(module).values():
                if (
                    isinstance(obj, type)
                    and issubclass(obj, StrEnum)
                    and obj.__name__.endswith("DeviceClass")
                ):
                    found.update(str(member.value) for member in obj)
            out[domain] = sorted(found)
        return out

    async def _catalogue(self, class_domains: Iterable[str]) -> Catalogue:
        """The service catalogue the rules read, from this Home Assistant."""
        services: dict[str, ServiceInfo] = {}
        for domain, described in (await home_descriptions(self.hass)).items():
            for name, desc in described.items():
                target = desc.get("target")
                domains = None if target is None else sorted(target_domains(target))
                flat = flat_fields(desc)
                specs = {n: catalogue_spec(s) for n, s in all_field_specs(desc).items()}
                services[f"{domain}.{name}"] = ServiceInfo(
                    fields=list(flat),
                    target=domains,
                    selectors={n: k for n, k in flat.items() if k is not None},
                    specs={n: s for n, s in specs.items() if s},
                    response=desc.get("response"),
                )
        return Catalogue(
            ha_version=HA_VERSION,
            platforms=[p.value for p in Platform],
            device_classes=await self._device_classes(class_domains),
            services=services,
        )

    async def _manifest_errors(
        self,
        app_id: str,
        manifest: Mapping[str, Any],
        needed_elsewhere: Iterable[str] = (),
    ) -> list[str]:
        errs: list[str] = []
        if not is_kebab(app_id) or len(app_id) > 40:
            errs.append("the app id is kebab-case, 1 to 40 characters")
        access = manifest.get("access")
        if not isinstance(access, dict):
            return [*errs, "manifest.access is missing"]
        lists = [(f"access.{k}", access.get(k, [])) for k in LIST_KEYS]
        lists.append(("requires", manifest.get("requires", [])))
        for name, value in lists:
            if not isinstance(value, list) or not all(
                isinstance(v, str) for v in value
            ):
                errs.append(f"{name} is a list of text")
        stores = access.get("stores", [])
        if not isinstance(stores, list) or not all(isinstance(s, dict) for s in stores):
            errs.append("access.stores is a list of {what, scope}")
        grant = manifest.get("grant")
        if grant is not None and not isinstance(grant, dict):
            errs.append("grant is {text, err}")
        if errs:
            return errs
        errs += [
            "a store's `scope` is `user` or `shared`"
            for s in stores
            if s.get("scope") not in ("user", "shared")
        ]
        class_domains = {
            sel.domain
            for read in access.get("reads", [])
            if (sel := parse_sel(read)) and sel.kind == "domain" and sel.detail
        }
        cat = await self._catalogue(d for d in class_domains if d)
        requires = manifest.get("requires", [])
        graph = device_graph(self.hass, await home_descriptions(self.hass))
        errs += access_errors(
            cat,
            access,
            requires,
            self._class_of,
            self.members_of,
            lambda entity_id: reachable(graph, entity_id),
            self.entities_of,
            set(needed_elsewhere),
        )
        errs += requires_errors(cat, requires)
        errs += grant_errors(access, grant)
        return errs

    def _class_of(self, entity_id: str) -> str | None:
        """The live device class of an entity: its state's, else the registry's."""
        return device_class_of(self.hass, entity_id)

    def _owned_errors(
        self, app_id: str, access: Mapping[str, Any], owned: list[dict[str, Any]]
    ) -> list[str]:
        others = {
            other_id: [
                *other["manifest"]["access"].get("owns", []),
                *(x["entity_id"] for x in other["owned"]),
            ]
            for other_id, other in self.apps.items()
            if other_id != app_id
        }
        ids = list(
            dict.fromkeys([*access.get("owns", []), *(o["entity_id"] for o in owned)])
        )
        errs = owns_errors(app_id, ids, others)
        for o in owned:
            parsed = parse_entity(o["entity_id"])
            if parsed and not (parsed[0] in OWNABLE or parsed[0] in HELPER_DOMAINS):
                errs.append(
                    f"`{o['entity_id']}` is not an automation, script or helper"
                )
            if o["entity_id"] not in access.get("owns", []):
                errs.append(f"`{o['entity_id']}` is not in access.owns")
            for other_id, other in self.apps.items():
                if other_id != app_id and any(
                    x["entity_id"] == o["entity_id"] or x["unique_id"] == o["unique_id"]
                    for x in other["owned"]
                ):
                    errs.append(f"`{o['entity_id']}` belongs to the app `{other_id}`")
        return errs

    async def _load_owned(self, domain: str, owned: Mapping[str, Any]) -> None:
        """Has Home Assistant load the configuration it stores for an owned entity.

        The builder writes the configuration and Home Assistant reloads it in a task the
        write does not wait for, so the entity may still run the version before, or not
        exist yet. This is that reload, awaited, so what is judged is what will run. The
        gate holds the loaded configuration until it is judged (`gate.py`).
        """
        data = {"id": owned["unique_id"]} if domain == "automation" else {}
        await self.hass.services.async_call(domain, "reload", data, blocking=True)

    async def _load_all_owned(self, record: Mapping[str, Any]) -> list[str]:
        """Load every owned automation and script of a record; why one could not be."""
        errs: list[str] = []
        # A script reload loads every script, so it runs once; a failure is kept for them all.
        reloads: dict[str, str | None] = {}
        for owned in record["owned"]:
            entity_id = owned["entity_id"]
            parsed = parse_entity(entity_id)
            if parsed is None or parsed[0] not in OWNABLE:
                continue
            key = entity_id if parsed[0] == "automation" else parsed[0]
            if key not in reloads:
                try:
                    await self._load_owned(parsed[0], owned)
                    reloads[key] = None
                except HomeAssistantError as err:
                    reloads[key] = str(err) or type(err).__name__
            if (failure := reloads[key]) is not None:
                errs.append(f"`{entity_id}` could not be loaded: {failure}")
        return errs

    async def async_publish(
        self, msg: Mapping[str, Any], acting: Any
    ) -> dict[str, Any]:
        """Check an upload against the five publish rules, in order, then store it."""
        async with self._admin_lock:
            return await self._async_publish(msg, acting)

    async def _async_publish(
        self, msg: Mapping[str, Any], acting: Any
    ) -> dict[str, Any]:
        self._expire_uploads()
        app_id = msg["app_id"]
        upload = self._uploads.get(msg["upload_id"])
        if upload is None or not upload.complete:
            raise AppError(UPLOAD_INCOMPLETE, "the upload is missing or not finished")
        page = bytes(upload.data)
        if (
            len(page) != msg["size"]
            or hashlib.sha256(page).hexdigest() != msg["sha256"]
        ):
            raise AppError(
                UPLOAD_INCOMPLETE, "the upload does not match size and sha256"
            )
        try:
            html = page.decode("utf-8")
        except UnicodeDecodeError as err:
            raise AppError(PAGE_REJECTED, "the page is not UTF-8") from err
        if (problem := page_problem(html)) is not None:
            raise AppError(PAGE_REJECTED, problem)

        manifest = msg["manifest"]
        access = manifest.get("access")
        record = {
            "app_id": app_id,
            "name": msg["name"],
            "icon": msg["icon"],
            "version": msg["version"],
            "manifest": manifest,
            "grants": [],
            "access": msg["access"],
            "users": list(msg["users"]),
            "owned": list(msg["owned"]),
            "url_path": panel_path(app_id),
            "sha256": msg["sha256"],
            "published_at": dt_util.utcnow().isoformat(),
            "published_by": acting.id,
        }
        # The owned configurations are loaded and read first: what they need (a
        # conversation trigger's grant, say) may be listed in access.sensitive.
        owned_errs = (
            self._owned_errors(app_id, access, msg["owned"])
            if isinstance(access, dict)
            else []
        )
        owned_errs += await self._load_all_owned(record)
        # Read before the analysis: a change during the awaits below leaves it stale.
        since = gates.current_since(self.hass)
        analyses, missing_owned = await gates.analyze_owned(self.hass, record)
        owned_errs += missing_owned
        needs = {i for a in analyses.values() for i in a.needed_items}
        errs = await self._manifest_errors(app_id, manifest, needs)
        if errs:
            raise AppError(INVALID_MANIFEST, "; ".join(errs))
        granted = {g["item"]: g for g in msg["grants"]}
        needed = [*access.get("sensitive", []), *access.get("internet", [])]
        missing = [item for item in needed if item not in granted]
        if missing:
            raise AppError(GRANT_MISSING, f"no grant for {', '.join(missing)}")
        record["grants"] = [granted[item] for item in needed]
        decisions, problems = await gates.decide(
            self.hass, self, record, analyses, since=since
        )
        owned_errs += problems
        if owned_errs:
            raise AppError(OWNED_CONFLICT, "; ".join(owned_errs))

        await self._async_load_activity(app_id)
        previous = self.apps.get(app_id)
        if previous is None or app_id not in self._tokens:
            self._tokens[app_id] = object()
        await self._page_store(app_id).async_save({"html": html})
        self._pages[app_id] = html
        self._page_checked[app_id] = html
        self._page_failed.pop(app_id, None)
        self.apps[app_id] = record
        if (gate := self.gate) is not None:
            gate.install(decisions)
        await self.store.async_save()
        del self._uploads[msg["upload_id"]]
        self._register_panel(record)
        self._sync_page_issue()
        await self._async_sync_sidebar(record, previous)
        return record

    async def async_unpublish(self, app_id: str) -> None:
        async with self._admin_lock:
            await self._async_unpublish(app_id)

    async def _async_unpublish(self, app_id: str) -> None:
        record = self.get(app_id)
        self._tokens.pop(app_id, None)
        self.subscriptions.close_app(app_id)
        frontend.async_remove_panel(
            self.hass, panel_path(app_id), warn_if_unknown=False
        )
        gone = {**record, "access": "admins", "users": []}
        await self._async_sync_sidebar(gone, record)
        del self.apps[app_id]
        if (gate := self.gate) is not None:
            gate.changed()
        await self.store.async_save()
        self._pages.pop(app_id, None)
        await self._page_store(app_id).async_remove()
        await self._remove_activity(app_id)
        await self._remove_values(app_id)
        self.limiter.forget(app_id)
        self._clear_sidebar_failure(app_id)
        self._sync_page_issue()

    async def async_set_access(
        self, app_id: str, access: str, users: list[str]
    ) -> dict[str, Any]:
        async with self._admin_lock:
            return await self._async_set_access(app_id, access, users)

    async def _async_set_access(
        self, app_id: str, access: str, users: list[str]
    ) -> dict[str, Any]:
        record = self.get(app_id)
        updated = {**record, "access": access, "users": list(users)}
        self.apps[app_id] = updated
        # The audience changed, so every owned run is judged again for the new one.
        await self.async_judge_owned()
        await self.store.async_save()
        # Whoever can no longer open the app stops receiving; the others keep theirs.
        self.subscriptions.close_app(
            app_id, keep=lambda conn: self.may_open(updated, conn.user)
        )
        self._register_panel(updated)
        await self._async_sync_sidebar(updated, record)
        return updated

    async def async_set_owned(
        self, app_id: str, owned: list[dict[str, Any]]
    ) -> dict[str, Any]:
        async with self._admin_lock:
            return await self._async_set_owned(app_id, owned)

    async def _async_set_owned(
        self, app_id: str, owned: list[dict[str, Any]]
    ) -> dict[str, Any]:
        record = self.get(app_id)
        errs = self._owned_errors(app_id, record["manifest"]["access"], owned)
        updated = {**record, "owned": list(owned)}
        errs += await self._load_all_owned(updated)
        decisions, problems = await gates.decide(self.hass, self, updated)
        errs += problems
        if errs:
            raise AppError(OWNED_CONFLICT, "; ".join(errs))
        self.apps[app_id] = updated
        if (gate := self.gate) is not None:
            gate.install(decisions)
        await self.store.async_save()
        return updated

    # ---- panels and sidebar

    def _register_panel(self, record: Mapping[str, Any]) -> None:
        frontend.async_register_built_in_panel(
            self.hass,
            component_name="custom",
            sidebar_title=record["name"],
            sidebar_icon=record["icon"],
            sidebar_default_visible=record["access"] != "users",
            frontend_url_path=panel_path(record["app_id"]),
            config={
                "app_id": record["app_id"],
                CONF_BUILDER_URL: self.builder_url,
                "_panel_custom": {
                    "name": "app-builder-panel",
                    "module_url": f"{PANEL_STATIC_URL}/panel.js?v={INTEGRATION_VERSION}",
                    "embed_iframe": False,
                    "trust_external": False,
                    "handle_safe_area": False,
                },
            },
            require_admin=record["access"] == "admins",
            update=True,
        )

    async def _async_sync_sidebar(
        self, record: Mapping[str, Any], previous: Mapping[str, Any] | None
    ) -> None:
        """Make named users' sidebars list the panel, and drop it for those removed."""
        path = panel_path(record["app_id"])
        wanted = set(record["users"]) if record["access"] == "users" else set()
        was = (
            set(previous["users"])
            if previous and previous["access"] == "users"
            else set()
        )
        failed = False
        for user_id in sorted(wanted | was):
            try:
                await self._async_write_sidebar(user_id, path, add=user_id in wanted)
            except Exception:
                failed = True
        if failed:
            self._sidebar_failed[record["app_id"]] = record["name"]
            self._raise_sidebar_issue()
        else:
            self._clear_sidebar_failure(record["app_id"])

    async def _async_write_sidebar(self, user_id: str, path: str, *, add: bool) -> None:
        store = await frontend.storage.async_user_store(self.hass, user_id)
        value = store.data.get("sidebar")
        if not add and not value:
            return
        await store.async_set_item(
            "sidebar", _with_panel(value, path) if add else _without_panel(value, path)
        )

    async def async_retry_sidebar(self) -> bool:
        """Write every named-user sidebar again; True when all writes succeed."""
        ok = True
        for record in self.apps.values():
            if record["access"] != "users":
                continue
            for user_id in record["users"]:
                try:
                    await self._async_write_sidebar(
                        user_id, panel_path(record["app_id"]), add=True
                    )
                except Exception:
                    ok = False
        if ok:
            self._sidebar_failed.clear()
            async_delete_builder_issue(self.hass, "sidebar_write_failed")
        return ok

    def _raise_sidebar_issue(self) -> None:
        async_create_builder_issue(
            self.hass,
            "sidebar_write_failed",
            severity=ir.IssueSeverity.WARNING,
            placeholders={"app": ", ".join(sorted(self._sidebar_failed.values()))},
        )

    def _clear_sidebar_failure(self, app_id: str) -> None:
        if self._sidebar_failed.pop(app_id, None) is not None:
            if self._sidebar_failed:
                self._raise_sidebar_issue()
            else:
                async_delete_builder_issue(self.hass, "sidebar_write_failed")

    # ---- activity

    def _activity_store(self, app_id: str) -> Store[dict[str, Any]]:
        if app_id not in self._activity_stores:
            self._activity_stores[app_id] = Store(
                self.hass, 1, f"{DOMAIN}.activity.{app_id}"
            )
        return self._activity_stores[app_id]

    async def _async_load_activity(self, app_id: str) -> None:
        if app_id in self._activity:
            return
        data = await self._activity_store(app_id).async_load()
        self._activity[app_id] = deque(
            ((data or {}).get("entries", []))[-ACTIVITY_KEEP:], maxlen=ACTIVITY_KEEP
        )

    def token(self, app_id: str) -> object:
        """The live token of a published app; an unknown app is not found."""
        self.get(app_id)
        return self._tokens.setdefault(app_id, object())

    def record_activity(
        self,
        app_id: str,
        user: Any,
        op: str,
        item: str,
        targets: list[str],
        code: str | None,
        token: object | None = None,
    ) -> None:
        """Append one entry; a refusal carries its error code.

        An entry whose call began under another token, or whose app is gone, is
        dropped: an unpublished app keeps no log.
        """
        if app_id not in self.apps or (
            token is not None and self._tokens.get(app_id) is not token
        ):
            return
        log = self._activity.setdefault(app_id, deque(maxlen=ACTIVITY_KEEP))
        log.append(
            {
                "at": dt_util.utcnow().isoformat(),
                "user_id": user.id,
                "user_name": user.name,
                "op": op,
                "item": item,
                "targets": targets,
                "result": "refused" if code else "allowed",
                "code": code,
            }
        )
        self._activity_dirty.add(app_id)
        self._activity_store(app_id).async_delay_save(
            lambda: {"entries": list(log)}, ACTIVITY_SAVE_DELAY
        )

    def activity(self, app_id: str, limit: int) -> list[dict[str, Any]]:
        """The newest entries first."""
        return list(reversed(self._activity.get(app_id, [])))[:limit]

    async def _remove_activity(self, app_id: str) -> None:
        self._activity.pop(app_id, None)
        self._activity_dirty.discard(app_id)
        await _async_remove_store(self._activity_store(app_id), {"entries": []})
        self._activity_stores.pop(app_id, None)

    # ---- stores

    def _value_store(self, app_id: str) -> Store[dict[str, Any]]:
        if app_id not in self._value_stores:
            self._value_stores[app_id] = Store(self.hass, 1, f"{DOMAIN}.data.{app_id}")
        return self._value_stores[app_id]

    async def _async_values(self, app_id: str, token: object) -> dict[str, Any]:
        """The app's values; raises app_not_found when the app went or was republished
        while they loaded, so the caller's `token` (taken before it awaited) is stale."""
        if app_id not in self._values:
            data = await self._value_store(app_id).async_load()
            self._live(app_id, token)
            self._values.setdefault(app_id, data or {"shared": {}, "users": {}})
        return self._values[app_id]

    def _live(self, app_id: str, token: object | None) -> None:
        if app_id not in self.apps or (
            token is not None and self._tokens.get(app_id) is not token
        ):
            raise AppError(APP_NOT_FOUND, f"the app `{app_id}` is not published")

    async def async_store_get(
        self, app_id: str, scope: str, user_id: str, what: str, token: object
    ) -> Any:
        values = await self._async_values(app_id, token)
        bucket = (
            values["shared"] if scope == "shared" else values["users"].get(user_id, {})
        )
        return bucket.get(what)

    async def async_store_set(
        self,
        app_id: str,
        scope: str,
        user_id: str,
        what: str,
        value: Any,
        token: object,
    ) -> None:
        values = await self._async_values(app_id, token)
        self._live(app_id, token)
        if scope == "shared":
            values["shared"][what] = value
        else:
            values["users"].setdefault(user_id, {})[what] = value
        self._values_dirty.add(app_id)
        self._value_store(app_id).async_delay_save(lambda: values, 1)

    async def _remove_values(self, app_id: str) -> None:
        self._values.pop(app_id, None)
        self._values_dirty.discard(app_id)
        await _async_remove_store(
            self._value_store(app_id), {"shared": {}, "users": {}}
        )
        self._value_stores.pop(app_id, None)
