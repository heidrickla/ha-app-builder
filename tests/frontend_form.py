"""What the Home Assistant frontend submits for a config flow form left untouched.

A port of home-assistant/frontend 20260930.5, the frontend core 2026.10.4 ships:
src/components/ha-form/compute-initial-ha-form-data.ts (the initial data) and
src/dialogs/config-flow/step-flow-form.ts `_submitStep` (the required-field check that
refuses Submit, and the data it sends). The schema is serialized the way core's flow
view serializes it. Field kinds this integration does not use raise, not guess.
"""

from __future__ import annotations

from typing import Any

import probatio
from homeassistant.helpers import config_validation as cv

_UNSET = object()


class RefusedByFrontend(AssertionError):
    """The frontend would refuse Submit: "Not all required fields are filled in."."""


def serialize(schema: probatio.Schema) -> list[dict[str, Any]]:
    """Serialize a step's data_schema as core's flow view sends it to the frontend."""
    return probatio.to_field_list(schema, custom_serializer=cv.custom_serializer)


def _hidden(fields: list[dict[str, Any]]) -> set[str]:
    # getHiddenFields: only fields with a `visible` condition can hide; none here.
    for field in fields:
        if field.get("visible", True) is not True:
            raise NotImplementedError(
                f"visible conditions are not ported: {field['name']}"
            )
    return set()


def _set_default(field: dict[str, Any], value: Any) -> Any:
    if "choose" in field.get("selector", {}):
        raise NotImplementedError(f"choose selectors are not ported: {field['name']}")
    return value


def initial_data(fields: list[dict[str, Any]]) -> dict[str, Any]:
    """computeInitialHaFormData."""
    data: dict[str, Any] = {}
    for field in fields:
        name = field["name"]
        suggested = (field.get("description") or {}).get("suggested_value")
        if suggested is not None:
            data[name] = _set_default(field, suggested)
        elif "default" in field:
            data[name] = _set_default(field, field["default"])
        elif field["type"] == "expandable":
            inner = initial_data(field["schema"])
            if field.get("required") or inner:
                data[name] = inner
        elif not field.get("required"):
            pass
        elif field["type"] == "boolean":
            data[name] = False
        elif field["type"] == "string":
            data[name] = ""
        elif field["type"] == "integer":
            data[name] = field.get("valueMin", 0)
        elif field["type"] == "constant":
            data[name] = field["value"]
        elif field["type"] == "float":
            data[name] = 0.0
        elif field["type"] == "select":
            if field["options"]:
                first = field["options"][0]
                data[name] = first[0] if isinstance(first, list | tuple) else first
        elif field["type"] == "positive_time_period_dict":
            data[name] = {"hours": 0, "minutes": 0, "seconds": 0}
        elif "selector" in field:
            raise NotImplementedError(f"selector initial values are not ported: {name}")
    return data


def all_required_filled(fields: list[dict[str, Any]], data: dict[str, Any]) -> bool:
    """checkAllRequiredFields in `_submitStep`."""
    hidden = _hidden(fields)
    for field in fields:
        if field["name"] in hidden:
            continue
        value = data.get(field["name"], _UNSET)
        if field.get("required") and (value is _UNSET or value == ""):
            return False
        if field["type"] != "expandable":
            continue
        if not field.get("required") and value is _UNSET:
            continue
        if not all_required_filled(field["schema"], value):
            return False
    return True


def submission(fields: list[dict[str, Any]], data: dict[str, Any]) -> dict[str, Any]:
    """The toSendData of `_submitStep`: empty and read-only top-level values are dropped."""
    hidden = _hidden(fields)
    by_name = {field["name"]: field for field in fields}
    sent: dict[str, Any] = {}
    for key, value in data.items():
        if key in hidden or value == "":
            continue
        selector = by_name.get(key, {}).get("selector") or {}
        options = next(iter(selector.values()), None) or {}
        if isinstance(options, dict) and options.get("read_only"):
            continue
        sent[key] = value
    return sent


def untouched(result: Any) -> dict[str, Any]:
    """What Submit sends for this form result when nobody touches a field."""
    fields = serialize(result["data_schema"])
    data = initial_data(fields)
    if not all_required_filled(fields, data):
        raise RefusedByFrontend(f"Not all required fields are filled in: {data}")
    return submission(fields, data)
