"""The websocket API: app commands for the panel and admin commands for the builder."""

from __future__ import annotations

import json
import logging
from collections.abc import Awaitable, Callable
from typing import TYPE_CHECKING, Any, Final
from urllib.parse import urlsplit

import probatio as vol
from homeassistant.components import websocket_api
from homeassistant.components.websocket_api.connection import ActiveConnection
from homeassistant.components.websocket_api.const import WebSocketCommandHandler
from homeassistant.components.websocket_api.decorators import (
    async_response,
    require_admin,
    websocket_command,
)
from homeassistant.components.websocket_api.messages import event_message
from homeassistant.const import EVENT_STATE_CHANGED
from homeassistant.core import (
    Context,
    Event,
    EventStateChangedData,
    HomeAssistant,
    callback,
)
from homeassistant.exceptions import (
    HomeAssistantError,
    ServiceNotFound,
    ServiceValidationError,
    Unauthorized,
)
from homeassistant.helpers import config_validation as cv
from homeassistant.helpers import issue_registry as ir
from homeassistant.util import dt as dt_util

from .const import DOMAIN
from .enforce import (
    canonical_entity_id,
    check_call,
    effective_access,
    granted_items,
    read_refusal,
)
from .entities import build_facts
from .errors import (
    HOME_ASSISTANT_ERROR,
    NOT_FOUND,
    NOT_GRANTED,
    OUTSIDE_MANIFEST,
    RATE_LIMITED,
    SERVICE_VALIDATION_ERROR,
    TOO_LARGE,
    UNAUTHORIZED,
    UNKNOWN_COMMAND,
    AppError,
)
from .fetch import allowed_host, async_fetch
from .history import FNS, async_history
from .judge import async_judge
from .manager import ACCESS_MODES, MAX_VALUE, AppManager
from .repairs import (
    REQUIRED_PLACEHOLDERS,
    async_create_builder_issue,
    async_delete_builder_issue,
)
from .rules import TARGET_KEYS
from .tokens import app_state, without_live_tokens

if TYPE_CHECKING:
    from . import AppBuilderConfigEntry

ISSUE_SEVERITY: Final = {
    "provider_signed_out": ir.IssueSeverity.ERROR,
    "disk_full": ir.IssueSeverity.ERROR,
    "chromium_missing": ir.IssueSeverity.ERROR,
    "local_model_unqualified": ir.IssueSeverity.WARNING,
    "sidebar_write_failed": ir.IssueSeverity.WARNING,
}
_LOGGER = logging.getLogger(__name__)

type Conn = ActiveConnection
type Msg = dict[str, Any]
type Rec = dict[str, Any]
type Body = Callable[[], Awaitable[Any]]
type AppHandler = Callable[[HomeAssistant, Conn, Msg, AppManager, Rec], Awaitable[None]]
type AdminHandler = Callable[[HomeAssistant, Conn, Msg, AppManager], Awaitable[None]]

# The values are checked by check_call, which answers invalid_target; the schema only
# fixes the keys.
TARGET_SCHEMA: Final = vol.Schema({vol.Optional(key): object for key in TARGET_KEYS})


def manager_of(hass: HomeAssistant) -> AppManager | None:
    """The loaded entry's manager, or None when the integration is not set up."""
    entries: list[AppBuilderConfigEntry] = hass.config_entries.async_loaded_entries(
        DOMAIN
    )
    return entries[0].runtime_data.manager if entries else None


def error_of(err: Exception) -> tuple[str, str]:
    """The section 4 code and message for any exception a command can raise."""
    if isinstance(err, AppError):
        return err.code, err.message
    if isinstance(err, ServiceNotFound):
        return NOT_FOUND, str(err)
    if isinstance(err, ServiceValidationError):
        return SERVICE_VALIDATION_ERROR, str(err)
    if isinstance(err, Unauthorized):
        return UNAUTHORIZED, "Unauthorized"
    if isinstance(err, vol.Invalid):
        return SERVICE_VALIDATION_ERROR, str(err)
    if isinstance(err, HomeAssistantError):
        return HOME_ASSISTANT_ERROR, str(err)
    return HOME_ASSISTANT_ERROR, "the request could not be handled"


def _expected(err: Exception) -> bool:
    """Whether an exception is a refusal or a Home Assistant answer, not a defect."""
    return isinstance(err, HomeAssistantError | vol.Invalid)


