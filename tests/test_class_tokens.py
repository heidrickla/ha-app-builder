"""No camera or image access token reaches an app, by any path that hands it a state or
what a state holds (architecture section 5, Reads).

The camera and the image are Home Assistant's own entities, so their states carry the
token where core puts it: the `access_token` attribute and the `token` query of
`entity_picture`. Every app-facing output is read whole and searched for every token the
entities hold: the state list, the subscription's events (a token rotation is a state
change) and a service response that copies a state.
"""

from __future__ import annotations

import json
from typing import Any

import pytest
from homeassistant.components.camera import Camera
from homeassistant.components.image import ImageEntity
from homeassistant.core import HomeAssistant, ServiceCall, SupportsResponse
from homeassistant.helpers.service import async_set_service_schema
from homeassistant.setup import async_setup_component
from pytest_homeassistant_custom_component.common import MockPlatform, mock_platform
from pytest_homeassistant_custom_component.typing import MockHAClientWebSocket

from custom_components.app_builder import tokens
from custom_components.app_builder.manager import AppManager

from .conftest import ask
from .helpers import page, record

APP = "kitchen"
CAMERA, IMAGE = "camera.porch", "image.doorbell"


class HouseCamera(Camera):
    def __init__(self) -> None:
        super().__init__()
        self._attr_name = "Porch"
        self._attr_unique_id = "camera-porch"

    async def async_camera_image(
        self, width: int | None = None, height: int | None = None
    ) -> bytes | None:
        return b"jpeg"


class HouseImage(ImageEntity):
    def __init__(self, hass: HomeAssistant) -> None:
        super().__init__(hass)
        self._attr_name = "Doorbell"
        self._attr_unique_id = "image-doorbell"
        self._attr_content_type = "image/jpeg"

    async def async_image(self) -> bytes | None:
        return b"jpeg"


@pytest.fixture
async def pictured(hass: HomeAssistant, house: AppManager) -> list[Any]:
    """A real camera and a real image, and an app that may read both and call a service
    that answers with the camera's state. Set up before the websocket client, which
    freezes the router the camera's view registers on."""
    made: list[Any] = []

    async def cameras(
        hass: HomeAssistant, config: Any, add: Any, info: Any = None
    ) -> None:
        made.append(HouseCamera())
        add(made[-1:])

    async def images(
        hass: HomeAssistant, config: Any, add: Any, info: Any = None
    ) -> None:
        made.append(HouseImage(hass))
        add(made[-1:])

    mock_platform(hass, "house.camera", MockPlatform(async_setup_platform=cameras))
    mock_platform(hass, "house.image", MockPlatform(async_setup_platform=images))
    assert await async_setup_component(
        hass, "camera", {"camera": [{"platform": "house"}]}
    )
    assert await async_setup_component(
        hass, "image", {"image": [{"platform": "house"}]}
    )

    async def peek(call: ServiceCall) -> dict[str, Any]:
        state = hass.states.get(CAMERA)
        assert state is not None
        return {"camera": state.as_dict(), "token": state.attributes["access_token"]}

    hass.services.async_register(
        "house", "peek", peek, supports_response=SupportsResponse.ONLY
    )
    async_set_service_schema(hass, "house", "peek", {"fields": {}})
    await hass.async_block_till_done()
    house.apps[APP] = record(
        APP,
        reads=[CAMERA, IMAGE],
        calls=["house.peek"],
        sensitive=[CAMERA, "house.peek"],
        grants=[CAMERA, "house.peek"],
    )
    house._pages[APP] = page()
    return made


def held(made: list[Any]) -> set[str]:
    """Every token the entities hold, read from the entities themselves."""
    return {t for entity in made for t in entity.access_tokens}


def leaks(payload: Any, made: list[Any]) -> list[str]:
    """What of a token an output holds, named without the token itself."""
    text = json.dumps(payload, default=str)
    found = [f"a token of {len(t)} characters" for t in held(made) if t in text]
    if '"access_token"' in text:
        found.append("an access_token attribute")
    return found


