"""Class 1 for owned scripts and automations: publish judges every step they run.

An owned script or automation runs without a user, for the app's whole audience. The
integration validates the configuration Home Assistant loaded for each owned entity and
checks every step as the app's own call would be checked; a step that is not a call
(an event, a device action) needs a grant, and a call whose service or target a template
picks needs the grant on its computed service or target. A template in any other data
value is data, which goes to Home Assistant as written. A template in a step that runs no
service is judged by what it reads. The add-on's own check of owned configurations is a
block list, so this is the check that decides.

The tests are generated over the same action forms as the helper tests, each placed in
every kind of owned configuration, and judged by what the websocket answers.
"""

from __future__ import annotations

import json
import re
from typing import Any
from unittest.mock import patch

import pytest
from homeassistant.auth.models import User
from homeassistant.core import HomeAssistant
from pytest_homeassistant_custom_component.typing import WebSocketGenerator

from custom_components.app_builder import rules
from custom_components.app_builder.manager import AppManager

from .conftest import ask, code_of
from .forms import FORMS
from .helpers import STORED, load_owned, record
from .house import load_every_component
from .test_admin import publish

PLAIN_NAME = re.compile(r"[a-z0-9_]+\.[a-z0-9_]+")
# A template marker anywhere in a step's JSON, apart from the integration's own predicate.
TEMPLATED = re.compile(r"\{[{%#]")
KINDS = ("automation", "legacy", "script")


GHOST = {
    "entity_id": "automation.ab_clock_ghost",
    "kind": "automation",
    "unique_id": "ab_clock_ghost",
    "item_id": "ghost",
}


# Forms a helper does not follow but an owned step may be: calls the app could make itself
# (plain text, a ruled field), which is all an owned step is judged as, and forms Home
# Assistant's validation turns into one (a lower-cased id, `enabled` as a boolean).
ALSO_ACCEPTED = {
    "target-entity-and-area",
    "text-field",
    "object-field",
    "tts-message",
    "response_variable",
    "disabled-as-text",
    "target-upper-case",
    "device-selector-field",
    # a template in a data value, which is data the step sends as written
    "template-data-value",
    "template-data-nested",
    "template-block",
    "template-comment",
}
# The keys of a call step whose template picks the service or what the step acts on.
PICKING_KEYS = ("action", "service", "service_template", "target", "entity_id")


# Followed by a helper, whose entities then count as the lock's; an owned step is a direct
# call of the lock, which needs the grant it does not have.
NEEDS_GRANT = {"lock-unlock"}


def slug(kind: str, index: int) -> str:
    return f"ab_clock_{kind}_{index}"


def owned_entry(kind: str, index: int) -> dict[str, str]:
    domain = "script" if kind == "script" else "automation"
    return {
        "entity_id": f"{domain}.{slug(kind, index)}",
        "kind": domain,
        "unique_id": slug(kind, index),
        "item_id": str(index),
    }


def late_entry(kind: str) -> dict[str, str]:
    """An entity the builder wrote after Home Assistant last loaded its configuration."""
    domain = "script" if kind == "script" else "automation"
    return {
        "entity_id": f"{domain}.ab_clock_late_{kind}",
        "kind": domain,
        "unique_id": f"ab_clock_late_{kind}",
        "item_id": f"late_{kind}",
    }


def store_steps(entry: dict[str, str], steps: list[dict[str, Any]]) -> None:
    """Writes the steps of an owned entity into the stored configuration without loading them.

    This is the builder's write: the file changes, and Home Assistant reloads it later.
    """
    key = entry["unique_id"]
    if entry["kind"] == "script":
        STORED["script"][key] = {"sequence": steps}
        return
    stored = {
        "id": key,
        "alias": key,
        "triggers": [{"trigger": "event", "event_type": "go"}],
        "actions": steps,
    }
    STORED["automation"] = [e for e in STORED["automation"] if e["id"] != key] + [
        stored
    ]


def picks_its_call(step: dict[str, Any]) -> bool:
    """Whether a template picks a call step's service or what it acts on: in its service,
    target or entity id, its data whole or as `data_template`, a data key, or a target key
    of its data."""
    if not any(k in step for k in ("action", "service", "service_template")):
        return False

    def templated(value: Any) -> bool:
        return bool(TEMPLATED.search(json.dumps(value)))

    data = step.get("data", {})
    return (
        templated({k: step.get(k) for k in PICKING_KEYS})
        or "data_template" in step
        or not isinstance(data, dict)
        or any(
            templated(k) or (k in rules.TARGET_KEYS and templated(v))
            for k, v in data.items()
        )
    )


def service_of(step: dict[str, Any]) -> str | None:
    name = step.get("action", step.get("service"))
    return name if isinstance(name, str) and PLAIN_NAME.fullmatch(name) else None


@pytest.fixture
async def owned_world(
    hass: HomeAssistant,
    house: AppManager,
    hass_admin_user: User,
    hass_ws_client: WebSocketGenerator,
) -> Any:
    """Every form loaded as an owned automation, legacy automation and script."""
    await load_every_component(hass)
    steps = {i: step for i, (_, step, _) in enumerate(FORMS)}
    await load_owned(
        hass,
        {slug("automation", i): [s] for i, s in steps.items()},
        {slug("script", i): [s] for i, s in steps.items()},
        {slug("legacy", i): [s] for i, s in steps.items()},
    )
    client = await hass_ws_client(hass)
    services = sorted({s for step in steps.values() if (s := service_of(step))})
    owns = [owned_entry(k, i)["entity_id"] for k in KINDS for i in steps]
    owns += [GHOST["entity_id"], *(late_entry(k)["entity_id"] for k in KINDS)]
    first = await publish(client, hass_admin_user)
    assert first["success"], first
    # The manifest check of publish is its own test; here the app may call and read all.
    house.apps["clock"] = record("clock", reads=["*"], calls=services, owns=owns)
    return client


