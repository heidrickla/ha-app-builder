"""A small home built from Home Assistant's own integrations, so a call takes the real service path.

The entities are minimal subclasses of the real lock, cover, light, alarm panel, camera and
weather entities; their services, schemas, group handling and permission checks are core's.
Scenes, scripts, input booleans, cover groups and conversation are core's too.
"""

from __future__ import annotations

import copy
from collections.abc import Callable
from typing import Any, ClassVar

from homeassistant.components.alarm_control_panel import (
    AlarmControlPanelEntity,
    AlarmControlPanelEntityFeature,
    AlarmControlPanelState,
)
from homeassistant.components.cover import (
    CoverDeviceClass,
    CoverEntity,
    CoverEntityFeature,
)
from homeassistant.components.light import ColorMode, LightEntity
from homeassistant.components.lock import LockEntity
from homeassistant.components.media_player import (
    MediaPlayerEntity,
    MediaPlayerEntityFeature,
)
from homeassistant.components.switch import SwitchEntity
from homeassistant.components.weather import WeatherEntity, WeatherEntityFeature
from homeassistant.core import HomeAssistant
from homeassistant.setup import async_setup_component
from pytest_homeassistant_custom_component.common import (
    MockModule,
    MockPlatform,
    mock_integration,
    mock_platform,
)

from .helpers import STORED


class HouseLight(LightEntity):
    _attr_supported_color_modes = frozenset({ColorMode.ONOFF})
    _attr_color_mode = ColorMode.ONOFF

    def __init__(self, name: str) -> None:
        self._attr_name = name
        self._attr_unique_id = f"light-{name}"
        self._attr_is_on = False

    async def async_turn_on(self, **kwargs: Any) -> None:
        self._attr_is_on = True
        self.async_write_ha_state()

    async def async_turn_off(self, **kwargs: Any) -> None:
        self._attr_is_on = False
        self.async_write_ha_state()


class HousePlayer(MediaPlayerEntity):
    _attr_supported_features = MediaPlayerEntityFeature.PLAY_MEDIA
    played: ClassVar[list[str]] = []

    def __init__(self, name: str) -> None:
        self._attr_name = name
        self._attr_unique_id = f"player-{name}"

    async def async_play_media(
        self, media_type: str, media_id: str, **kwargs: Any
    ) -> None:
        type(self).played.append(media_id)


class HouseSwitch(SwitchEntity):
    def __init__(self, name: str) -> None:
        self._attr_name = name
        self._attr_unique_id = f"switch-{name}"
        self._attr_is_on = False

    async def async_turn_on(self, **kwargs: Any) -> None:
        self._attr_is_on = True
        self.async_write_ha_state()

    async def async_turn_off(self, **kwargs: Any) -> None:
        self._attr_is_on = False
        self.async_write_ha_state()


class HouseLock(LockEntity):
    def __init__(self, name: str) -> None:
        self._attr_name = name
        self._attr_unique_id = f"lock-{name}"
        self._attr_is_locked = True

    async def async_lock(self, **kwargs: Any) -> None:
        self._attr_is_locked = True
        self.async_write_ha_state()

    async def async_unlock(self, **kwargs: Any) -> None:
        self._attr_is_locked = False
        self.async_write_ha_state()


class HouseCover(CoverEntity):
    _attr_supported_features = CoverEntityFeature.OPEN | CoverEntityFeature.CLOSE

    def __init__(self, name: str, device_class: CoverDeviceClass | None) -> None:
        self._attr_name = name
        self._attr_unique_id = f"cover-{name}"
        self._attr_device_class = device_class
        self._attr_is_closed = True

    async def async_open_cover(self, **kwargs: Any) -> None:
        self._attr_is_closed = False
        self.async_write_ha_state()

    async def async_close_cover(self, **kwargs: Any) -> None:
        self._attr_is_closed = True
        self.async_write_ha_state()


class HouseAlarm(AlarmControlPanelEntity):
    _attr_supported_features = AlarmControlPanelEntityFeature.ARM_AWAY
    _attr_code_arm_required = False

    def __init__(self, name: str) -> None:
        self._attr_name = name
        self._attr_unique_id = f"alarm-{name}"
        self._attr_alarm_state = AlarmControlPanelState.ARMED_AWAY

    async def async_alarm_disarm(self, code: str | None = None) -> None:
        self._attr_alarm_state = AlarmControlPanelState.DISARMED
        self.async_write_ha_state()


