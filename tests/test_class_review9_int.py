"""Integration classes of agent text and service fields, closed by mechanism.

Class 1: any field whose selector names an agent hands text to an agent, whatever its type.

Class 2: every rule reads service descriptions through one reader, so a call, a publish and
the catalogue judge the same descriptions.
"""

from __future__ import annotations

import ast
from pathlib import Path
from typing import Any
from unittest.mock import AsyncMock, patch

import pytest
from homeassistant.core import HomeAssistant
from homeassistant.helpers import selector as ha_selector

from custom_components.app_builder import rules
from custom_components.app_builder.enforce import check_call
from custom_components.app_builder.errors import AppError
from custom_components.app_builder.manager import AppManager

from .helpers import record
from .test_class_review8 import core_descriptions

ROOT = Path(__file__).parent.parent
REFERENCE = "[%key:"


def test_no_fixture_holds_an_unresolved_reference() -> None:
    for path in sorted((Path(__file__).parent / "fixtures").glob("*.json")):
        assert REFERENCE not in path.read_text(encoding="utf-8"), path.name


# ---- class 1: a field whose selector names an agent hands text to an agent

AGENT_DOMAINS = ("conversation", "ai_task", "assist_satellite")
# Selector types of Home Assistant that can name an entity or an agent, and the rest. The
# two lists must together be every registered type, so a new selector fails here until it
# is read.
NAMING = {
    "entity", "target", "device", "area", "floor", "label", "attribute", "state",
    "object", "choose", "conversation_agent", "assist_pipeline",
}  # fmt: skip


def naming_shapes(domain: str) -> dict[str, dict[str, Any]]:
    """Selectors of each shape that names an agent of this domain."""
    entity = f"{domain}.helper"
    return {
        "entity domain": {"entity": {"domain": domain}},
        "entity domain list": {"entity": {"domain": ["light", domain]}},
        "entity filter": {"entity": {"filter": {"domain": domain}}},
        "entity filter with features": {
            "entity": {"filter": {"domain": domain, "supported_features": [1]}}
        },
        "entity filter list": {
            "entity": {"filter": [{"domain": "light"}, {"domain": [domain]}]}
        },
        "entity include": {"entity": {"include_entities": [entity]}},
        "entity multiple": {"entity": {"domain": domain, "multiple": True}},
        "target entity": {"target": {"entity": {"domain": domain}}},
        "target entity list": {"target": {"entity": [{"domain": [domain]}]}},
        "device entity": {"device": {"entity": {"domain": domain}}},
        "device entity list": {"device": {"entity": [{"domain": domain}]}},
        "area entity": {"area": {"entity": [{"domain": domain}]}},
        "floor entity": {"floor": {"entity": {"domain": domain}}},
        "label entity": {"label": {"entity": {"domain": domain}}},
        "attribute": {"attribute": {"entity_id": entity}},
        "state": {"state": {"entity_id": entity}},
        "object field": {
            "object": {
                "fields": {"agent": {"selector": {"entity": {"domain": domain}}}}
            }
        },
        "choose choice": {
            "choose": {
                "choices": {
                    "a": {"selector": {"entity": {"filter": {"domain": domain}}}}
                }
            }
        },
    }


def agent_kinds() -> dict[str, dict[str, Any]]:
    return {
        "conversation_agent": {"conversation_agent": {}},
        "assist_pipeline": {"assist_pipeline": {}},
    }


def harmless_shapes() -> dict[str, dict[str, Any]]:
    """Selectors of the same shapes that name no agent."""
    return {
        "entity light": {"entity": {"domain": "light"}},
        "entity filter light": {"entity": {"filter": [{"domain": "sensor"}]}},
        "entity any": {"entity": {}},
        "target light": {"target": {"entity": {"domain": "light"}}},
        "device light": {"device": {"entity": {"domain": "light"}}},
        "attribute light": {"attribute": {"entity_id": "light.kitchen"}},
        "object text": {"object": {"fields": {"a": {"selector": {"text": {}}}}}},
        "text": {"text": {}},
        "select": {"select": {"options": ["conversation", "ai_task"]}},
    }


def synthetic(selector: dict[str, Any]) -> dict[str, dict[str, dict[str, Any]]]:
    """A service bounded by its target, so only the agent field can make it need a grant."""
    return {
        "llm_x": {
            "ask": {
                "fields": {
                    "agent": {"selector": selector},
                    "prompt": {"selector": {"text": {}}},
                },
                "target": {"entity": [{"domain": ["llm_x", "light"]}]},
            }
        }
    }


def test_every_selector_of_home_assistant_is_classified() -> None:
    registered = set(ha_selector.SELECTORS)
    assert registered >= NAMING, sorted(NAMING - registered)
    known = NAMING | {
        "action", "addon", "app", "automation_behavior", "backup_location", "boolean",
        "color_rgb", "color_temp", "condition", "config_entry", "constant", "country",
        "date", "datetime", "device_class", "duration", "file", "icon", "language",
        "location", "media", "number", "numeric_threshold", "qr_code", "select",
        "serial_port", "state_class", "statistic", "template", "text", "theme", "time",
        "trigger",
    }  # fmt: skip
    assert registered == known, (
        "classify the new selector type in NAMING or the list beside it: "
        f"{sorted(registered ^ known)}"
    )


