"""Class 1, follow helpers only: a helper's actions are followed through an allow list.

The invariant: a call may not cause a change to an ungranted sensitive entity through a
helper. A helper acts through action steps kept in its options. The integration follows a
step only in one known shape, an entity service of a domain that is not a script, scene or
automation, aimed at plain entity ids, and only when a direct call of the same service would
not need a grant; its other data passes as written. Any other step makes the helper's
entities sensitive.

The tests are generated, not listed: over every action form Home Assistant's script
schema accepts, over every service the home describes (a helper's verdict is compared with
the verdict the direct call gets, never with a restatement of the integration's own
predicate), and over every step of every helper's config flow and options flow. What an
automation the owner wrote does on its own authority, and code outside Home Assistant's
engine, is not followed; docs/architecture.md section 5 states that scope.

The behaviour tests drive `check_call` and the websocket call, which the old design had
too, so they can be run against it; the unit tests import the new module inside the test.
"""

from __future__ import annotations

import json
from copy import deepcopy
from itertools import count
from pathlib import Path
from typing import Any

import pytest
from homeassistant import config_entries
from homeassistant.core import HomeAssistant
from homeassistant.generated import config_flows
from homeassistant.helpers import config_validation as cv
from homeassistant.helpers import entity_registry as er
from homeassistant.helpers import selector
from homeassistant.helpers.schema_config_entry_flow import (
    SchemaCommonFlowHandler,
    SchemaFlowFormStep,
)
from homeassistant.helpers.service import async_get_all_descriptions
from homeassistant.loader import async_get_integration
from pytest_homeassistant_custom_component.common import (
    MockConfigEntry,
    async_mock_service,
)
from pytest_homeassistant_custom_component.typing import MockHAClientWebSocket

from custom_components.app_builder.enforce import check_call
from custom_components.app_builder.errors import NOT_GRANTED, AppError
from custom_components.app_builder.limits import RateLimiter
from custom_components.app_builder.manager import AppManager

from .conftest import ask, code_of
from .forms import ALLOWED, CLOSED_FORMS, FORMS, KITCHEN, PLAIN, SCHEMA_REJECTS
from .helpers import field_table, page, record
from .house import load_every_component

APP = "kitchen"
Client = MockHAClientWebSocket
PROXY_DOMAINS = {"script", "scene", "automation"}


def seed(manager: AppManager, **kwargs: Any) -> None:
    manager.apps[APP] = record(APP, **kwargs)
    manager._pages[APP] = page()


async def template(hass: HomeAssistant, kind: str, name: str, **options: Any) -> None:
    entry = MockConfigEntry(
        domain="template", options={"template_type": kind, "name": name, **options}
    )
    entry.add_to_hass(hass)
    assert await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()


def relay_options(action: dict[str, Any]) -> dict[str, Any]:
    """Options of a template switch whose turn_on runs this step."""
    return {
        "value_template": "{{ true }}",
        "turn_on": [action],
        "turn_off": [
            {"action": "switch.turn_off", "target": {"entity_id": "switch.lamp"}}
        ],
    }


# ---- every action form Home Assistant's script schema accepts


def test_the_forms_cover_every_action_type_home_assistant_has() -> None:
    kinds = {cv.determine_script_action(step) for _, step, _ in FORMS}
    assert kinds == set(cv.ACTION_TYPE_SCHEMAS)
    assert len(ALLOWED) >= 8 and len(CLOSED_FORMS) >= 60


@pytest.mark.parametrize("name", [f[0] for f in FORMS])
def test_the_forms_are_the_kind_home_assistant_accepts(name: str) -> None:
    step = next(s for n, s, _ in FORMS if n == name)
    if name in SCHEMA_REJECTS:
        return
    cv.SCRIPT_SCHEMA([step])


@pytest.fixture
async def descriptions(hass: HomeAssistant, house: AppManager) -> dict[str, Any]:
    await load_every_component(hass)
    async_mock_service(hass, "shell_command", "unlock")
    return await async_get_all_descriptions(hass)


@pytest.fixture(scope="module")
def action_catalogue() -> list[dict[str, Any]]:
    """Keep a service catalogue snapshot for the pure scanner cases on this worker."""
    return []


