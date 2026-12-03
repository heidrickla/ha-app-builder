"""The mark that tells one helper, automation or script entity from a later one of the same id.

Home Assistant gives an entity that is deleted and made again under the same unique id its old
registry entry back, `id`, `created_at` and options included (`entity_registry.py`,
`async_get_or_create` and `async_remove`), and a helper made again under the same name gets
the same id (`collection.py`, `IDManager.generate_id`). So nothing Home Assistant keeps tells
the item the builder made from a person's later item of the same id. This module marks each
registry entry of a domain an app can own with a fresh random instance in its options
(`options["app_builder"]["instance"]`), whenever the entry is made, restored or not; the HA
broker records the mark of what it makes, and an item is an app's only while its mark is the
one recorded (`enforce.owned_ids`, and the broker's notes).
"""

from __future__ import annotations

import uuid
from collections.abc import Mapping
from typing import Any, Final

from homeassistant.core import CALLBACK_TYPE, Event, HomeAssistant, callback
from homeassistant.helpers import entity_registry as er

from .const import DOMAIN

# The domains an app can own: the storage-collection helpers, automations and scripts. The
# add-on's `HelperDomain` lists the same helpers.
OWNABLE: Final = frozenset(
    {
        "input_boolean",
        "input_button",
        "input_number",
        "input_text",
        "input_select",
        "input_datetime",
        "counter",
        "timer",
        "schedule",
        "automation",
        "script",
    }
)
KEY: Final = "instance"


def instance_of(entry: er.RegistryEntry | None) -> str | None:
    """The mark of a registry entry, or None when it has none."""
    if entry is None:
        return None
    options: Mapping[str, Any] = entry.options.get(DOMAIN) or {}
    mark = options.get(KEY)
    return mark if isinstance(mark, str) and mark else None


def _ownable(entry: er.RegistryEntry) -> bool:
    return entry.platform in OWNABLE and entry.domain == entry.platform


@callback
def async_track_instances(hass: HomeAssistant) -> CALLBACK_TYPE:
    """Mark every ownable entry that has no mark, then each one as it is made.

    The listener is a callback, so it runs inside the registry's create event: the mark is
    there before anything can read the new entry. A restored entry comes back with its old
    mark, and the create event replaces it.
    """
    registry = er.async_get(hass)

    @callback
    def mark(entity_id: str) -> None:
        entry = registry.async_get(entity_id)
        if entry is not None and _ownable(entry):
            options = dict(entry.options.get(DOMAIN) or {})
            options[KEY] = uuid.uuid4().hex
            registry.async_update_entity_options(entity_id, DOMAIN, options)

    @callback
    def created(event: Event[er.EventEntityRegistryUpdatedData]) -> None:
        mark(event.data["entity_id"])

    @callback
    def is_create(data: er.EventEntityRegistryUpdatedData) -> bool:
        return data["action"] == "create"

    unsub = hass.bus.async_listen(
        er.EVENT_ENTITY_REGISTRY_UPDATED, created, event_filter=is_create
    )
    for entry in list(registry.entities.values()):
        if _ownable(entry) and instance_of(entry) is None:
            mark(entry.entity_id)
    return unsub
