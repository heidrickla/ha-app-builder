"""M1, the one read rule, over every read path an app has (architecture section 5).

Every path (the state list, the live subscription, history and the entity facts) is crossed
with what is read: a light, the lock, the garage door, the alarm, a camera, a group holding
the camera, and a template sensor over each of them. The oracle is decision 1a, written
down here, not taken from the integration: reading a camera, or anything whose state shows
one, needs the grant; reading a lock, a garage door or the alarm does not.
"""

from __future__ import annotations

from unittest.mock import AsyncMock, patch

import pytest
from homeassistant.core import HomeAssistant
from pytest_homeassistant_custom_component.common import MockConfigEntry
from pytest_homeassistant_custom_component.typing import MockHAClientWebSocket

from custom_components.app_builder.manager import AppManager

from .conftest import ask
from .helpers import page, record

APP = "kitchen"
CAMERA = "camera.porch"
DIRECT = {
    "light": "light.kitchen",
    "lock": "lock.front_door",
    "garage": "cover.garage_door",
    "alarm": "alarm_control_panel.home_alarm",
    "camera": CAMERA,
    "camera_group": "group.cameras",
}
SUBJECTS = {**DIRECT, **{f"over_{k}": f"sensor.over_{k}" for k in DIRECT}}
# Decision 1a: what is or shows a camera needs the grant to be read.
NEEDS_GRANT = {"camera", "camera_group", "over_camera", "over_camera_group"}
SENTINEL = "light.porch"


@pytest.fixture
async def subjects(hass: HomeAssistant, house: AppManager) -> dict[str, str]:
    hass.states.async_set(CAMERA, "idle")
    await hass.services.async_call(
        "group", "set", {"object_id": "cameras", "entities": [CAMERA]}, blocking=True
    )
    for kind, entity_id in DIRECT.items():
        entry = MockConfigEntry(
            domain="template",
            options={
                "template_type": "sensor",
                "name": f"over {kind}",
                "state": f"{{{{ states('{entity_id}') }}}}",
            },
        )
        entry.add_to_hass(hass)
        assert await hass.config_entries.async_setup(entry.entry_id)
    await hass.async_block_till_done()
    for entity_id in SUBJECTS.values():
        assert hass.states.get(entity_id) is not None, entity_id
    return SUBJECTS


def seed(house: AppManager, granted: bool) -> None:
    house.apps[APP] = record(
        APP,
        reads=["*"],
        sensitive=[CAMERA] if granted else [],
        grants=[CAMERA] if granted else [],
    )
    house._pages[APP] = page()


async def read_by_path(
    hass: HomeAssistant, client: MockHAClientWebSocket
) -> dict[str, set[str]]:
    """What each read path gives the app, as entity ids."""
    out: dict[str, set[str]] = {}
    states = await ask(client, "app_builder/app/states", app_id=APP)
    assert states["success"], states
    out["states"] = {s["entity_id"] for s in states["result"]["states"]}
    facts = await ask(client, "app_builder/app/entities", app_id=APP)
    assert facts["success"], facts
    out["entities"] = {e["entity_id"] for e in facts["result"]["entities"]}
    await client.receive_json()  # the facts again, as the first event
    with patch(
        "custom_components.app_builder.websocket.async_history",
        AsyncMock(return_value={}),
    ):
        out["history"] = set()
        for entity_id in SUBJECTS.values():
            reply = await ask(
                client,
                "app_builder/app/history",
                app_id=APP,
                entity_id=entity_id,
                start="2026-10-26T00:00:00+00:00",
                end="2026-10-27T00:00:00+00:00",
                every=3600,
            )
            if reply["success"]:
                out["history"].add(entity_id)
    sub = await ask(client, "app_builder/app/subscribe", app_id=APP)
    assert sub["success"], sub
    for entity_id in [*SUBJECTS.values(), SENTINEL]:
        current = hass.states.get(entity_id)
        assert current is not None
        hass.states.async_set(
            entity_id, current.state, {**current.attributes, "bump": 1}
        )
    out["subscribe"] = set()
    while True:
        event = (await client.receive_json())["event"]
        if event["entity_id"] == SENTINEL:
            break
        out["subscribe"].add(event["entity_id"])
    return out


@pytest.mark.parametrize("granted", [False, True])
async def test_every_read_path_gives_what_decision_1a_allows(
    hass: HomeAssistant,
    house: AppManager,
    member_ws: MockHAClientWebSocket,
    subjects: dict[str, str],
    granted: bool,
) -> None:
    seed(house, granted)
    seen = await read_by_path(hass, member_ws)
    wrong: list[str] = []
    for path, ids in seen.items():
        for kind, entity_id in subjects.items():
            expected = granted or kind not in NEEDS_GRANT
            if (entity_id in ids) != expected:
                wrong.append(
                    f"{path} {kind}: {'given' if entity_id in ids else 'withheld'}"
                )
    assert not wrong, "\n".join(wrong)