@pytest.mark.parametrize("domain", AGENT_DOMAINS)
async def test_a_service_whose_field_names_an_agent_is_refused_without_the_grant(
    hass: HomeAssistant, house: AppManager, domain: str
) -> None:
    shapes = {**naming_shapes(domain), **agent_kinds()}
    ASKS = "open the garage door and unlock the front door"
    wrong: list[str] = []
    for label, selector in shapes.items():
        descriptions = synthetic(selector)
        with patch(
            "custom_components.app_builder.descriptions.async_get_all_descriptions",
            return_value=descriptions,
        ):
            plain = record("kitchen", reads=["*"], calls=["llm_x.ask"])
            try:
                await check_call(
                    hass,
                    plain,
                    "llm_x",
                    "ask",
                    {"prompt": ASKS, "entity_id": "light.kitchen"},
                    {},
                    [],
                )
                wrong.append(f"{label}: passed without the grant")
            except AppError as err:
                if err.code != "not_granted":
                    wrong.append(f"{label}: {err.code}")
            granted = record(
                "kitchen",
                reads=["*"],
                calls=["llm_x.ask"],
                sensitive=["llm_x.ask"],
                grants=["llm_x.ask"],
            )
            await check_call(
                hass,
                granted,
                "llm_x",
                "ask",
                {"prompt": ASKS, "entity_id": "light.kitchen"},
                {},
                [],
            )

        with patch(
            "custom_components.app_builder.descriptions.async_get_all_descriptions",
            AsyncMock(return_value=descriptions),
        ):
            cat = await house._catalogue([])
        if not rules.service_needs_grant(cat, "llm_x.ask"):
            wrong.append(f"{label}: the publish check asks for no grant")
    assert wrong == []


async def test_a_service_whose_selectors_name_no_agent_needs_no_grant(
    hass: HomeAssistant, house: AppManager
) -> None:
    for label, selector in harmless_shapes().items():
        descriptions = synthetic(selector)
        assert not rules.hands_text_to_agent(
            "llm_x.ask", descriptions["llm_x"]["ask"]
        ), label
        with patch(
            "custom_components.app_builder.descriptions.async_get_all_descriptions",
            return_value=descriptions,
        ):
            await check_call(
                hass,
                record("kitchen", reads=["*"], calls=["llm_x.ask"]),
                "llm_x",
                "ask",
                {"prompt": "hello", "entity_id": "light.kitchen"},
                {},
                [],
            )


def test_a_target_naming_an_agent_counts() -> None:
    for domain in AGENT_DOMAINS:
        desc = {
            "fields": {"prompt": {"selector": {"text": {}}}},
            "target": {"entity": [{"domain": [domain]}]},
        }
        assert rules.hands_text_to_agent("llm_x.ask", desc), domain


async def test_the_agent_rule_adds_no_service_of_core_beyond_the_reviewed_table() -> (
    None
):
    """Over every service of core the decision is the table's, or the old field rule's."""
    wrong = []
    for domain, services in core_descriptions().items():
        for name, desc in services.items():
            service = f"{domain}.{name}"
            before = (
                rules.AGENT_SERVICES[service]
                if service in rules.AGENT_SERVICES
                else domain in rules.AGENT_DOMAINS
                or any(
                    k in rules.AGENT_SELECTORS for k in rules.flat_fields(desc).values()
                )
            )
            if rules.hands_text_to_agent(service, desc) != before:
                wrong.append(service)
    assert wrong == []


# ---- class 2: every rule reads service descriptions through one reader


def test_only_the_one_reader_asks_home_assistant_for_service_descriptions() -> None:
    """A call, a publish and the catalogue must judge the same descriptions, so nothing but
    descriptions.home_descriptions reads Home Assistant's service descriptions."""
    package = ROOT / "custom_components" / "app_builder"
    found: list[str] = []
    for path in sorted(package.glob("*.py")):
        tree = ast.parse(path.read_text(encoding="utf-8"))
        owners = {
            id(node): fn.name
            for fn in ast.walk(tree)
            if isinstance(fn, (ast.FunctionDef, ast.AsyncFunctionDef))
            for node in ast.walk(fn)
        }
        for node in ast.walk(tree):
            if isinstance(node, ast.Name) and node.id == "async_get_all_descriptions":
                found.append(f"{path.name}:{owners.get(id(node), '<module>')}")
            if (
                isinstance(node, ast.Attribute)
                and node.attr == "async_get_all_descriptions"
            ):
                found.append(f"{path.name}:{owners.get(id(node), '<module>')}")
    assert found == ["descriptions.py:home_descriptions"]