async def _guarded(
    connection: ActiveConnection,
    msg: dict[str, Any],
    body: Callable[[], Awaitable[None]],
) -> None:
    """The one exception boundary: every failure becomes a section 4 error.

    A defect is logged here, once, with its traceback.
    """
    try:
        await body()
    except Exception as err:
        if not _expected(err):
            _LOGGER.exception("App Builder command %s failed", msg.get("type"))
        code, message = error_of(err)
        connection.send_error(msg["id"], code, message)


def _app_command(
    schema: dict[Any, Any], op: str
) -> Callable[[AppHandler], WebSocketCommandHandler]:
    """A command that loads the app, checks the user may open it and applies its rate limit."""

    def decorate(func: AppHandler) -> WebSocketCommandHandler:
        @websocket_command({vol.Required("app_id"): str, **schema})
        @async_response
        async def handler(
            hass: HomeAssistant,
            connection: ActiveConnection,
            msg: dict[str, Any],
        ) -> None:
            if (manager := manager_of(hass)) is None:
                connection.send_error(
                    msg["id"], UNKNOWN_COMMAND, "App Builder is not set up"
                )
                return

            async def body() -> None:
                record = manager.get(msg["app_id"])
                manager.require_access(record, connection.user)
                _limit(manager, record, connection, op)
                await func(hass, connection, msg, manager, record)

            await _guarded(connection, msg, body)

        handler.__name__ = func.__name__
        return handler

    return decorate


def _admin_command(
    schema: dict[Any, Any],
) -> Callable[[AdminHandler], WebSocketCommandHandler]:
    """A command only an administrator may send."""

    def decorate(func: AdminHandler) -> WebSocketCommandHandler:
        @require_admin
        @websocket_command(schema)
        @async_response
        async def handler(
            hass: HomeAssistant,
            connection: ActiveConnection,
            msg: dict[str, Any],
        ) -> None:
            if (manager := manager_of(hass)) is None:
                connection.send_error(
                    msg["id"], UNKNOWN_COMMAND, "App Builder is not set up"
                )
                return

            await _guarded(
                connection, msg, lambda: func(hass, connection, msg, manager)
            )

        handler.__name__ = func.__name__
        return handler

    return decorate


def _limit(manager: AppManager, record: Rec, connection: Conn, op: str) -> None:
    if not manager.limiter.allow(record["app_id"], connection.user.id, op):
        raise AppError(RATE_LIMITED, f"too many `{op}` requests")


async def _logged(
    manager: AppManager,
    record: Rec,
    connection: Conn,
    op: str,
    item: str,
    targets: list[str],
    body: Body,
) -> Any:
    """Run an operation and append it to the app's activity log, allowed or refused.

    The rate limit has already refused a flood, so it cannot push real entries out.
    """
    token = manager.token(record["app_id"])
    try:
        result = await body()
    except Exception as err:
        manager.record_activity(
            record["app_id"],
            connection.user,
            op,
            item,
            targets,
            error_of(err)[0],
            token,
        )
        raise
    manager.record_activity(
        record["app_id"], connection.user, op, item, targets, None, token
    )
    return result


# ---- app commands


@_app_command({vol.Required("type"): "app_builder/app/page"}, "page")
async def ws_page(
    hass: HomeAssistant, connection: Conn, msg: Msg, manager: AppManager, record: Rec
) -> None:
    connection.send_result(
        msg["id"],
        {
            "app_id": record["app_id"],
            "version": record["version"],
            "name": record["name"],
            "icon": record["icon"],
            "html": await manager.async_page(record["app_id"]),
        },
    )


@_app_command({vol.Required("type"): "app_builder/app/session"}, "session")
async def ws_session(
    hass: HomeAssistant, connection: Conn, msg: Msg, manager: AppManager, record: Rec
) -> None:
    user = connection.user
    config = hass.config
    connection.send_result(
        msg["id"],
        {
            "app": {
                "id": record["app_id"],
                "name": record["name"],
                "version": record["version"],
                "calls": list(record["manifest"]["access"].get("calls", [])),
            },
            "user": {"id": user.id, "name": user.name, "is_admin": user.is_admin},
            "config": {
                "time_zone": config.time_zone,
                "units": config.units.as_dict(),
                "currency": config.currency,
                "country": config.country,
                "language": config.language,
            },
        },
    )


