"""Registry facts for the entities an app may read (architecture section 5)."""

from __future__ import annotations

from collections.abc import Mapping
from typing import Any

from homeassistant.core import HomeAssistant
from homeassistant.helpers import area_registry as ar
from homeassistant.helpers import device_registry as dr
from homeassistant.helpers import entity_registry as er
from homeassistant.helpers import floor_registry as fr
from homeassistant.helpers import label_registry as lr

from .enforce import device_class_of, effective_access, read_refusal


def _strip_prefix(text: str, prefix: str) -> str:
    """`text` without a leading `prefix ` when something remains."""
    if prefix and text.startswith(f"{prefix} ") and text[len(prefix) + 1 :].strip():
        return text[len(prefix) + 1 :].strip()
    return text


def clean_name(
    hass: HomeAssistant,
    entity_id: str,
    entry: er.RegistryEntry | None,
    device: dr.BaseDeviceEntry | None,
    area_name: str | None,
) -> str:
    """Port of the frontend's `computeEntityEntryName`, then the area prefix stripped."""
    state = hass.states.get(entity_id)
    friendly = (state.attributes.get("friendly_name") if state else None) or entity_id
    part = (entry.name or entry.original_name) if entry else None
    if device is not None:
        device_name = device.name_by_user or device.name or ""
        stripped = _strip_prefix(part, device_name) if part else ""
        name = device_name if not stripped or stripped == device_name else stripped
        name = name or friendly
    else:
        name = part or str(friendly)
    if area_name:
        name = _strip_prefix(name, area_name)
    return name


def build_facts(
    hass: HomeAssistant, record: Mapping[str, Any], users: set[str]
) -> dict[str, Any]:
    """`{entities, areas, floors, labels}` for the entities the app may read, for these users."""
    ent_reg = er.async_get(hass)
    dev_reg = dr.async_get(hass)
    area_reg = ar.async_get(hass)
    floor_reg = fr.async_get(hass)
    label_reg = lr.async_get(hass)

    access = effective_access(hass, record)
    ids = {s.entity_id for s in hass.states.async_all()} | set(ent_reg.entities)
    entities: list[dict[str, Any]] = []
    area_ids: set[str] = set()
    label_ids: set[str] = set()
    for entity_id in sorted(ids):
        if read_refusal(hass, record, entity_id, users, access) is not None:
            continue
        entry = ent_reg.async_get(entity_id)
        device = (
            dev_reg.async_get(entry.device_id) if entry and entry.device_id else None
        )
        area_id = (entry.area_id if entry else None) or (
            device.area_id if device else None
        )
        area = area_reg.async_get_area(area_id) if area_id else None
        state = hass.states.get(entity_id)
        labels = sorted(entry.labels) if entry else []
        category = entry.entity_category if entry else None
        unit = (state.attributes.get("unit_of_measurement") if state else None) or (
            entry.unit_of_measurement if entry else None
        )
        entities.append(
            {
                "entity_id": entity_id,
                "name": clean_name(
                    hass, entity_id, entry, device, area.name if area else None
                ),
                "device_name": (device.name_by_user or device.name) if device else None,
                "area_id": area.id if area else None,
                "floor_id": area.floor_id if area else None,
                "labels": labels,
                "device_class": device_class_of(hass, entity_id),
                "unit": unit,
                "entity_category": category.value if category else None,
                "hidden": bool(entry and entry.hidden_by),
            }
        )
        if area:
            area_ids.add(area.id)
        label_ids.update(labels)

    areas = [
        {"area_id": a.id, "name": a.name, "floor_id": a.floor_id}
        for a in (area_reg.async_get_area(i) for i in sorted(area_ids))
        if a
    ]
    floors = [
        {"floor_id": f.floor_id, "name": f.name, "level": f.level}
        for f in (
            floor_reg.async_get_floor(i)
            for i in sorted({a["floor_id"] for a in areas if a["floor_id"]})
        )
        if f
    ]
    labels_out = [
        {"label_id": lab.label_id, "name": lab.name}
        for lab in (label_reg.async_get_label(i) for i in sorted(label_ids))
        if lab
    ]
    return {
        "entities": entities,
        "areas": areas,
        "floors": floors,
        "labels": labels_out,
    }
