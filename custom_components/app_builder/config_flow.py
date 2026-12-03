"""Config flow for App Builder."""

from __future__ import annotations

from typing import Any, override
from urllib.parse import urlsplit

import probatio as vol
from homeassistant.config_entries import ConfigFlow, ConfigFlowResult
from homeassistant.core import HomeAssistant
from homeassistant.data_entry_flow import section
from homeassistant.helpers.hassio import is_hassio
from homeassistant.helpers.service_info.hassio import HassioServiceInfo

from .const import (
    ADD_REPOSITORY_URL,
    ADDON_SLUG,
    CONF_ADVANCED,
    CONF_BUILDER_URL,
    DOMAIN,
    TITLE,
)


def normalize_builder_url(value: Any) -> str | None:
    """Return the builder link, or None for no link; raise ValueError if malformed.

    A link is an absolute http(s) URL (the builder in a container) or a path on
    this Home Assistant such as `/abc123_app_builder` (the add-on's sidebar entry).
    """
    if value is None:
        return None
    if not isinstance(value, str):
        raise ValueError("builder_url must be text")
    text = value.strip()
    if not text:
        return None
    if any(ch.isspace() for ch in text):
        raise ValueError("builder_url must not contain spaces")
    if text.startswith("/") and not text.startswith("//"):
        return text
    parts = urlsplit(text)
    if parts.scheme in ("http", "https") and parts.hostname:
        return text
    raise ValueError("builder_url must be a path or an http(s) URL")


def _form_schema() -> vol.Schema:
    return vol.Schema({vol.Optional(CONF_BUILDER_URL): str})


def _advanced_schema(collapsed: bool) -> vol.Schema:
    return vol.Schema(
        {
            # No default: the frontend fills a defaultless section from its fields'
            # suggested values; a default here would be sent in their place.
            vol.Required(CONF_ADVANCED): section(
                _form_schema(), {"collapsed": collapsed}
            )
        }
    )


class _NoSupervisor:
    """Marks a Home Assistant without Supervisor, where there is no add-on to find."""


NO_SUPERVISOR = _NoSupervisor()


class SupervisorUnavailable(Exception):
    """Supervisor did not answer the add-on list."""


async def addon_link(hass: HomeAssistant) -> str | None | _NoSupervisor:
    """Return the installed builder add-on's sidebar path, or None if it is not installed.

    The add-on's ingress panel is at /<slug>: <repository hash>_app_builder from a
    repository, local_app_builder from the local folder. A started one wins.
    """
    if not is_hassio(hass):
        return NO_SUPERVISOR
    # Imported here: aiohasupervisor is the hassio integration's requirement, and a
    # Container install without Supervisor may not have it.
    from aiohasupervisor import SupervisorError
    from aiohasupervisor.models import AddonState
    from homeassistant.components.hassio.handler import get_supervisor_client

    try:
        addons = await get_supervisor_client(hass).addons.list()
    except SupervisorError as err:
        raise SupervisorUnavailable from err
    found = sorted(
        (addon.state != AddonState.STARTED, addon.slug)
        for addon in addons
        if addon.slug == ADDON_SLUG or addon.slug.endswith(f"_{ADDON_SLUG}")
    )
    return f"/{found[0][1]}" if found else None


class AppBuilderConfigFlow(ConfigFlow, domain=DOMAIN):
    """Add, discover and reconfigure the single App Builder entry."""

    VERSION = 1

    def __init__(self) -> None:
        """Start with no discovered link."""
        self._builder_url: str | None = None

    @override
    async def async_step_hassio(
        self, discovery_info: HassioServiceInfo
    ) -> ConfigFlowResult:
        """Offer the builder add-on that Supervisor announced."""
        # A fixed id, not the discovery uuid: HA removes an entry whose id equals
        # a withdrawn discovery's uuid, and published apps must outlive the add-on.
        await self.async_set_unique_id(DOMAIN)
        try:
            self._builder_url = normalize_builder_url(
                discovery_info.config.get(CONF_BUILDER_URL)
            )
        except ValueError:
            return self.async_abort(reason="invalid_discovery")
        self._abort_if_unique_id_configured(
            updates={CONF_BUILDER_URL: self._builder_url}
        )
        return await self.async_step_hassio_confirm()

    async def async_step_hassio_confirm(
        self, user_input: dict[str, Any] | None = None
    ) -> ConfigFlowResult:
        """Ask before adding a discovered builder."""
        if user_input is not None:
            return self.async_create_entry(
                title=TITLE, data={CONF_BUILDER_URL: self._builder_url}
            )
        return self.async_show_form(step_id="hassio_confirm")

    @override
    async def async_step_user(
        self, user_input: dict[str, Any] | None = None
    ) -> ConfigFlowResult:
        """Add the integration by hand; the builder link is found, or typed under Advanced."""
        await self.async_set_unique_id(DOMAIN)
        self._abort_if_unique_id_configured()
        if user_input is None:
            return self._show_link_form("user", None, {})
        return await self._create_from(user_input, "user")

    async def async_step_install_addon(
        self, user_input: dict[str, Any] | None = None
    ) -> ConfigFlowResult:
        """The add-on is not installed; say how to install it and check again on Submit."""
        return await self._create_from(user_input or {}, "install_addon")

    async def _create_from(
        self, user_input: dict[str, Any], step_id: str
    ) -> ConfigFlowResult:
        advanced = dict(user_input.get(CONF_ADVANCED) or {})
        try:
            url = normalize_builder_url(advanced.get(CONF_BUILDER_URL))
        except ValueError:
            return self._show_link_form(
                step_id, user_input, {CONF_BUILDER_URL: "invalid_url"}
            )
        if url is None:
            try:
                found = await addon_link(self.hass)
            except SupervisorUnavailable:
                return self._show_link_form(
                    "install_addon", user_input, {"base": "supervisor_error"}
                )
            if found is None:
                errors = {"base": "addon_missing"} if step_id == "install_addon" else {}
                return self._show_link_form("install_addon", None, errors)
            if isinstance(found, str):
                url = found
        return self.async_create_entry(title=TITLE, data={CONF_BUILDER_URL: url})

    def _show_link_form(
        self, step_id: str, user_input: dict[str, Any] | None, errors: dict[str, str]
    ) -> ConfigFlowResult:
        # An error in the typed link reopens the section; others leave it closed.
        schema = _advanced_schema(collapsed=CONF_BUILDER_URL not in errors)
        if user_input is not None:
            schema = self.add_suggested_values_to_schema(schema, user_input)
        return self.async_show_form(
            step_id=step_id,
            data_schema=schema,
            errors=errors,
            description_placeholders={"add_repository_url": ADD_REPOSITORY_URL},
        )

    async def async_step_reconfigure(
        self, user_input: dict[str, Any] | None = None
    ) -> ConfigFlowResult:
        """Change where the builder is."""
        entry = self._get_reconfigure_entry()
        await self.async_set_unique_id(DOMAIN)
        self._abort_if_unique_id_mismatch()
        errors: dict[str, str] = {}
        if user_input is not None:
            try:
                url = normalize_builder_url(user_input.get(CONF_BUILDER_URL))
            except ValueError:
                errors[CONF_BUILDER_URL] = "invalid_url"
            else:
                return self.async_update_reload_and_abort(
                    entry, data_updates={CONF_BUILDER_URL: url}
                )
        return self.async_show_form(
            step_id="reconfigure",
            data_schema=self.add_suggested_values_to_schema(
                _form_schema(), user_input or entry.data
            ),
            errors=errors,
        )
