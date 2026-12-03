"""The error codes of the websocket API, and the exception that carries one."""

from __future__ import annotations

from typing import TYPE_CHECKING, Final

from homeassistant.exceptions import HomeAssistantError

from .const import DOMAIN

if TYPE_CHECKING:
    from .rules import Needs

APP_NOT_FOUND: Final = "app_not_found"
ACCESS_DENIED: Final = "access_denied"
OUTSIDE_MANIFEST: Final = "outside_manifest"
NOT_GRANTED: Final = "not_granted"
INVALID_TARGET: Final = "invalid_target"
HOST_NOT_ALLOWED: Final = "host_not_allowed"
FETCH_FAILED: Final = "fetch_failed"
FETCH_TIMEOUT: Final = "fetch_timeout"
TOO_LARGE: Final = "too_large"
RATE_LIMITED: Final = "rate_limited"
HISTORY_UNAVAILABLE: Final = "history_unavailable"
UNAUTHORIZED: Final = "unauthorized"
NOT_FOUND: Final = "not_found"
HOME_ASSISTANT_ERROR: Final = "home_assistant_error"
SERVICE_VALIDATION_ERROR: Final = "service_validation_error"
UPLOAD_INCOMPLETE: Final = "upload_incomplete"
PAGE_REJECTED: Final = "page_rejected"
INVALID_MANIFEST: Final = "invalid_manifest"
GRANT_MISSING: Final = "grant_missing"
OWNED_CONFLICT: Final = "owned_conflict"
UNKNOWN_COMMAND: Final = "unknown_command"


class AppError(HomeAssistantError):
    """A refusal that reaches the caller as a websocket error.

    The code is also its translation key (`exceptions.<code>` in en.json); the
    message names the item and travels as the `detail` placeholder. A refusal a grant
    would clear carries `needs`, what the grant would cover (`rules.Needs`); one no grant
    clears carries None.
    """

    def __init__(self, code: str, message: str, needs: Needs | None = None) -> None:
        super().__init__(
            message,
            translation_domain=DOMAIN,
            translation_key=code,
            translation_placeholders={"detail": message},
        )
        self.code = code
        self.message = message
        self.needs = needs