async def test_the_state_list_gives_no_token(
    hass: HomeAssistant, pictured: list[Any], member_ws: MockHAClientWebSocket
) -> None:
    for entity_id in (CAMERA, IMAGE):
        raw = hass.states.get(entity_id)
        assert raw is not None and raw.attributes.get("access_token"), entity_id
        assert "token=" in raw.attributes["entity_picture"], entity_id
    reply = await ask(member_ws, "app_builder/app/states", app_id=APP)
    assert reply["success"], reply["error"]
    given = {s["entity_id"]: s for s in reply["result"]["states"]}
    assert set(given) >= {CAMERA, IMAGE}, sorted(given)
    assert leaks(reply, pictured) == []
    for entity_id in (CAMERA, IMAGE):
        attributes = given[entity_id]["attributes"]
        assert (
            attributes["entity_picture"]
            == f"/api/{entity_id.split('.')[0]}_proxy/{entity_id}"
        )
        assert attributes["friendly_name"]


async def test_a_state_change_event_gives_no_token(
    hass: HomeAssistant, pictured: list[Any], member_ws: MockHAClientWebSocket
) -> None:
    sub = await ask(member_ws, "app_builder/app/subscribe", app_id=APP)
    assert sub["success"], sub
    seen: dict[str, Any] = {}
    for entity in pictured:
        entity.async_update_token()
        entity.async_write_ha_state()
    while len(seen) < 2:
        event = (await member_ws.receive_json())["event"]
        seen[event["entity_id"]] = event
    assert set(seen) == {CAMERA, IMAGE}
    for entity_id, event in seen.items():
        assert event["new_state"] and event["old_state"], entity_id
    assert leaks(seen, pictured) == []


async def test_a_service_response_that_copies_a_state_gives_no_token(
    hass: HomeAssistant, pictured: list[Any], member_ws: MockHAClientWebSocket
) -> None:
    reply = await ask(
        member_ws,
        "app_builder/app/call",
        app_id=APP,
        domain="house",
        service="peek",
        return_response=True,
    )
    assert reply["success"], reply["error"]
    copied = reply["result"]["response"]["camera"]
    assert copied["entity_id"] == CAMERA
    assert [f for f in leaks(reply, pictured) if f.startswith("a token")] == []


# The cases of `addon/crates/ha/tests/tokens.rs`, so the two cuts are the same cut.
STRIP_CASES: list[tuple[dict[str, Any], dict[str, Any]]] = [
    (
        {"access_token": "abc", "entity_picture": "/api/camera_proxy/camera.x?token=abc", "friendly_name": "Porch"},
        {"entity_picture": "/api/camera_proxy/camera.x", "friendly_name": "Porch"},
    ),
    (
        {
            "entity_picture": "/api/media_player_proxy/media_player.x?token=abc&cache=1",
            "entity_picture_local": "/api/media_player_proxy/media_player.x?cache=1&token=abc#top",
        },
        {
            "entity_picture": "/api/media_player_proxy/media_player.x?cache=1",
            "entity_picture_local": "/api/media_player_proxy/media_player.x?cache=1#top",
        },
    ),
    (
        {"entity_picture": "/api/image_proxy/image.x?%74oken=a&token=b&token&tokens=keep"},
        {"entity_picture": "/api/image_proxy/image.x?tokens=keep"},
    ),
    (
        {
            "entity_picture": "https://images.example.com/cover.jpg?size=large",
            "friendly_name": "Den speaker",
            "wash_program": {"name": "cotton", "steps": [1, 2, 3]},
            "media_title": "/api/hls/x?authSig=whatever",
            "token": "a plain attribute named token",
        },
        {
            "entity_picture": "https://images.example.com/cover.jpg?size=large",
            "friendly_name": "Den speaker",
            "wash_program": {"name": "cotton", "steps": [1, 2, 3]},
            "media_title": "/api/hls/x?authSig=whatever",
            "token": "a plain attribute named token",
        },
    ),
    (
        {"entity_picture": None, "entity_picture_local": 7},
        {"entity_picture": None, "entity_picture_local": 7},
    ),
]  # fmt: skip


@pytest.mark.parametrize(("attributes", "expected"), STRIP_CASES)
def test_the_cut_is_the_builders_cut(
    attributes: dict[str, Any], expected: dict[str, Any]
) -> None:
    assert tokens.strip_tokens(attributes) == expected