def _readable_states(hass: HomeAssistant, record: Rec, conn: Conn) -> dict[str, Any]:
    access, users = effective_access(hass, record), {conn.user.id}
    return {
        "states": [
            app_state(s)
            for s in hass.states.async_all()
            if read_refusal(hass, record, s.entity_id, users, access) is None
        ]
    }


@_app_command({vol.Required("type"): "app_builder/app/states"}, "states")
async def ws_states(
    hass: HomeAssistant, connection: Conn, msg: Msg, manager: AppManager, record: Rec
) -> None:
    connection.send_result(msg["id"], _readable_states(hass, record, connection))


@_app_command(
    {
        vol.Required("type"): "app_builder/app/subscribe",
        vol.Optional("snapshot", default=False): bool,
    },
    "subscribe",
)
async def ws_subscribe(
    hass: HomeAssistant, connection: Conn, msg: Msg, manager: AppManager, record: Rec
) -> None:
    # Read before anything is registered or answered, so a failure leaves nothing behind. The states then come
    # first on the subscription's own stream, and no await lets a change fall between them and the listener.
    snapshot = _readable_states(hass, record, connection) if msg["snapshot"] else None
    app_id = record["app_id"]

    @callback
    def allowed(event_data: EventStateChangedData) -> bool:
        # The live manager and record every event: a reload or an access change
        # takes effect at once, whatever this closure was made with.
        live = manager_of(hass)
        current = live.apps.get(app_id) if live else None
        return (
            live is not None
            and current is not None
            and live.may_open(current, connection.user)
            and read_refusal(
                hass, current, event_data["entity_id"], {connection.user.id}
            )
            is None
        )

    @callback
    def forward(event: Event[Any]) -> None:
        new, old = event.data.get("new_state"), event.data.get("old_state")
        connection.send_message(
            event_message(
                msg["id"],
                {
                    "entity_id": event.data["entity_id"],
                    "new_state": app_state(new) if new else None,
                    "old_state": app_state(old) if old else None,
                },
            )
        )

    unsub = hass.bus.async_listen(EVENT_STATE_CHANGED, forward, event_filter=allowed)
    manager.subscriptions.add(connection, msg["id"], app_id, "states", unsub)
    connection.send_result(msg["id"], None)
    if snapshot:
        connection.send_message(event_message(msg["id"], snapshot))


@_app_command({vol.Required("type"): "app_builder/app/entities"}, "entities")
async def ws_entities(
    hass: HomeAssistant, connection: Conn, msg: Msg, manager: AppManager, record: Rec
) -> None:
    manager.subscriptions.add(
        connection, msg["id"], record["app_id"], "entities", lambda: None
    )
    facts = build_facts(hass, record, {connection.user.id})
    connection.send_result(msg["id"], facts)
    # The frontend's subscribeMessage drops a result's payload, so the same
    # facts follow as the first event.
    connection.send_message(event_message(msg["id"], facts))


@_app_command(
    {
        vol.Required("type"): "app_builder/app/history",
        vol.Required("entity_id"): str,
        vol.Required("start"): cv.datetime,
        vol.Required("end"): cv.datetime,
        vol.Required("every"): vol.All(int, vol.Range(min=300, max=86400)),
        vol.Optional("fn"): vol.In(FNS),
        vol.Optional("compare", default=False): bool,
    },
    "history",
)
async def ws_history(
    hass: HomeAssistant, connection: Conn, msg: Msg, manager: AppManager, record: Rec
) -> None:
    entity_id = canonical_entity_id(hass, msg["entity_id"])
    if (
        refusal := read_refusal(hass, record, entity_id, {connection.user.id})
    ) is not None:
        raise AppError(*refusal)
    result = await async_history(
        hass,
        entity_id,
        dt_util.as_utc(msg["start"]),
        dt_util.as_utc(msg["end"]),
        msg["every"],
        msg.get("fn"),
        msg["compare"],
    )
    connection.send_result(msg["id"], result)


