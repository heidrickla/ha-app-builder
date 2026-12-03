"""Every live subscription the integration hands out, so each can be closed from one place."""

from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any, Final

from homeassistant.components.websocket_api.connection import ActiveConnection
from homeassistant.components.websocket_api.messages import event_message
from homeassistant.core import Event, HomeAssistant, callback
from homeassistant.helpers import area_registry as ar
from homeassistant.helpers import device_registry as dr
from homeassistant.helpers import entity_registry as er
from homeassistant.helpers import floor_registry as fr
from homeassistant.helpers import label_registry as lr
from homeassistant.helpers.event import async_call_later

from .entities import build_facts
from .errors import RATE_LIMITED, AppError
from .limits import MAX_SUBSCRIPTIONS

if TYPE_CHECKING:
    from .manager import AppManager

REGISTRY_EVENTS: Final = (
    er.EVENT_ENTITY_REGISTRY_UPDATED,
    dr.EVENT_DEVICE_REGISTRY_UPDATED,
    ar.EVENT_AREA_REGISTRY_UPDATED,
    fr.EVENT_FLOOR_REGISTRY_UPDATED,
    lr.EVENT_LABEL_REGISTRY_UPDATED,
)
ENTITIES_DEBOUNCE: Final = 1.0

type Key = tuple[ActiveConnection, int]


@dataclass
class _Sub:
    app_id: str
    kind: str
    close: Callable[[], None]


class Subscriptions:
    """Registers each subscription with the connection that holds it.

    Closing is idempotent and reachable three ways: the client unsubscribes, the
    connection ends, or the manager closes an app's subscriptions (unpublish,
    access change) or all of them (stop, unload).
    """

    def __init__(self, hass: HomeAssistant, manager: AppManager) -> None:
        self._hass = hass
        self._manager = manager
        self._subs: dict[Key, _Sub] = {}
        self._registry_unsubs: list[Callable[[], None]] = []
        self._timer: Callable[[], None] | None = None

    def count(self, connection: ActiveConnection) -> int:
        """How many subscriptions this connection holds."""
        return sum(1 for conn, _ in self._subs if conn is connection)

    def add(
        self,
        connection: ActiveConnection,
        msg_id: int,
        app_id: str,
        kind: str,
        close: Callable[[], None],
    ) -> None:
        """Register one subscription; refuse it when the connection holds too many."""
        if self.count(connection) >= MAX_SUBSCRIPTIONS:
            close()
            raise AppError(RATE_LIMITED, "too many subscriptions on this connection")
        key = (connection, msg_id)
        self._subs[key] = _Sub(app_id, kind, close)
        connection.subscriptions[msg_id] = lambda: self._release(key)
        if kind == "entities":
            self._watch_registries()

    @callback
    def _release(self, key: Key) -> None:
        sub = self._subs.pop(key, None)
        if sub is None:
            return
        sub.close()
        if not any(s.kind == "entities" for s in self._subs.values()):
            self._unwatch_registries()

    @callback
    def close_app(
        self, app_id: str, keep: Callable[[ActiveConnection], bool] | None = None
    ) -> None:
        """Close an app's subscriptions, except those whose connection `keep` accepts."""
        for key, sub in list(self._subs.items()):
            if sub.app_id == app_id and not (keep and keep(key[0])):
                self._release(key)

    @callback
    def close_all(self) -> None:
        """Close every subscription (stop and unload)."""
        for key in list(self._subs):
            self._release(key)

    # ---- one registry watch shared by every entities subscription

    @callback
    def _watch_registries(self) -> None:
        if self._registry_unsubs:
            return
        self._registry_unsubs = [
            self._hass.bus.async_listen(name, self._registry_changed)
            for name in REGISTRY_EVENTS
        ]

    @callback
    def _unwatch_registries(self) -> None:
        for unsub in self._registry_unsubs:
            unsub()
        self._registry_unsubs = []
        if self._timer is not None:
            self._timer()
            self._timer = None

    @callback
    def _registry_changed(self, _event: Event[Any]) -> None:
        if self._timer is None:
            self._timer = async_call_later(self._hass, ENTITIES_DEBOUNCE, self._flush)

    @callback
    def _flush(self, _now: Any) -> None:
        """Build each app's facts once and send them to every subscription of that app."""
        self._timer = None
        # Grants can name users, so the facts are built per app and user.
        facts: dict[tuple[str, str], dict[str, Any]] = {}
        for (connection, msg_id), sub in list(self._subs.items()):
            if sub.kind != "entities":
                continue
            record = self._manager.apps.get(sub.app_id)
            if record is None or not self._manager.may_open(record, connection.user):
                continue
            key = (sub.app_id, connection.user.id)
            if key not in facts:
                facts[key] = build_facts(self._hass, record, {connection.user.id})
            connection.send_message(event_message(msg_id, facts[key]))