class HouseWeather(WeatherEntity):
    _attr_native_temperature = 20.0
    _attr_native_temperature_unit = "°C"
    _attr_condition = "sunny"
    _attr_supported_features = WeatherEntityFeature.FORECAST_DAILY

    forecasts = 0

    def __init__(self, name: str) -> None:
        self._attr_name = name
        self._attr_unique_id = f"weather-{name}"

    async def async_forecast_daily(self) -> list[Any]:
        type(self).forecasts += 1
        return [{"datetime": "2026-10-27T00:00:00+00:00", "native_temperature": 18.0}]


PLATFORMS: dict[str, Callable[[], list[Any]]] = {
    "light": lambda: [HouseLight("Kitchen"), HouseLight("Porch")],
    "media_player": lambda: [HousePlayer("Den")],
    "switch": lambda: [HouseSwitch("Strike"), HouseSwitch("Lamp")],
    "lock": lambda: [HouseLock("Front door")],
    "cover": lambda: [
        HouseCover("Garage door", CoverDeviceClass.GARAGE),
        HouseCover("Bedroom blind", CoverDeviceClass.BLIND),
    ],
    "alarm_control_panel": lambda: [HouseAlarm("Home alarm")],
    "weather": lambda: [HouseWeather("Home")],
}

CONFIG: dict[str, Any] = {
    "input_boolean": {"flag": {}},
    "scene": [
        {"name": "Evening", "entities": {"light.porch": "on"}},
        {"name": "Morning", "entities": {"light.kitchen": "on"}},
        {"name": "Welcome", "entities": {"lock.front_door": "unlocked"}},
    ],
    "script": {
        "ab_kitchen_run": {
            "sequence": [
                {
                    "action": "input_boolean.turn_on",
                    "target": {"entity_id": "input_boolean.flag"},
                }
            ]
        },
        "ab_kitchen_run_unlock": {
            "sequence": [
                {"action": "lock.unlock", "target": {"entity_id": "lock.front_door"}}
            ]
        },
        "panic": {
            "sequence": [
                {"action": "lock.unlock", "target": {"entity_id": "lock.front_door"}}
            ]
        },
    },
}


def _platform(make: Callable[[], list[Any]]) -> MockPlatform:
    async def setup(
        hass: HomeAssistant, config: Any, add: Any, info: Any = None
    ) -> None:
        add(make())

    return MockPlatform(async_setup_platform=setup)


async def build_house(hass: HomeAssistant) -> None:
    """Set up the home: real components, minimal real entities, a cover group over the garage."""
    HousePlayer.played.clear()
    assert await async_setup_component(hass, "homeassistant", {})
    assert await async_setup_component(hass, "persistent_notification", {})
    assert await async_setup_component(hass, "group", {})
    mock_integration(hass, MockModule("house"))
    for domain, make in PLATFORMS.items():
        mock_platform(hass, f"house.{domain}", _platform(make))
    for domain in PLATFORMS:
        platforms: list[dict[str, Any]] = [{"platform": "house"}]
        if domain == "cover":
            platforms.append(
                {
                    "platform": "group",
                    "name": "All doors",
                    "entities": ["cover.garage_door", "cover.bedroom_blind"],
                }
            )
        assert await async_setup_component(hass, domain, {domain: platforms})
    for domain, config in CONFIG.items():
        # What the home is set up with is what a reload reads back (see `stored_config`).
        STORED[domain] = copy.deepcopy(config)
        assert await async_setup_component(hass, domain, {domain: config})
    assert await async_setup_component(hass, "conversation", {})
    await hass.async_block_till_done()


# Core components whose services the class tests sweep, beyond the home above.
EXTRA_COMPONENTS: tuple[str, ...] = (
    "ai_task", "assist_satellite", "automation", "backup", "button", "calendar",
    "camera", "climate", "counter", "date", "datetime", "device_tracker", "fan",
    "ffmpeg", "frontend", "humidifier", "image", "input_button", "input_datetime",
    "input_number", "input_select", "input_text", "lawn_mower", "mqtt", "notify",
    "number", "person", "remote", "schedule", "select", "shell_command", "siren",
    "system_log", "template", "text", "time", "timer", "todo", "tts", "update",
    "vacuum", "valve", "water_heater", "zone",
)  # fmt: skip


async def load_every_component(hass: HomeAssistant) -> list[str]:
    """Set up the extra components; return those this environment cannot set up."""
    missing: list[str] = []
    for domain in EXTRA_COMPONENTS:
        if not await async_setup_component(hass, domain, {}):
            missing.append(domain)
    await hass.async_block_till_done()
    return missing