@_app_command(
    {
        vol.Required("type"): "app_builder/app/call",
        vol.Required("domain"): str,
        vol.Required("service"): str,
        vol.Optional("service_data", default=dict): dict,
        vol.Optional("target", default=dict): TARGET_SCHEMA,
        vol.Optional("return_response", default=False): bool,
    },
    "call",
)
async def ws_call(
    hass: HomeAssistant, connection: Conn, msg: Msg, manager: AppManager, record: Rec
) -> None:
    item = f"{msg['domain']}.{msg['service']}"
    targets: list[str] = []

    async def body() -> dict[str, Any]:
        checked = await check_call(
            hass,
            record,
            msg["domain"],
            msg["service"],
            msg["service_data"],
            msg["target"],
            targets,
            users={connection.user.id},
        )
        response = await hass.services.async_call(
            msg["domain"],
            msg["service"],
            checked.data,
            blocking=True,
            context=Context(user_id=connection.user.id),
            return_response=msg["return_response"],
        )
        if not msg["return_response"]:
            return {}
        return {"response": without_live_tokens(hass, response)}

    result = await _logged(manager, record, connection, "call", item, targets, body)
    connection.send_result(msg["id"], result)


def _store_entry(record: dict[str, Any], what: str) -> dict[str, Any]:
    for entry in record["manifest"]["access"].get("stores", []):
        if entry["what"] == what:
            return entry  # type: ignore[no-any-return]
    raise AppError(OUTSIDE_MANIFEST, f"store `{what}` is not in the app's stores")


@_app_command(
    {vol.Required("type"): "app_builder/app/store/get", vol.Required("what"): str},
    "store_get",
)
async def ws_store_get(
    hass: HomeAssistant, connection: Conn, msg: Msg, manager: AppManager, record: Rec
) -> None:
    token = manager.token(record["app_id"])
    entry = _store_entry(record, msg["what"])
    value = await manager.async_store_get(
        record["app_id"], entry["scope"], connection.user.id, msg["what"], token
    )
    connection.send_result(msg["id"], {"value": value})


@_app_command(
    {
        vol.Required("type"): "app_builder/app/store/set",
        vol.Required("what"): str,
        vol.Required("value"): vol.Any(None, bool, int, float, str, list, dict),
    },
    "store_set",
)
async def ws_store_set(
    hass: HomeAssistant, connection: Conn, msg: Msg, manager: AppManager, record: Rec
) -> None:
    async def body() -> None:
        token = manager.token(record["app_id"])
        entry = _store_entry(record, msg["what"])
        if len(json.dumps(msg["value"]).encode()) > MAX_VALUE:
            raise AppError(TOO_LARGE, "a stored value is at most 256 KiB")
        await manager.async_store_set(
            record["app_id"],
            entry["scope"],
            connection.user.id,
            msg["what"],
            msg["value"],
            token,
        )

    await _logged(manager, record, connection, "store_set", msg["what"], [], body)
    connection.send_result(msg["id"], None)


def _fetch_item(url: str) -> str:
    """The host of a URL for the activity log; a URL that does not parse is cut short."""
    try:
        return urlsplit(url).hostname or url[:80]
    except ValueError:
        return url[:80]


@_app_command(
    {
        vol.Required("type"): "app_builder/app/fetch",
        vol.Required("url"): str,
        vol.Optional("method", default="GET"): vol.In(("GET", "POST")),
        vol.Optional("headers", default=dict): {str: str},
        vol.Optional("body"): str,
    },
    "fetch",
)
async def ws_fetch(
    hass: HomeAssistant, connection: Conn, msg: Msg, manager: AppManager, record: Rec
) -> None:
    internet = record["manifest"]["access"].get("internet", [])
    item = _fetch_item(msg["url"])

    async def body() -> dict[str, Any]:
        host = allowed_host(msg["url"], internet)
        if host not in granted_items(record, {connection.user.id}):
            raise AppError(NOT_GRANTED, f"`{host}` needs an admin grant")
        return await async_fetch(
            manager.session,
            internet,
            msg["url"],
            msg["method"],
            msg["headers"],
            msg.get("body"),
        )

    result = await _logged(manager, record, connection, "fetch", item, [], body)
    connection.send_result(msg["id"], result)


# ---- admin commands


@_admin_command({vol.Required("type"): "app_builder/admin/list"})
async def ws_admin_list(
    hass: HomeAssistant, connection: Conn, msg: Msg, manager: AppManager
) -> None:
    connection.send_result(msg["id"], {"apps": list(manager.apps.values())})


@_admin_command(
    {vol.Required("type"): "app_builder/admin/get", vol.Required("app_id"): str}
)
async def ws_admin_get(
    hass: HomeAssistant, connection: Conn, msg: Msg, manager: AppManager
) -> None:
    connection.send_result(msg["id"], manager.get(msg["app_id"]))