@pytest.fixture
def action_descriptions(
    request: pytest.FixtureRequest, action_catalogue: list[dict[str, Any]]
) -> dict[str, Any]:
    # Load the real catalogue on first use. Individual cases get independent inputs.
    if not action_catalogue:
        action_catalogue.append(deepcopy(request.getfixturevalue("descriptions")))
    return deepcopy(action_catalogue[0])


def positions(step: dict[str, Any]) -> list[dict[str, Any]]:
    """Option sets that hold the step as a list item, a bare value, and nested deeper."""
    return [
        {"turn_on": [step]},
        {"turn_on": step},
        {"turn_on": [{"nested": {"deeper": [step]}}]},
        {"device_id": "0123456789abcdef0123456789abcdef", "turn_on": [step]},
    ]


@pytest.mark.parametrize("name", [f[0] for f in FORMS])
async def test_a_step_is_followed_in_one_shape_or_fails_closed(
    action_descriptions: dict[str, Any], name: str
) -> None:
    from custom_components.app_builder.actions import scan_actions

    step, ids = next((s, i) for n, s, i in FORMS if n == name)
    for options in positions(step):
        scan = scan_actions(action_descriptions, options)
        if ids is None:
            assert scan.closed and scan.entity_ids == set(), (name, options)
        else:
            assert not scan.closed and scan.entity_ids == ids, (name, options)


# Forms whose only template is the value of a closed data field.
VALUE_TEMPLATES = {
    "template-data-value",
    "template-data-nested",
    "template-block",
    "template-comment",
}
PROBE = "sensor.probe"


@pytest.mark.parametrize("name", [f[0] for f in FORMS])
async def test_a_closed_fields_template_is_followed_to_what_it_reads(
    action_descriptions: dict[str, Any], name: str
) -> None:
    """Any other template, and one whose reads have no bound, still fails closed."""
    from custom_components.app_builder.actions import scan_actions

    step, ids = next((s, i) for n, s, i in FORMS if n == name)
    for options in positions(step):
        bounded = scan_actions(action_descriptions, options, lambda _t: {PROBE})
        unbounded = scan_actions(action_descriptions, options, lambda _t: None)
        if name in VALUE_TEMPLATES:
            assert not bounded.closed and bounded.entity_ids == {KITCHEN, PROBE}, (
                options
            )
            assert unbounded.closed, options
        elif ids is None:
            assert bounded.closed and unbounded.closed, (name, options)
        else:
            assert not bounded.closed and bounded.entity_ids == ids, (name, options)


def test_the_options_of_a_helper_are_not_a_step_themselves() -> None:
    from custom_components.app_builder.actions import scan_actions

    scan = scan_actions({}, {"device_id": "0123456789abcdef0123456789abcdef", "x": "y"})
    assert not scan.closed and scan.entity_ids == set()


# ---- every service the home describes: a helper's step is judged as the direct call is

RELAY = "switch.relay"
# The light a helper step acts on, apart from the one a direct call acts on.
BEHIND = "light.behind_the_relay"


def step_of(svc: str, data: dict[str, Any], targeted: bool) -> dict[str, Any]:
    """The helper step that makes the same call as a direct call of the service."""
    step: dict[str, Any] = {"action": svc}
    if targeted:
        step["target"] = {"entity_id": BEHIND}
    if data:
        step["data"] = data
    return step


def sample_for(kind: str | None) -> Any:
    """A value for one field: the light behind the relay for an entity field; any other
    field's value passes to Home Assistant as written."""
    return BEHIND if kind == "entity" else "x"


def calls_of(
    descriptions: dict[str, Any],
) -> list[tuple[str, str, dict[str, Any], bool]]:
    """(label, service, data, whether it takes a target) for the bare call and each field."""
    out: list[tuple[str, str, dict[str, Any], bool]] = []
    for domain, services in sorted(descriptions.items()):
        for name, desc in sorted(services.items()):
            svc = f"{domain}.{name}"
            targeted = "target" in desc
            out.append((svc, svc, {}, targeted))
            for field, (kind, _) in field_table(desc).items():
                data = {field: sample_for(kind)}
                out.append((f"{svc}.{field}", svc, data, targeted))
    return out


