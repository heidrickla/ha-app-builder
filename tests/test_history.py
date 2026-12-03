"""History reads: the folds, the recorder and the statistics."""

from datetime import UTC, datetime, timedelta
from typing import Any
from unittest.mock import patch

import pytest
from freezegun.api import FrozenDateTimeFactory
from homeassistant.components.recorder import Recorder
from homeassistant.components.recorder.models import (
    StatisticData,
    StatisticMeanType,
    StatisticMetaData,
)
from homeassistant.components.recorder.statistics import async_import_statistics
from homeassistant.core import HomeAssistant
from pytest_homeassistant_custom_component.components.recorder.common import (
    async_wait_recording_done,
)

from custom_components.app_builder.errors import AppError
from custom_components.app_builder.history import (
    _number,
    async_history,
    default_fn,
    fold_states,
    fold_statistics,
)

START = datetime(2026, 10, 25, 10, 0, tzinfo=UTC)


@pytest.fixture
def recorder_db_url() -> str:
    """An in-memory database; the plugin's own fixture insists on running before `hass`."""
    return "sqlite://"


def test_default_fn_is_delta_for_counters() -> None:
    assert default_fn("total") == "delta"
    assert default_fn("total_increasing") == "delta"
    assert default_fn("measurement") == "avg"
    assert default_fn(None) == "avg"


def test_number_reads_finite_numbers_only() -> None:
    assert _number("3.5") == 3.5
    assert _number("nan") is None
    assert _number("inf") is None
    assert _number("on") is None


# one hour, two 30 minute buckets; the value 10 until minute 15, then 20
SAMPLES = [(0.0, 10.0), (900.0, 20.0)]


@pytest.mark.parametrize(
    ("fn", "want"),
    [
        ("avg", [15.0, 20.0]),
        ("min", [10.0, 20.0]),
        ("max", [20.0, 20.0]),
        ("last", [20.0, 20.0]),
        ("sum", [20.0, 20.0]),
        ("delta", [10.0, 0.0]),
    ],
)
def test_fold_states(fn: str, want: list[float]) -> None:
    points = fold_states(SAMPLES, 0.0, 3600.0, 1800, fn)
    assert [p["t"] for p in points] == [0.0, 1800.0]
    assert [p["v"] for p in points] == want


def test_fold_states_leaves_a_bucket_before_the_first_sample_empty() -> None:
    points = fold_states([(1900.0, 5.0)], 0.0, 3600.0, 1800, "avg")
    assert points[0]["v"] is None
    assert points[1]["v"] == 5.0


def test_fold_states_handles_a_short_last_bucket_and_a_sum_without_samples() -> None:
    points = fold_states([(0.0, 4.0)], 0.0, 2000.0, 1800, "sum")
    assert [p["v"] for p in points] == [4.0, 4.0]
    flat = fold_states([(0.0, 4.0)], 0.0, 1800.0, 1800, "avg")
    assert flat[0]["v"] == 4.0


ROWS = [
    {"start": 0.0, "mean": 10.0, "min": 8.0, "max": 12.0, "change": 1.0, "sum": 100.0},
    {
        "start": 3600.0,
        "mean": 20.0,
        "min": 18.0,
        "max": 22.0,
        "change": 2.0,
        "sum": 102.0,
    },
    {
        "start": 7200.0,
        "mean": None,
        "min": None,
        "max": None,
        "change": None,
        "sum": 110.0,
    },
]


@pytest.mark.parametrize(
    ("fn", "want"),
    [
        ("avg", [10.0, 20.0, None]),
        ("min", [8.0, 18.0, None]),
        ("max", [12.0, 22.0, None]),
        ("sum", [1.0, 2.0, None]),
        ("delta", [1.0, 2.0, None]),
        ("last", [10.0, 20.0, None]),
    ],
)
def test_fold_statistics(fn: str, want: list[float | None]) -> None:
    points = fold_statistics(ROWS, 0.0, 10800.0, 3600, fn)
    assert [p["v"] for p in points] == want


def test_fold_statistics_last_is_the_meter_reading_when_a_row_has_one() -> None:
    rows = [
        {"start": 0.0, "mean": None, "state": 105.0, "sum": 5.0},
        {"start": 3600.0, "mean": 9.0, "state": None, "sum": 6.0},
    ]
    points = fold_statistics(rows, 0.0, 7200.0, 3600, "last")
    assert [p["v"] for p in points] == [105.0, 9.0]


def test_fold_statistics_leaves_a_bucket_without_rows_empty() -> None:
    points = fold_statistics(ROWS[:1], 0.0, 7200.0, 3600, "avg")
    assert [p["v"] for p in points] == [10.0, None]


async def test_history_refuses_an_empty_or_long_span(hass: HomeAssistant) -> None:
    for span in (timedelta(0), timedelta(days=9), timedelta(days=-1)):
        with pytest.raises(AppError) as raised:
            await async_history(
                hass, "sensor.hall", START, START + span, 3600, None, False
            )
        assert raised.value.code == "history_unavailable"


