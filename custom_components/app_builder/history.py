"""History reads for apps (architecture section 5): long-term statistics or state changes, bucketed."""

from __future__ import annotations

import itertools
import math
from datetime import datetime, timedelta
from typing import Any, Literal

from homeassistant.components.recorder import history, statistics
from homeassistant.core import HomeAssistant
from homeassistant.helpers.recorder import get_instance

from .errors import HISTORY_UNAVAILABLE, TOO_LARGE, AppError

MAX_SPAN = timedelta(days=8)
FNS = ("avg", "min", "max", "sum", "delta", "last")
STATISTICS_FROM = 3600  # seconds per bucket from which statistics are read
UNKNOWN_STATES = ("unavailable", "unknown", "")
MAX_ROWS = 100_000  # state rows read for one request
MAX_POINTS = 2_500  # points returned; 8 days at 300 s is 2,304


def default_fn(state_class: str | None) -> str:
    """`delta` for counters, else `avg`."""
    return "delta" if state_class in ("total", "total_increasing") else "avg"


def _number(state: str) -> float | None:
    try:
        value = float(state)
    except ValueError:
        return None
    return value if math.isfinite(value) else None


def fold_states(
    samples: list[tuple[float, float | None]],
    start: float,
    end: float,
    every: int,
    fn: str,
    *,
    resets: bool = False,
) -> list[dict[str, Any]]:
    """Buckets of `every` seconds over samples `(t, value)` sorted by t, in one pass.

    A value of None is an unavailable stretch: it counts for nothing, and a
    bucket it covers entirely is null. `avg` weights each value by the time it was
    in effect. `sum` adds the values recorded inside a bucket. `delta` is the
    last value less the value in effect at the bucket's start (the first recorded
    one when none was); with `resets` (a total_increasing counter) a fall is a
    reset and counts from zero.
    """
    points: list[dict[str, Any]] = []
    count = math.ceil((end - start) / every)
    n = len(samples)
    i = 0
    carried: float | None = None
    for k in range(count):
        b0 = start + k * every
        b1 = min(b0 + every, end)
        while i < n and samples[i][0] <= b0:
            carried = samples[i][1]
            i += 1
        # (value, seconds in effect inside the bucket)
        spans: list[tuple[float, float]] = []
        inside: list[float] = []
        cursor, current = b0, carried
        j = i
        while j < n and samples[j][0] < b1:
            t, v = samples[j]
            if current is not None:
                spans.append((current, t - cursor))
            if v is not None:
                inside.append(v)
            cursor, current = t, v
            j += 1
        if current is not None:
            spans.append((current, b1 - cursor))
        values = [v for v, _ in spans]
        v_out: float | None
        if not values:
            v_out = None
        elif fn == "min":
            v_out = min(values)
        elif fn == "max":
            v_out = max(values)
        elif fn == "last":
            v_out = values[-1]
        elif fn == "sum":
            v_out = sum(inside) if inside else carried
        elif fn == "delta":
            v_out = _delta(carried, inside, resets)
        else:
            total = sum(w for _, w in spans)
            v_out = sum(v * w for v, w in spans) / total if total > 0 else values[-1]
        points.append({"t": b0, "v": v_out})
    return points


def _delta(carried: float | None, inside: list[float], resets: bool) -> float | None:
    """The change over a bucket; a counter's reset counts the new value from zero."""
    chain = ([carried] if carried is not None else []) + inside
    if not chain:
        return None
    if not resets:
        return chain[-1] - chain[0]
    total = 0.0
    for before, after in itertools.pairwise(chain):
        total += after - before if after >= before else after
    return total


