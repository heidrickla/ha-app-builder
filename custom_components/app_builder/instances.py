"""The mark that tells one helper, automation or script entity the add-on's broker made from a
later one of the same id.

Home Assistant gives an entity that is deleted and made again under the same unique id its old
registry entry back, `id`, `created_at` and options included (`entity_registry.py`,
`async_get_or_create` and `async_remove`), and a helper made again under the same name gets
the same id (`collection.py`, `IDManager.generate_id`). So nothing Home Assistant keeps tells
the item the builder made from a person's later item of the same id. This module marks each
registry entry the broker makes with a fresh random instance in its options
(`options["app_builder"]["instance"]`), whenever the entry is made, restored or not; the HA
broker records the mark of what it makes, and an item is an app's only while its mark is the
one recorded (`enforce.owned_ids`, and the broker's notes).

The broker makes every item under an id no person picks (`addon/crates/ha/src/broker/owners.rs`):
an automation or a script under `ab_<nonce>`, a helper under the name `App Builder <nonce>`,
which Home Assistant turns into the item id `app_builder_<nonce>`, the nonce being 32 lowercase
hex digits. Only entries with such an id are marked; every other entry in the registry is left
as the person made it.
"""

from __future__ import annotations

import re
import uuid
from collections.abc import Collection, Mapping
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
# The unique id of an item the broker made: a configuration's id, or a helper's item id.
CONFIG_ID: Final = re.compile(r"ab_[0-9a-f]{32}")
HELPER_ID: Final = re.compile(r"app_builder_[0-9a-f]{32}")
CONFIG_DOMAINS: Final = frozenset({"automation", "script"})


def instance_of(entry: er.RegistryEntry | None) -> str | None:
    """The mark of a registry entry, or None when it has none."""
    if entry is None:
        return None
    options: Mapping[str, Any] = entry.options.get(DOMAIN) or {}
    mark = options.get(KEY)
    return mark if isinstance(mark, str) and mark else None


def made_by_broker(entry: er.RegistryEntry) -> bool:
    """Whether the entry is of an ownable domain and has an id the broker makes items under."""
    if entry.platform not in OWNABLE or entry.domain != entry.platform:
        return False
    form = CONFIG_ID if entry.domain in CONFIG_DOMAINS else HELPER_ID
    return form.fullmatch(entry.unique_id) is not None


@callback
def async_track_instances(hass: HomeAssistant) -> CALLBACK_TYPE:
    """Mark every entry the broker made that has no mark, then each one as it is made.

    The listener is a callback, so it runs inside the registry's create event: the mark is
    there before anything can read the new entry. A restored entry comes back with its old
    mark, and the create event replaces it.
    """
    registry = er.async_get(hass)

    @callback
    def mark(entity_id: str) -> None:
        entry = registry.async_get(entity_id)
        if entry is not None and made_by_broker(entry):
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
        if made_by_broker(entry) and instance_of(entry) is None:
            mark(entry.entity_id)
    return unsub


@callback
def async_clear_stray_marks(
    hass: HomeAssistant, recorded: Collection[str]
) -> list[str]:
    """Take the mark off every entry the broker did not make, and give the entity ids.

    Earlier versions marked every helper, automation and script; this leaves those entries as
    their owner made them. A mark an app record holds (`recorded`) stays, since that item is
    the app's, made by an earlier broker under an id of another form.
    """
    registry = er.async_get(hass)
    cleared: list[str] = []
    for entry in list(registry.entities.values()):
        mark = instance_of(entry)
        if mark is None or made_by_broker(entry) or mark in recorded:
            continue
        options = {
            k: v for k, v in (entry.options.get(DOMAIN) or {}).items() if k != KEY
        }
        registry.async_update_entity_options(entry.entity_id, DOMAIN, options or None)
        cleared.append(entry.entity_id)
    return cleared