async def test_history_needs_the_recorder(hass: HomeAssistant) -> None:
    with pytest.raises(AppError) as raised:
        await async_history(
            hass, "sensor.hall", START, START + timedelta(hours=1), 300, None, False
        )
    assert raised.value.code == "history_unavailable"
    assert "recorder" in raised.value.message


async def test_history_buckets_recorded_numbers(
    hass: HomeAssistant, recorder_mock: Recorder, freezer: FrozenDateTimeFactory
) -> None:
    freezer.move_to(START - timedelta(minutes=5))
    hass.states.async_set("sensor.hall", "10", {"unit_of_measurement": "C"})
    freezer.move_to(START + timedelta(minutes=20))
    hass.states.async_set("sensor.hall", "20", {"unit_of_measurement": "C"})
    freezer.move_to(START + timedelta(hours=1))
    await async_wait_recording_done(hass)

    result = await async_history(
        hass, "sensor.hall", START, START + timedelta(hours=1), 1800, "max", False
    )
    assert result["kind"] == "numeric"
    assert result["source"] == "history"
    assert result["unit"] == "C"
    assert result["previous"] is None
    assert [p["v"] for p in result["points"]] == [20.0, 20.0]

    again = await async_history(
        hass, "sensor.hall", START, START + timedelta(hours=1), 1800, None, True
    )
    assert [p["v"] for p in again["previous"]] == [None, 10.0]


async def test_history_returns_text_states_as_changes(
    hass: HomeAssistant, recorder_mock: Recorder, freezer: FrozenDateTimeFactory
) -> None:
    freezer.move_to(START - timedelta(minutes=5))
    hass.states.async_set("sensor.mode", "home")
    freezer.move_to(START + timedelta(minutes=10))
    hass.states.async_set("sensor.mode", "away")
    freezer.move_to(START + timedelta(hours=1))
    await async_wait_recording_done(hass)

    result = await async_history(
        hass, "sensor.mode", START, START + timedelta(hours=1), 300, None, False
    )
    assert result["kind"] == "states"
    assert [p["state"] for p in result["points"]] == ["home", "away"]


async def test_history_reads_long_term_statistics_for_wide_buckets(
    hass: HomeAssistant, recorder_mock: Recorder, freezer: FrozenDateTimeFactory
) -> None:
    freezer.move_to(START + timedelta(hours=3))
    hass.states.async_set("sensor.hall", "30", {"unit_of_measurement": "C"})
    metadata = StatisticMetaData(
        mean_type=StatisticMeanType.ARITHMETIC,
        has_sum=False,
        name=None,
        source="recorder",
        statistic_id="sensor.hall",
        unit_of_measurement="C",
        unit_class=None,
    )
    stats = [
        StatisticData(start=START, mean=10.0, min=8.0, max=12.0),
        StatisticData(start=START + timedelta(hours=1), mean=20.0, min=18.0, max=22.0),
    ]
    async_import_statistics(hass, metadata, stats)
    await async_wait_recording_done(hass)

    result = await async_history(
        hass, "sensor.hall", START, START + timedelta(hours=2), 3600, "avg", False
    )
    assert result["source"] == "statistics"
    assert result["unit"] == "C"
    assert [p["v"] for p in result["points"]] == [10.0, 20.0]

    day = await async_history(
        hass, "sensor.hall", START, START + timedelta(days=2), 86400, "max", False
    )
    assert day["source"] == "statistics"


async def test_history_defaults_a_total_sensor_to_delta(
    hass: HomeAssistant, recorder_mock: Recorder, freezer: FrozenDateTimeFactory
) -> None:
    freezer.move_to(START - timedelta(minutes=5))
    attrs: dict[str, Any] = {"state_class": "total_increasing"}
    hass.states.async_set("sensor.energy", "100", attrs)
    freezer.move_to(START + timedelta(minutes=10))
    hass.states.async_set("sensor.energy", "105", attrs)
    freezer.move_to(START + timedelta(hours=1))
    await async_wait_recording_done(hass)

    result = await async_history(
        hass, "sensor.energy", START, START + timedelta(hours=1), 3600 // 2, None, False
    )
    assert [p["v"] for p in result["points"]] == [5.0, 0.0]


# ---- units, partial hours, counters, gaps and caps


def test_a_counter_reset_counts_the_new_value_from_zero() -> None:
    samples: list[tuple[float, float | None]] = [
        (0.0, 100.0),
        (600.0, 5.0),
        (1200.0, 8.0),
    ]
    assert fold_states(samples, 0.0, 1800.0, 1800, "delta", resets=True)[0]["v"] == 8.0
    assert fold_states(samples, 0.0, 1800.0, 1800, "delta")[0]["v"] == -92.0