def fold_statistics(
    rows: list[dict[str, Any]], start: float, end: float, every: int, fn: str
) -> list[dict[str, Any]]:
    """Buckets of `every` seconds over statistics rows (`start` is epoch seconds).

    Rows are hours or days aligned to the clock, so the first may begin before
    `start`; it belongs to the first bucket. Each row lands in one bucket.
    """
    count = math.ceil((end - start) / every)
    buckets: list[list[dict[str, Any]]] = [[] for _ in range(count)]
    for row in rows:
        index = max(0, int((row["start"] - start) // every))
        if index < count:
            buckets[index].append(row)
    points: list[dict[str, Any]] = []
    for k, inside in enumerate(buckets):
        v_out: float | None = None
        if inside:
            if fn == "min":
                found = [r["min"] for r in inside if r.get("min") is not None]
                v_out = min(found) if found else None
            elif fn == "max":
                found = [r["max"] for r in inside if r.get("max") is not None]
                v_out = max(found) if found else None
            elif fn in ("delta", "sum"):
                found = [r["change"] for r in inside if r.get("change") is not None]
                v_out = sum(found) if found else None
            elif fn == "last":
                v_out = _last_reading(inside[-1])
            else:
                found = [r["mean"] for r in inside if r.get("mean") is not None]
                v_out = sum(found) / len(found) if found else None
        points.append({"t": start + k * every, "v": v_out})
    return points


def _last_reading(row: dict[str, Any]) -> float | None:
    """The meter's reading at the end of a row (its `state`), else the mean."""
    for key in ("state", "mean"):
        if row.get(key) is not None:
            return float(row[key])
    return None


def _read(
    hass: HomeAssistant,
    entity_id: str,
    start: datetime,
    end: datetime,
    every: int,
    fn: str,
    monotonic: bool,
) -> dict[str, Any]:
    """Runs in the recorder's executor."""
    t0, t1 = start.timestamp(), end.timestamp()
    if every >= STATISTICS_FROM:
        meta = statistics.get_metadata(hass, statistic_ids={entity_id})
        if meta:
            period: Literal["hour", "day"] = "hour" if every < 86400 else "day"
            info = meta[entity_id][1]
            unit = info.get("unit_of_measurement")
            unit_class = info.get("unit_class")
            # Statistics are read in their own unit so the one reported is the one
            # the numbers are in; Home Assistant would otherwise convert to the
            # state's current unit.
            result = statistics.statistics_during_period(
                hass,
                start.replace(minute=0, second=0, microsecond=0),
                end,
                {entity_id},
                period,
                {unit_class: unit} if unit_class and unit else None,
                {"mean", "min", "max", "change", "sum", "state"},
            )
            rows = [dict(r) for r in result.get(entity_id, [])]
            return {
                "kind": "numeric",
                "unit": unit,
                "points": fold_statistics(rows, t0, t1, every, fn),
                "source": "statistics",
            }
    changes = history.state_changes_during_period(
        hass,
        start,
        end,
        entity_id,
        no_attributes=True,
        include_start_time_state=True,
        limit=MAX_ROWS + 1,
    ).get(entity_id, [])
    if len(changes) > MAX_ROWS:
        raise AppError(TOO_LARGE, f"the span holds over {MAX_ROWS} state changes")
    known = [(s.last_changed.timestamp(), s.state) for s in changes]
    numbers = [(t, _number(v)) for t, v in known if v not in UNKNOWN_STATES]
    if numbers and all(n is not None for _, n in numbers):
        samples = [(t, None if v in UNKNOWN_STATES else _number(v)) for t, v in known]
        return {
            "kind": "numeric",
            "unit": None,
            "points": fold_states(samples, t0, t1, every, fn, resets=monotonic),
            "source": "history",
        }
    if len(known) > MAX_POINTS:
        raise AppError(TOO_LARGE, f"the span holds over {MAX_POINTS} state changes")
    return {
        "kind": "states",
        "unit": None,
        "points": [{"t": t, "state": v} for t, v in known],
        "source": "history",
    }


async def async_history(
    hass: HomeAssistant,
    entity_id: str,
    start: datetime,
    end: datetime,
    every: int,
    fn: str | None,
    compare: bool,
) -> dict[str, Any]:
    """The `app/history` result."""
    span = end - start
    if span <= timedelta(0) or span > MAX_SPAN:
        raise AppError(HISTORY_UNAVAILABLE, "the span is empty or over 8 days")
    try:
        instance = get_instance(hass)
    except KeyError as err:
        raise AppError(HISTORY_UNAVAILABLE, "the recorder is not loaded") from err

    state = hass.states.get(entity_id)
    state_class = state.attributes.get("state_class") if state else None
    chosen = fn or default_fn(state_class)
    monotonic = state_class == "total_increasing"
    result = await instance.async_add_executor_job(
        _read, hass, entity_id, start, end, every, chosen, monotonic
    )
    previous = None
    if compare:
        earlier = await instance.async_add_executor_job(
            _read, hass, entity_id, start - span, start, every, chosen, monotonic
        )
        previous = earlier["points"]
    unit = result["unit"] or (
        state.attributes.get("unit_of_measurement") if state else None
    )
    return {
        "entity_id": entity_id,
        "unit": unit,
        "kind": result["kind"],
        "points": result["points"],
        "previous": previous,
        "source": result["source"],
    }
