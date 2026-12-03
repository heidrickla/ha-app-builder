"""A home that loads every component this environment can set up, with the service
descriptions it answers, for the class tests that sweep every service.

A call's data goes to Home Assistant as the app sent it, so the sweep gives every field
that does not name entities the same value of every shape (`ANY`), a template among them,
and every field that names entities an id of the home.
"""

from __future__ import annotations

import copy
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import pytest
from homeassistant.core import HomeAssistant
from homeassistant.helpers import area_registry as ar
from homeassistant.helpers import device_registry as dr
from homeassistant.helpers import entity_registry as er
from homeassistant.helpers import floor_registry as fr
from homeassistant.helpers import label_registry as lr
from homeassistant.helpers.service import async_get_all_descriptions
from pytest_homeassistant_custom_component.common import MockConfigEntry

from custom_components.app_builder import rules
from custom_components.app_builder.const import DOMAIN
from custom_components.app_builder.enforce import Checked, check_call
from custom_components.app_builder.errors import AppError
from custom_components.app_builder.manager import AppManager

from .helpers import field_table, record
from .house import load_every_component

APP = "kitchen"
MOBILE = "notify.mobile_app_pixel"
# What an app may send in a field that names no entity: any shape, a template among them.
ANY: Any = {
    "any": ["text", 1, None, {"deeper": True}, "{{ states('lock.front_door') }}"]
}


@dataclass
class World:
    descriptions: dict[str, dict[str, dict[str, Any]]]
    ids: dict[str, Any]
    missing: list[str]


@pytest.fixture
async def world(hass: HomeAssistant, house: AppManager, tmp_path: Path) -> World:
    missing = await load_every_component(hass)
    floor = fr.async_get(hass).async_create("Ground")
    area = ar.async_get(hass).async_create("Kitchen", floor_id=floor.floor_id)
    label = lr.async_get(hass).async_create("Cosy")
    config = MockConfigEntry(domain="house")
    config.add_to_hass(hass)
    device = dr.async_get(hass).async_get_or_create(
        config_entry_id=config.entry_id, identifiers={("house", "kitchen-light")}
    )
    er.async_get(hass).async_update_entity(
        "light.kitchen",
        device_id=device.id,
        area_id=area.id,
        labels={label.label_id},
    )
    return World(
        await async_get_all_descriptions(hass),
        {
            "entity": "light.kitchen",
            "device": device.id,
            "area": area.id,
            "floor": floor.floor_id,
            "label": label.label_id,
            "target": {"entity_id": ["light.kitchen"]},
        },
        missing,
    )


def services(world: World) -> list[tuple[str, dict[str, Any]]]:
    """Every service the home describes, and a phone's notify service, which Home Assistant
    describes only once a phone registers."""
    out = [
        (f"{domain}.{name}", desc)
        for domain, described in sorted(world.descriptions.items())
        for name, desc in sorted(described.items())
        # app_builder.call is a step of an owned configuration, never an app's call.
        if domain != DOMAIN
    ]
    out.append((MOBILE, rules.mobile_app_description()))
    return out


def call_data(world: World, service: str, desc: dict[str, Any]) -> dict[str, Any]:
    """A call of every field: an id of the home where the field names entities, `ANY`
    everywhere else, and the kitchen light as the target of a service that takes one."""
    data: dict[str, Any] = {}
    for name, (kind, _) in field_table(desc).items():
        data[name] = (
            world.ids[kind] if rules.resolving(kind) is not None else copy.deepcopy(ANY)
        )
    if "target" in desc and not any(k in data for k in rules.TARGET_KEYS):
        data["entity_id"] = "light.kitchen"
    return data


async def run(
    hass: HomeAssistant,
    service: str,
    data: dict[str, Any],
    *,
    grants: list[dict[str, Any]] | None = None,
    users: set[str] | None = None,
) -> tuple[Checked | None, AppError | None]:
    """check_call for an app that reads everything and lists the service, with these
    grants (each also listed as sensitive); what runs, or the refusal."""
    domain, name = service.split(".", 1)
    app = record(APP, reads=["*"], calls=[service])
    app["grants"] = list(grants or [])
    app["manifest"]["access"]["sensitive"] = [g["item"] for g in app["grants"]]
    try:
        checked = await check_call(
            hass, app, domain, name, copy.deepcopy(data), {}, [], users=users
        )
    except AppError as err:
        return None, err
    return checked, None


def everyone(*items: str) -> list[dict[str, Any]]:
    """Grants of these items for everyone who may open the app."""
    return [{"item": i, "by": "admin", "at": "now"} for i in items]