def test_an_unavailable_stretch_leaves_a_bucket_empty_and_counts_for_nothing() -> None:
    samples: list[tuple[float, float | None]] = [
        (0.0, 10.0),
        (600.0, None),
        (1200.0, 20.0),
    ]
    points = fold_states(samples, 0.0, 1800.0, 600, "avg")
    assert [p["v"] for p in points] == [10.0, None, 20.0]
    assert fold_states(samples, 0.0, 1800.0, 600, "last")[1]["v"] is None
    inside: list[tuple[float, float | None]] = [
        (0.0, 10.0),
        (200.0, None),
        (400.0, 20.0),
    ]
    assert fold_states(inside, 0.0, 600.0, 600, "avg")[0]["v"] == 15.0


def test_fold_states_reads_each_sample_a_bounded_number_of_times() -> None:
    class Counting(list[tuple[float, float | None]]):
        reads = 0

        def __getitem__(self, index: Any) -> Any:
            type(self).reads += 1
            return super().__getitem__(index)

    samples = Counting((float(t), float(t % 7)) for t in range(0, 100_000, 10))
    points = fold_states(samples, 0.0, 100_000.0, 100, "avg")
    assert len(points) == 1000
    assert Counting.reads < 10 * len(samples)


async def test_statistics_are_reported_in_their_own_unit(
    hass: HomeAssistant, recorder_mock: Recorder, freezer: FrozenDateTimeFactory
) -> None:
    freezer.move_to(START + timedelta(hours=3))
    hass.states.async_set("sensor.hall", "1.5", {"unit_of_measurement": "kWh"})
    metadata = StatisticMetaData(
        mean_type=StatisticMeanType.ARITHMETIC,
        has_sum=False,
        name=None,
        source="recorder",
        statistic_id="sensor.hall",
        unit_of_measurement="Wh",
        unit_class="energy",
    )
    async_import_statistics(
        hass, metadata, [StatisticData(start=START, mean=1000.0, min=900.0, max=1100.0)]
    )
    await async_wait_recording_done(hass)
    result = await async_history(
        hass, "sensor.hall", START, START + timedelta(hours=1), 3600, "avg", False
    )
    assert result["source"] == "statistics"
    assert result["unit"] == "Wh"
    assert [p["v"] for p in result["points"]] == [1000.0]


async def test_a_span_that_starts_inside_an_hour_keeps_that_hours_statistics(
    hass: HomeAssistant, recorder_mock: Recorder, freezer: FrozenDateTimeFactory
) -> None:
    freezer.move_to(START + timedelta(hours=3))
    hass.states.async_set("sensor.hall", "30", {"unit_of_measurement": "C"})
    metadata = StatisticMetaData(
        mean_type=StatisticMeanType.ARITHMETIC,
        has_sum=False,
        name=None,
        source="recorder",
        statistic_id="sensor.hall",
        unit_of_measurement="C",
        unit_class=None,
    )
    async_import_statistics(
        hass,
        metadata,
        [
            StatisticData(start=START, mean=10.0, min=8.0, max=12.0),
            StatisticData(
                start=START + timedelta(hours=1), mean=20.0, min=18.0, max=22.0
            ),
        ],
    )
    await async_wait_recording_done(hass)
    begin = START + timedelta(minutes=30)
    result = await async_history(
        hass, "sensor.hall", begin, begin + timedelta(hours=1), 3600, "min", False
    )
    assert [p["v"] for p in result["points"]] == [8.0]


async def test_a_span_with_too_many_state_changes_is_refused(
    hass: HomeAssistant, recorder_mock: Recorder, freezer: FrozenDateTimeFactory
) -> None:
    for minute in range(5):
        freezer.move_to(START + timedelta(minutes=minute))
        hass.states.async_set("sensor.hall", str(minute))
    freezer.move_to(START + timedelta(hours=1))
    await async_wait_recording_done(hass)
    with (
        patch("custom_components.app_builder.history.MAX_ROWS", 3),
        pytest.raises(AppError) as raised,
    ):
        await async_history(
            hass, "sensor.hall", START, START + timedelta(hours=1), 300, None, False
        )
    assert raised.value.code == "too_large"


async def test_text_states_beyond_the_point_cap_are_refused_not_returned(
    hass: HomeAssistant, recorder_mock: Recorder, freezer: FrozenDateTimeFactory
) -> None:
    for minute in range(5):
        freezer.move_to(START + timedelta(minutes=minute))
        hass.states.async_set("sensor.mode", f"mode{minute}")
    freezer.move_to(START + timedelta(hours=1))
    await async_wait_recording_done(hass)
    with (
        patch("custom_components.app_builder.history.MAX_POINTS", 3),
        pytest.raises(AppError) as raised,
    ):
        await async_history(
            hass, "sensor.mode", START, START + timedelta(hours=1), 300, None, False
        )
    assert raised.value.code == "too_large"