@pytest.fixture
async def relay(
    hass: HomeAssistant, house: AppManager, tmp_path: Path
) -> MockConfigEntry:
    """One template switch whose turn_on the tests rewrite; it is never set up."""
    hass.config.media_dirs = {"local": str(tmp_path / "media")}
    hass.config.allowlist_external_dirs = {str(tmp_path / "media")}
    house.limiter = RateLimiter(clock=count(0.0, 2.0).__next__)
    entry = MockConfigEntry(
        domain="template", options={"template_type": "switch", "name": "Relay"}
    )
    entry.add_to_hass(hass)
    er.async_get(hass).async_get_or_create(
        "switch", "template", "relay", config_entry=entry, suggested_object_id="relay"
    )
    return entry


async def verdict(
    hass: HomeAssistant,
    svc: str,
    data: dict[str, Any],
    target: dict[str, Any],
    *,
    reads: str,
    grant: bool = False,
) -> str | None:
    """The code a call is refused with, or None when it passes every check."""
    domain, name = svc.split(".", 1)
    access = record(
        APP,
        reads=[reads],
        calls=[svc],
        sensitive=[svc] if grant else [],
        grants=[svc] if grant else [],
    )
    try:
        await check_call(hass, access, domain, name, data, target, [])
    except AppError as err:
        return err.code
    return None


async def test_a_helper_step_is_never_easier_than_the_same_direct_call(
    hass: HomeAssistant, descriptions: dict[str, Any], relay: MockConfigEntry
) -> None:
    """Whatever a direct call needs a grant for, a helper that runs it needs one too."""
    wrong: list[str] = []
    direct_refused = both_pass = 0
    for label, svc, data, targeted in calls_of(descriptions):
        target = {"entity_id": KITCHEN} if targeted else {}
        direct = await verdict(hass, svc, data, target, reads="light.*")
        step = step_of(svc, data, targeted)
        positions = [[step]]
        if direct == NOT_GRANTED:
            # The same step inside the containers a helper may hold.
            positions.append([{"if": [], "then": [step]}])
            positions.append([{"choose": [{"conditions": [], "sequence": [step]}]}])
        for turn_on in positions:
            hass.config_entries.async_update_entry(
                relay, options={**relay.options, "turn_on": turn_on}
            )
            helper = await verdict(
                hass, "switch.turn_on", {}, {"entity_id": RELAY}, reads="switch.*"
            )
            if direct == NOT_GRANTED and helper != NOT_GRANTED:
                wrong.append(f"{label}: direct {direct}, as a helper step {helper}")
            both_pass += direct is None and helper is None
        hass.config_entries.async_update_entry(
            relay, options={**relay.options, "turn_on": []}
        )
        direct_refused += direct == NOT_GRANTED
    assert not wrong, "\n".join(wrong)
    # Both sides are exercised: many calls are refused, and some pass as a helper step.
    assert direct_refused > 100 and both_pass > 20, (direct_refused, both_pass)


async def test_a_grant_for_a_direct_call_does_not_open_the_helper_that_runs_it(
    hass: HomeAssistant, descriptions: dict[str, Any], relay: MockConfigEntry
) -> None:
    """The grant is for the app's own call; the helper's owner never gave one."""
    held = 0
    for label, svc, data, targeted in calls_of(descriptions):
        target = {"entity_id": KITCHEN} if targeted else {}
        if await verdict(hass, svc, data, target, reads="light.*") != NOT_GRANTED:
            continue
        if (
            await verdict(hass, svc, data, target, reads="light.*", grant=True)
            == NOT_GRANTED
        ):
            continue
        held += 1
        hass.config_entries.async_update_entry(
            relay, options={**relay.options, "turn_on": [step_of(svc, data, targeted)]}
        )
        helper = await verdict(
            hass, "switch.turn_on", {}, {"entity_id": RELAY}, reads="switch.*"
        )
        assert helper == NOT_GRANTED, f"{label}: a grant for the app opened the helper"
        hass.config_entries.async_update_entry(
            relay, options={**relay.options, "turn_on": []}
        )
    assert held >= 1, held


