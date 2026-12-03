"""Repair issues the builder raises, and the fix flow that points to it."""

from __future__ import annotations

from collections.abc import Mapping
from typing import Final, override

from homeassistant.components.repairs import RepairsFlow, RepairsFlowResult
from homeassistant.core import HomeAssistant
from homeassistant.helpers import issue_registry as ir

from .const import CONF_BUILDER_URL, DOMAIN
from .gate import HELD_ISSUE, gate_of

# The placeholders each issue's texts use (en.json); a missing one would show as a raw {name}.
REQUIRED_PLACEHOLDERS: Final = {
    "provider_signed_out": ("provider",),
    "disk_full": ("free",),
    "chromium_missing": (),
    "local_model_unqualified": ("model",),
    "sidebar_write_failed": ("app",),
}

# Shown in the fix text when no builder link was configured.
DEFAULT_BUILDER_NAME = "the App Builder add-on"


def async_create_builder_issue(
    hass: HomeAssistant,
    issue_id: str,
    *,
    severity: ir.IssueSeverity,
    placeholders: Mapping[str, str] | None = None,
) -> None:
    """Raise a fixable issue; its id is also its translation key."""
    ir.async_create_issue(
        hass,
        DOMAIN,
        issue_id,
        is_fixable=True,
        is_persistent=False,
        severity=severity,
        translation_key=issue_id,
        translation_placeholders=dict(placeholders or {}),
    )


def async_delete_builder_issue(hass: HomeAssistant, issue_id: str) -> None:
    """Clear an issue once the builder reports the fault gone."""
    ir.async_delete_issue(hass, DOMAIN, issue_id)


class BuilderRepairFlow(RepairsFlow):
    """Show where the builder is; confirming clears the issue for now."""

    async def async_step_init(
        self, user_input: dict[str, str] | None = None
    ) -> RepairsFlowResult:
        """Start at the confirmation.

        Home Assistant passes the issue id as `user_input` on the first call, so
        the form cannot live here.
        """
        return await self.async_step_confirm()

    async def async_step_confirm(
        self, user_input: dict[str, str] | None = None
    ) -> RepairsFlowResult:
        """A form with no fields, whose text names the builder."""
        if user_input is not None:
            return self.async_create_entry(data={})
        # The flow manager passes an issue's placeholders only to its own stock
        # flow, so a custom flow reads them from the registry itself.
        issue = ir.async_get(self.hass).async_get_issue(DOMAIN, self.issue_id)
        placeholders = dict(issue.translation_placeholders or {}) if issue else {}
        placeholders["builder"] = self._builder_location()
        return self.async_show_form(
            step_id="confirm", description_placeholders=placeholders
        )

    def _builder_location(self) -> str:
        """The configured builder link, else a plain name for it."""
        for entry in self.hass.config_entries.async_entries(DOMAIN):
            if url := entry.data.get(CONF_BUILDER_URL):
                return str(url)
        return DEFAULT_BUILDER_NAME


class SidebarRepairFlow(BuilderRepairFlow):
    """Confirming writes the named users' sidebars again."""

    @override
    async def async_step_confirm(
        self, user_input: dict[str, str] | None = None
    ) -> RepairsFlowResult:
        """Show the confirmation; on submit retry and abort if it still fails."""
        if user_input is None:
            return await super().async_step_confirm(user_input)
        for entry in self.hass.config_entries.async_loaded_entries(DOMAIN):
            if not await entry.runtime_data.manager.async_retry_sidebar():
                return self.async_abort(reason="still_failing")
        return self.async_create_entry(data={})


class PageRepairFlow(BuilderRepairFlow):
    """Confirming checks every stored page again."""

    @override
    async def async_step_confirm(
        self, user_input: dict[str, str] | None = None
    ) -> RepairsFlowResult:
        """Show the confirmation; on submit abort while a stored page still fails."""
        if user_input is None:
            return await super().async_step_confirm(user_input)
        for entry in self.hass.config_entries.async_loaded_entries(DOMAIN):
            if not await entry.runtime_data.manager.async_recheck_pages():
                return self.async_abort(reason="still_failing")
        return self.async_create_entry(data={})


class HeldRepairFlow(BuilderRepairFlow):
    """Confirming judges the held automations and scripts again."""

    @override
    async def async_step_confirm(
        self, user_input: dict[str, str] | None = None
    ) -> RepairsFlowResult:
        """Show the confirmation; on submit judge again and abort while one is still held."""
        if user_input is None:
            return await super().async_step_confirm(user_input)
        if (gate := gate_of(self.hass)) is not None:
            gate.changed()
            await gate.async_recompute()
        if ir.async_get(self.hass).async_get_issue(DOMAIN, self.issue_id) is not None:
            return self.async_abort(reason="still_failing")
        return self.async_create_entry(data={})


async def async_create_fix_flow(
    hass: HomeAssistant,
    issue_id: str,
    data: dict[str, str | int | float | None] | None,
) -> RepairsFlow:
    """Create the fix flow for an App Builder issue."""
    if issue_id == "sidebar_write_failed":
        return SidebarRepairFlow()
    if issue_id == "page_needs_republish":
        return PageRepairFlow()
    if issue_id.startswith(f"{HELD_ISSUE}_"):
        return HeldRepairFlow()
    return BuilderRepairFlow()
