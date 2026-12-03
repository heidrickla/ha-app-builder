"""Sliding-window rate limits per app, user and operation."""

from __future__ import annotations

import time
from collections import deque
from collections.abc import Callable
from typing import Final

# operation: (calls allowed, window in seconds)
LIMITS: Final = {
    "page": (30, 60.0),
    "session": (30, 60.0),
    "states": (60, 60.0),
    "subscribe": (30, 60.0),
    "entities": (30, 60.0),
    "history": (30, 60.0),
    "call": (20, 1.0),
    "store_get": (20, 1.0),
    "store_set": (10, 1.0),
    "fetch": (30, 60.0),
}
# Live subscriptions one connection may hold across all apps.
MAX_SUBSCRIPTIONS: Final = 20


class RateLimiter:
    """Counts the attempts it allowed, so a refused flood stays bounded in memory."""

    def __init__(self, clock: Callable[[], float] = time.monotonic) -> None:
        self._clock = clock
        self._hits: dict[tuple[str, str, str], deque[float]] = {}

    def allow(self, app_id: str, user_id: str, op: str) -> bool:
        """Record one attempt; False when it is over the limit."""
        limit, window = LIMITS[op]
        now = self._clock()
        hits = self._hits.setdefault((app_id, user_id, op), deque())
        while hits and now - hits[0] >= window:
            hits.popleft()
        if len(hits) >= limit:
            return False
        hits.append(now)
        return True

    def forget(self, app_id: str) -> None:
        """Drop an app's counters when it is unpublished."""
        for key in [k for k in self._hits if k[0] == app_id]:
            del self._hits[key]