@_admin_command(
    {
        vol.Required("type"): "app_builder/admin/upload",
        vol.Required("upload_id"): str,
        vol.Required("seq"): vol.All(int, vol.Range(min=0)),
        vol.Required("data"): str,
        vol.Required("last"): bool,
    }
)
async def ws_admin_upload(
    hass: HomeAssistant, connection: Conn, msg: Msg, manager: AppManager
) -> None:
    received = manager.add_chunk(msg["upload_id"], msg["seq"], msg["data"], msg["last"])
    connection.send_result(msg["id"], {"received": received})


GRANT_SCHEMA: Final = vol.Schema(
    {
        vol.Required("item"): str,
        vol.Required("by"): str,
        vol.Required("at"): str,
        # The users the grant covers; with none named it covers everyone.
        vol.Optional("users"): [str],
    }
)
OWNED_SCHEMA: Final = vol.Schema(
    {
        vol.Required("entity_id"): str,
        vol.Required("kind"): str,
        vol.Required("unique_id"): str,
        vol.Required("item_id"): str,
        # The registry mark of the item the add-on's broker made (`instances.py`); a record
        # without it owns nothing.
        vol.Optional("instance"): str,
    }
)


@_admin_command(
    {
        vol.Required("type"): "app_builder/admin/publish",
        vol.Required("app_id"): str,
        vol.Required("version"): int,
        vol.Required("name"): vol.All(str, vol.Length(min=1, max=32)),
        vol.Required("icon"): vol.Match(r"^mdi:[a-z0-9-]+$"),
        vol.Required("manifest"): dict,
        vol.Required("grants"): [GRANT_SCHEMA],
        vol.Required("access"): vol.In(ACCESS_MODES),
        vol.Required("users"): [str],
        vol.Required("owned"): [OWNED_SCHEMA],
        vol.Required("upload_id"): str,
        vol.Required("sha256"): vol.Match(r"^[0-9a-f]{64}$"),
        vol.Required("size"): vol.All(int, vol.Range(min=0)),
        vol.Required("acting_user_id"): str,
    }
)
async def ws_admin_publish(
    hass: HomeAssistant, connection: Conn, msg: Msg, manager: AppManager
) -> None:
    acting = await manager.require_admin_user(msg["acting_user_id"])
    connection.send_result(msg["id"], await manager.async_publish(msg, acting))


@_admin_command(
    {
        vol.Required("type"): "app_builder/admin/unpublish",
        vol.Required("app_id"): str,
        vol.Required("acting_user_id"): str,
    }
)
async def ws_admin_unpublish(
    hass: HomeAssistant, connection: Conn, msg: Msg, manager: AppManager
) -> None:
    await manager.require_admin_user(msg["acting_user_id"])
    await manager.async_unpublish(msg["app_id"])
    connection.send_result(msg["id"], None)


@_admin_command(
    {
        vol.Required("type"): "app_builder/admin/set_access",
        vol.Required("app_id"): str,
        vol.Required("access"): vol.In(ACCESS_MODES),
        vol.Required("users"): [str],
        vol.Required("acting_user_id"): str,
    }
)
async def ws_admin_set_access(
    hass: HomeAssistant, connection: Conn, msg: Msg, manager: AppManager
) -> None:
    await manager.require_admin_user(msg["acting_user_id"])
    connection.send_result(
        msg["id"],
        await manager.async_set_access(msg["app_id"], msg["access"], msg["users"]),
    )


@_admin_command(
    {
        vol.Required("type"): "app_builder/admin/set_owned",
        vol.Required("app_id"): str,
        vol.Required("owned"): [OWNED_SCHEMA],
        vol.Required("acting_user_id"): str,
    }
)
async def ws_admin_set_owned(
    hass: HomeAssistant, connection: Conn, msg: Msg, manager: AppManager
) -> None:
    await manager.require_admin_user(msg["acting_user_id"])
    connection.send_result(
        msg["id"], await manager.async_set_owned(msg["app_id"], msg["owned"])
    )