async def set_owned(
    client: Any, user: User, *entries: dict[str, str]
) -> dict[str, Any]:
    return await ask(
        client,
        "app_builder/admin/set_owned",
        app_id="clock",
        owned=list(entries),
        acting_user_id=user.id,
    )


async def test_an_owned_configuration_is_published_only_when_every_step_is_on_the_list(
    hass: HomeAssistant, owned_world: Any, hass_admin_user: User
) -> None:
    wrong: list[str] = []
    loaded = accepted = 0
    for kind in KINDS:
        for index, (name, _, ids) in enumerate(FORMS):
            entry = owned_entry(kind, index)
            domain = entry["kind"]
            if hass.data[domain].get_entity(entry["entity_id"]) is None:
                continue
            loaded += 1
            reply = await set_owned(owned_world, hass_admin_user, entry)
            step = next(s for n, s, _ in FORMS if n == name)
            on_list = (ids is not None and name not in NEEDS_GRANT) or (
                name in ALSO_ACCEPTED
            )
            # A call a template picks needs a grant not given here; elsewhere a template is
            # data or a read.
            if reply["success"] != (on_list and not picks_its_call(step)):
                outcome = reply.get("error", {}).get("message", "accepted")
                wrong.append(f"{kind} {name}: {outcome[:150]}")
            accepted += reply["success"]
            if not reply["success"]:
                message = reply["error"]["message"]
                # Refused for what the step does, not because the manifest lacks the call.
                if "not in the app's calls" in message:
                    wrong.append(f"{kind} {name}: refused for the manifest: {message}")
    assert not wrong, "\n".join(wrong)
    assert loaded > 150 and accepted > 30, (loaded, accepted)


async def test_the_review_six_shape_through_an_owned_script_is_refused(
    hass: HomeAssistant, owned_world: Any, hass_admin_user: User
) -> None:
    index = next(i for i, (n, _, _) in enumerate(FORMS) if n == "lock-data-template")
    for kind in KINDS:
        reply = await set_owned(owned_world, hass_admin_user, owned_entry(kind, index))
        assert code_of(reply) == "owned_conflict", (kind, reply)


async def test_an_owned_entity_with_no_loaded_configuration_is_refused(
    hass: HomeAssistant, owned_world: Any, hass_admin_user: User
) -> None:
    reply = await set_owned(owned_world, hass_admin_user, GHOST)
    assert code_of(reply) == "owned_conflict", reply
    assert "is not loaded" in reply["error"]["message"]


async def test_the_steps_judged_are_the_ones_the_builder_wrote_not_the_ones_loaded_before(
    hass: HomeAssistant, owned_world: Any, hass_admin_user: User
) -> None:
    """Home Assistant reloads a written configuration after the write returns."""
    plain = next(i for i, (n, _, _) in enumerate(FORMS) if n == "plain")
    lock = next(i for i, (n, _, _) in enumerate(FORMS) if n == "lock-data-template")
    for kind in KINDS:
        entry = owned_entry(kind, plain)
        assert (await set_owned(owned_world, hass_admin_user, entry))["success"], kind
        store_steps(entry, [FORMS[lock][1]])
        reply = await set_owned(owned_world, hass_admin_user, entry)
        assert code_of(reply) == "owned_conflict", (kind, reply)


async def test_an_owned_entity_the_builder_wrote_after_the_last_load_is_published(
    hass: HomeAssistant, owned_world: Any, hass_admin_user: User
) -> None:
    plain = next(i for i, (n, _, _) in enumerate(FORMS) if n == "plain")
    lock = next(i for i, (n, _, _) in enumerate(FORMS) if n == "lock-data-template")
    for kind in KINDS:
        entry = late_entry(kind)
        assert hass.data[entry["kind"]].get_entity(entry["entity_id"]) is None
        store_steps(entry, [FORMS[plain][1]])
        reply = await set_owned(owned_world, hass_admin_user, entry)
        assert reply["success"], (kind, reply)
        assert hass.data[entry["kind"]].get_entity(entry["entity_id"]) is not None
        store_steps(entry, [FORMS[lock][1]])
        reply = await set_owned(owned_world, hass_admin_user, entry)
        assert code_of(reply) == "owned_conflict", (kind, reply)


async def test_an_owned_blueprint_automation_is_refused(
    hass: HomeAssistant, owned_world: Any, hass_admin_user: User
) -> None:
    entry = owned_entry("automation", 0)
    entity = hass.data["automation"].get_entity(entry["entity_id"])
    entity.raw_config = {**entity.raw_config, "use_blueprint": {"path": "x.yaml"}}
    # The reload would load the stored configuration over this one; the rule is what is tested.
    with patch.object(AppManager, "_load_owned"):
        reply = await set_owned(owned_world, hass_admin_user, entry)
    assert code_of(reply) == "owned_conflict", reply
    assert "blueprint" in reply["error"]["message"]