async def test_a_template_switch_that_installs_an_update_installs_nothing(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    await load_every_component(hass)
    installs = async_mock_service(hass, "update", "install")
    step = {"action": "update.install", "target": {"entity_id": "update.firmware"}}
    await template(hass, "switch", "Relay", **relay_options(step))
    seed(house, reads=["switch.*"], calls=["switch.turn_on"])
    reply = await ask(
        member_ws,
        "app_builder/app/call",
        app_id=APP,
        domain="switch",
        service="turn_on",
        target={"entity_id": "switch.relay"},
    )
    await hass.async_block_till_done()
    assert code_of(reply) == "not_granted", reply
    assert installs == []


# ---- every helper platform's config schema


class Unset(dict[str, Any]):
    """Options that answer any key, so a step that reads an earlier step's choice builds."""

    def __missing__(self, key: str) -> str:
        return "sensor.probe"


def action_fields(schema: Any) -> list[str]:
    if schema is None:
        return []
    return [
        str(key)
        for key, val in schema.schema.items()
        if isinstance(val, selector.ActionSelector)
    ]


async def helper_forms(
    hass: HomeAssistant,
) -> tuple[dict[tuple[str, str, str], list[str]], list[str]]:
    """The action fields of every step of every helper's config flow and options flow.

    The key is (helper, flow, step). The second value lists the steps that could not be
    built, so the test can say what it did not reach.
    """
    found: dict[tuple[str, str, str], list[str]] = {}
    unwalked: list[str] = []
    for domain in sorted(config_flows.FLOWS["helper"]):
        try:
            integration = await async_get_integration(hass, domain)
            await integration.async_get_platform("config_flow")
        except Exception:
            unwalked.append(domain)
            continue
        handler = config_entries.HANDLERS[domain]
        # Some options flows read the entry's source sensor to build their form.
        entry = MockConfigEntry(domain=domain, options={"source": "sensor.probe"})
        entry.add_to_hass(hass)
        flows = {
            "config": (
                await hass.config_entries.flow.async_create_flow(
                    domain, context={"source": "user"}, data=None
                ),
                getattr(handler, "config_flow", {}),
            ),
            "options": (
                handler.async_get_options_flow(entry),
                getattr(handler, "options_flow", {}),
            ),
        }
        for kind, (flow, steps) in flows.items():
            flow.hass = hass
            flow.handler = entry.entry_id
            flow.context = {"source": "user"}  # type: ignore[typeddict-item]
            common = SchemaCommonFlowHandler(flow, steps, Unset())  # type: ignore[arg-type]
            for step_id, step in steps.items():
                if not isinstance(step, SchemaFlowFormStep) or step.schema is None:
                    continue
                try:
                    result = await common.async_step(step_id)
                except Exception:
                    unwalked.append(f"{domain}.{kind}.{step_id}")
                    continue
                found[(domain, kind, step_id)] = action_fields(
                    result.get("data_schema")
                )
        await hass.config_entries.async_remove(entry.entry_id)
    return found, unwalked


CLOSED_IN_HELPER = [
    pytest.param(
        {"data": "{{ {'entity_id': 'lock.' ~ 'front_door'} }}"}, id="data-template"
    ),
    # A closed field's template is followed to what it reads: a camera, every state.
    pytest.param(
        {"data": {"brightness_pct": "{{ state_attr('camera.porch', 'x') | int(0) }}"}},
        id="data-value-camera",
    ),
    pytest.param(
        {"data": {"brightness_pct": "{{ states | count }}"}},
        id="data-value-every-state",
    ),
    pytest.param(
        {"data": {"brightness_pct": "{{ 5 }}", "{{ 'x' }}": 1}}, id="data-key"
    ),
    pytest.param(
        {"target": {"entity_id": "{{ 'light.kitchen' }}"}}, id="target-template"
    ),
    pytest.param(
        {"data_template": {"entity_id": "{{ 'lock.' ~ 'front_door' }}"}},
        id="data_template",
    ),
    pytest.param({"target": {"area_id": "hall"}}, id="area"),
]


async def test_every_action_field_of_every_helper_platform_is_followed_or_fails_closed(
    hass: HomeAssistant, house: AppManager
) -> None:
    hass.states.async_set("camera.porch", "idle")
    found, unwalked = await helper_forms(hass)
    # The helpers this environment cannot open need libraries it lacks.
    assert {u.split(".")[0] for u in unwalked} <= {"otp"}, unwalked
    with_actions = {d for (d, _, _), fields in found.items() if fields}
    assert with_actions == {"template"}, found
    by_flow = {
        kind: {
            (step, f)
            for (d, k, step), fs in found.items()
            if d == "template" and k == kind
            for f in fs
        }
        for kind in ("config", "options")
    }
    # A helper's actions can be set by its options flow as well as its config flow.
    assert by_flow["config"] == by_flow["options"], by_flow
    fields = sorted(by_flow["config"] | by_flow["options"])
    assert len(fields) > 30, fields

    registry = er.async_get(hass)
    checked: list[str] = []
    wrong: list[str] = []
    for index, (platform, field) in enumerate(fields):
        variants: list[tuple[str, dict[str, Any], bool]] = [
            (
                "plain",
                {"action": "light.turn_on", "target": {"entity_id": KITCHEN}},
                True,
            ),
            (
                "data-value",
                {
                    "action": "light.turn_on",
                    "target": {"entity_id": KITCHEN},
                    "data": {"brightness_pct": "{{ 5 }}"},
                },
                True,
            ),
            (
                "free-text",
                {
                    "action": "light.turn_on",
                    "target": {"entity_id": KITCHEN},
                    "data": {"effect": "x"},
                },
                True,
            ),
        ]
        variants += [
            (
                p.id or "x",
                {
                    "action": "light.turn_on",
                    "target": {"entity_id": KITCHEN},
                    **p.values[0],
                },
                False,
            )
            for p in CLOSED_IN_HELPER
        ]
        variants.append(
            (
                "conversation",
                {"action": "conversation.process", "data": {"text": "x"}},
                False,
            )
        )
        variants.append(("scene", {"scene": "scene.welcome"}, False))
        # A check walks every helper of the home, so each field's are removed once they are checked.
        entries: list[MockConfigEntry] = []
        expectations: list[tuple[str, str, bool]] = []
        for variant, step, plain in variants:
            # Each helper acts on a light of its own, so no two share a device graph.
            step = json.loads(
                json.dumps(step).replace(
                    KITCHEN, f"light.t{index}_{variant.replace('-', '_')}"
                )
            )
            entry = MockConfigEntry(
                domain="template",
                options={"template_type": platform, "name": f"h{index}", field: [step]},
            )
            entry.add_to_hass(hass)
            entries.append(entry)
            entity = registry.async_get_or_create(
                platform,
                "template",
                f"{index}-{variant}",
                config_entry=entry,
                suggested_object_id=f"h{index}_{variant.replace('-', '_')}",
            )
            expectations.append(
                (entity.entity_id, f"{platform}.{field}.{variant}", plain)
            )
        for entity_id, label, plain in expectations:
            domain = entity_id.split(".", 1)[0]
            access = record(APP, reads=[f"{domain}.*"], calls=["homeassistant.turn_on"])
            try:
                await check_call(
                    hass,
                    access,
                    "homeassistant",
                    "turn_on",
                    {"entity_id": entity_id},
                    {},
                    [],
                )
                refused = False
            except AppError as err:
                refused = err.code == "not_granted"
                why = str(err)
                if not refused:
                    wrong.append(f"{label}: {err}")
            # A lock or an alarm panel needs a grant whatever it runs.
            sensitive_anyway = domain in ("lock", "alarm_control_panel")
            if plain and not sensitive_anyway and refused:
                wrong.append(f"{label}: a plain step was refused: {why}")
            if not plain and not refused:
                wrong.append(f"{label}: a step off the list was followed")
        checked += [entity_id for entity_id, _, _ in expectations]
        for entry in entries:
            await hass.config_entries.async_remove(entry.entry_id)
    by_platform = {e.split(".", 1)[0] for e in checked}
    assert len(checked) > 250, len(checked)
    assert not wrong, "\n".join(wrong)
    assert {"switch", "light", "cover", "fan", "number", "button"} <= by_platform


# ---- on a real template switch that runs the step


M1 = [
    pytest.param(
        {
            "action": "lock.unlock",
            "data": "{{ {'entity_id': 'lock.' ~ 'front_door'} }}",
        },
        id="data-as-a-template",
    ),
    pytest.param(
        {
            "action": "lock.unlock",
            "data_template": "{{ {'entity_id': 'lock.' ~ 'front_door'} }}",
        },
        id="data_template-as-a-template",
    ),
    pytest.param(
        {
            "action": "lock.unlock",
            "data": {"{{ 'entity' ~ '_id' }}": "{{ 'lock.' ~ 'front_door' }}"},
        },
        id="a-templated-data-key",
    ),
]
M2 = [
    pytest.param(
        {"action": "conversation.process", "data": {"text": "open the garage door"}},
        id="conversation.process",
    ),
    pytest.param({"action": "shell_command.unlock"}, id="shell_command"),
    pytest.param({"action": "rest_command.unlock"}, id="rest_command"),
    pytest.param({"action": "python_script.unlock"}, id="python_script"),
    pytest.param({"action": "intent_script.unlock"}, id="intent_script"),
    pytest.param(
        {
            "event": "call_service",
            "event_data": {"domain": "lock", "service": "unlock"},
        },
        id="event-call_service",
    ),
    pytest.param({"scene": "scene.welcome"}, id="scene-shorthand"),
]


@pytest.mark.parametrize("step", [*M1, *M2])
async def test_a_template_switch_whose_step_is_off_the_list_unlocks_and_opens_nothing(
    hass: HomeAssistant, house: AppManager, member_ws: Client, step: dict[str, Any]
) -> None:
    await template(hass, "switch", "Relay", **relay_options(step))
    seed(house, reads=["switch.*"], calls=["switch.turn_on"])
    reply = await ask(
        member_ws,
        "app_builder/app/call",
        app_id=APP,
        domain="switch",
        service="turn_on",
        target={"entity_id": "switch.relay"},
    )
    await hass.async_block_till_done()
    assert code_of(reply) == "not_granted", reply
    assert hass.states.get("lock.front_door").state == "locked"  # type: ignore[union-attr]
    assert hass.states.get("cover.garage_door").state == "closed"  # type: ignore[union-attr]


async def test_a_template_switch_with_a_followed_step_is_a_plain_switch(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    step = {**PLAIN, "data": {"brightness_pct": 50}}
    await template(hass, "switch", "Relay", **relay_options(step))
    seed(house, reads=["switch.*"], calls=["switch.turn_on"])
    reply = await ask(
        member_ws,
        "app_builder/app/call",
        app_id=APP,
        domain="switch",
        service="turn_on",
        target={"entity_id": "switch.relay"},
    )
    await hass.async_block_till_done()
    assert reply["success"], reply
    assert hass.states.get(KITCHEN).state == "on"  # type: ignore[union-attr]


async def test_a_template_switch_whose_step_sends_an_undescribed_key_runs_as_home_assistant_judges(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    """A key the service does not describe is data: it goes to Home Assistant, which
    refuses it, and nothing runs."""
    step = {**PLAIN, "data": {"x": "{{ 'a' }}"}}
    await template(hass, "switch", "Relay", **relay_options(step))
    seed(house, reads=["switch.*"], calls=["switch.turn_on"])
    reply = await ask(
        member_ws,
        "app_builder/app/call",
        app_id=APP,
        domain="switch",
        service="turn_on",
        target={"entity_id": "switch.relay"},
    )
    await hass.async_block_till_done()
    assert code_of(reply) == "service_validation_error", reply
    assert hass.states.get(KITCHEN).state == "off"  # type: ignore[union-attr]
    assert hass.states.get("lock.front_door").state == "locked"  # type: ignore[union-attr]


async def test_a_step_aimed_at_a_group_that_holds_a_lock_follows_the_group_to_its_members(
    hass: HomeAssistant, house: AppManager, member_ws: Client
) -> None:
    await hass.services.async_call(
        "group",
        "set",
        {"object_id": "mixed", "entities": [KITCHEN, "lock.front_door"]},
        blocking=True,
    )
    await hass.async_block_till_done()
    group = hass.states.get("group.mixed")
    assert group is not None and "lock.front_door" in group.attributes["entity_id"]
    step = {"action": "homeassistant.turn_on", "target": {"entity_id": "group.mixed"}}
    await template(hass, "switch", "Relay", **relay_options(step))
    seed(house, reads=["switch.*"], calls=["switch.turn_on"])
    reply = await ask(
        member_ws,
        "app_builder/app/call",
        app_id=APP,
        domain="switch",
        service="turn_on",
        target={"entity_id": "switch.relay"},
    )
    assert code_of(reply) == "not_granted", reply