JUDGE_EFFECT: Final = vol.Any(
    vol.Schema(
        {
            vol.Required("kind"): "owned",
            vol.Required("domain"): str,
            vol.Required("entity_id"): cv.entity_id,
            vol.Required("config"): dict,
        }
    ),
    vol.Schema(
        {
            vol.Required("kind"): "foreign",
            vol.Required("domain"): str,
            vol.Required("entity_id"): cv.entity_id,
            vol.Optional("new_entity_id"): cv.entity_id,
            vol.Optional("current"): dict,
            vol.Optional("config"): dict,
        }
    ),
    vol.Schema(
        {
            vol.Required("kind"): "read",
            vol.Required("entity_id"): cv.entity_id,
        }
    ),
    vol.Schema(
        {
            vol.Required("kind"): "call",
            vol.Required("service"): cv.service,
            vol.Optional("data", default=dict): dict,
            vol.Optional("target", default=dict): TARGET_SCHEMA,
        }
    ),
)


@_admin_command(
    {
        vol.Required("type"): "app_builder/admin/judge",
        vol.Required("app_id"): str,
        vol.Required("acting_user_id"): str,
        vol.Required("manifest"): dict,
        vol.Required("grants"): [GRANT_SCHEMA],
        vol.Required("access"): vol.In(ACCESS_MODES),
        vol.Required("users"): [str],
        vol.Optional("owned", default=list): [OWNED_SCHEMA],
        vol.Required("effect"): JUDGE_EFFECT,
    }
)
async def ws_admin_judge(
    hass: HomeAssistant, connection: Conn, msg: Msg, manager: AppManager
) -> None:
    """Whether one operation of the HA broker may run for this app and its audience; when
    not, what a grant would cover (`judge.py`)."""
    acting = await manager.require_admin_user(msg["acting_user_id"])
    connection.send_result(msg["id"], await async_judge(hass, manager, msg, acting.id))


@_admin_command(
    {
        vol.Required("type"): "app_builder/admin/activity",
        vol.Required("app_id"): str,
        vol.Optional("limit", default=100): vol.All(int, vol.Range(min=1, max=100)),
    }
)
async def ws_admin_activity(
    hass: HomeAssistant, connection: Conn, msg: Msg, manager: AppManager
) -> None:
    manager.get(msg["app_id"])
    connection.send_result(
        msg["id"], {"entries": manager.activity(msg["app_id"], msg["limit"])}
    )


@_admin_command(
    {
        vol.Required("type"): "app_builder/admin/issue/create",
        vol.Required("issue_id"): vol.In(tuple(ISSUE_SEVERITY)),
        vol.Optional("placeholders", default=dict): {str: str},
    }
)
async def ws_admin_issue_create(
    hass: HomeAssistant, connection: Conn, msg: Msg, manager: AppManager
) -> None:
    missing = [
        name
        for name in REQUIRED_PLACEHOLDERS[msg["issue_id"]]
        if not msg["placeholders"].get(name)
    ]
    if missing:
        raise AppError(
            SERVICE_VALIDATION_ERROR,
            f"`{msg['issue_id']}` needs the placeholders {', '.join(missing)}",
        )
    async_create_builder_issue(
        hass,
        msg["issue_id"],
        severity=ISSUE_SEVERITY[msg["issue_id"]],
        placeholders=msg["placeholders"],
    )
    connection.send_result(msg["id"], None)


@_admin_command(
    {
        vol.Required("type"): "app_builder/admin/issue/delete",
        vol.Required("issue_id"): vol.In(tuple(ISSUE_SEVERITY)),
    }
)
async def ws_admin_issue_delete(
    hass: HomeAssistant, connection: Conn, msg: Msg, manager: AppManager
) -> None:
    async_delete_builder_issue(hass, msg["issue_id"])
    connection.send_result(msg["id"], None)


COMMANDS: Final = (
    ws_page,
    ws_session,
    ws_states,
    ws_subscribe,
    ws_entities,
    ws_history,
    ws_call,
    ws_store_get,
    ws_store_set,
    ws_fetch,
    ws_admin_list,
    ws_admin_get,
    ws_admin_upload,
    ws_admin_publish,
    ws_admin_unpublish,
    ws_admin_set_access,
    ws_admin_set_owned,
    ws_admin_judge,
    ws_admin_activity,
    ws_admin_issue_create,
    ws_admin_issue_delete,
)


@callback
def async_register_commands(hass: HomeAssistant) -> None:
    """Register every command; each answers `unknown_command` until an entry loads."""
    for command in COMMANDS:
        websocket_api.async_register_command(hass, command)
