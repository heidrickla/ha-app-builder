"""Config flow: user, the add-on check, Supervisor discovery, reconfigure."""

from collections.abc import Iterator
from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock, patch
from uuid import UUID

import pytest
from aiohasupervisor import SupervisorError
from aiohasupervisor.models import AddonState, Discovery
from homeassistant.components.hassio.discovery import HassIODiscovery
from homeassistant.config_entries import (
    SOURCE_HASSIO,
    SOURCE_USER,
    ConfigEntryState,
)
from homeassistant.core import HomeAssistant
from homeassistant.data_entry_flow import FlowResultType
from homeassistant.helpers.service_info.hassio import HassioServiceInfo
from pytest_homeassistant_custom_component.common import MockConfigEntry

from custom_components.app_builder.config_flow import normalize_builder_url
from custom_components.app_builder.const import (
    ADD_REPOSITORY_URL,
    CONF_ADVANCED,
    CONF_BUILDER_URL,
    DOMAIN,
)

from .frontend_form import untouched

FLOW = "custom_components.app_builder.config_flow"


def _discovery(config: dict[str, Any]) -> HassioServiceInfo:
    return HassioServiceInfo(
        config=config, name="App Builder", slug="abc123_app_builder", uuid="d1"
    )


@pytest.mark.parametrize(
    ("value", "expected"),
    [
        (None, None),
        ("", None),
        ("   ", None),
        ("/abc123_app_builder", "/abc123_app_builder"),
        (" /abc123_app_builder ", "/abc123_app_builder"),
        ("http://builder.example:8099", "http://builder.example:8099"),
        ("https://builder.example/app", "https://builder.example/app"),
    ],
)
def test_normalize_accepts(value: Any, expected: str | None) -> None:
    assert normalize_builder_url(value) == expected


@pytest.mark.parametrize(
    "value",
    [
        "not a url",
        "//builder.example",
        "ftp://builder.example",
        "http://",
        "builder",
        7,
    ],
)
def test_normalize_rejects(value: Any) -> None:
    with pytest.raises(ValueError):
        normalize_builder_url(value)


class Supervisor:
    """The add-on list a stand-in Supervisor answers; None means it does not answer."""

    def __init__(self) -> None:
        self.addons: list[SimpleNamespace] | None = []

    def install(self, slug: str, state: AddonState = AddonState.STARTED) -> None:
        assert self.addons is not None
        self.addons.append(SimpleNamespace(slug=slug, state=state))

    async def list(self) -> list[SimpleNamespace]:
        if self.addons is None:
            raise SupervisorError("no answer")
        return self.addons


@pytest.fixture
def supervisor() -> Iterator[Supervisor]:
    """Run the flow on a Home Assistant with Supervisor."""
    stand_in = Supervisor()
    client = SimpleNamespace(addons=stand_in)
    with (
        patch(f"{FLOW}.is_hassio", return_value=True),
        patch(
            "homeassistant.components.hassio.handler.get_supervisor_client",
            return_value=client,
        ),
    ):
        yield stand_in


def _link(url: str) -> dict[str, Any]:
    return {CONF_ADVANCED: {CONF_BUILDER_URL: url}}


def _collapsed(result: Any) -> bool:
    (key,) = result["data_schema"].schema
    assert str(key) == CONF_ADVANCED
    return bool(result["data_schema"].schema[key].options["collapsed"])


async def test_user_step_asks_for_nothing_and_finds_the_add_on(
    hass: HomeAssistant, supervisor: Supervisor
) -> None:
    supervisor.install("0f1e2d3c_app_builder")
    supervisor.install("core_mosquitto")
    result = await hass.config_entries.flow.async_init(
        DOMAIN, context={"source": SOURCE_USER}
    )
    assert result["type"] is FlowResultType.FORM
    assert result["step_id"] == "user"
    assert not result["errors"]
    assert _collapsed(result)
    assert untouched(result) == {CONF_ADVANCED: {}}

    result = await hass.config_entries.flow.async_configure(
        result["flow_id"], untouched(result)
    )
    assert result["type"] is FlowResultType.CREATE_ENTRY
    assert result["title"] == "App Builder"
    assert result["data"] == {CONF_BUILDER_URL: "/0f1e2d3c_app_builder"}
    assert result["result"].unique_id == DOMAIN
    await hass.async_block_till_done()
    assert result["result"].state is ConfigEntryState.LOADED


async def test_a_started_add_on_wins_over_a_stopped_one(
    hass: HomeAssistant, supervisor: Supervisor
) -> None:
    supervisor.install("aaaaaaaa_app_builder", AddonState.STOPPED)
    supervisor.install("local_app_builder")
    result = await hass.config_entries.flow.async_init(
        DOMAIN, context={"source": SOURCE_USER}
    )
    result = await hass.config_entries.flow.async_configure(
        result["flow_id"], untouched(result)
    )
    assert result["data"] == {CONF_BUILDER_URL: "/local_app_builder"}


async def test_a_missing_add_on_is_a_step_that_checks_again(
    hass: HomeAssistant, supervisor: Supervisor
) -> None:
    result = await hass.config_entries.flow.async_init(
        DOMAIN, context={"source": SOURCE_USER}
    )
    result = await hass.config_entries.flow.async_configure(
        result["flow_id"], untouched(result)
    )
    assert result["type"] is FlowResultType.FORM
    assert result["step_id"] == "install_addon"
    assert not result["errors"]
    assert result["description_placeholders"] == {
        "add_repository_url": ADD_REPOSITORY_URL
    }
    assert ADD_REPOSITORY_URL.endswith(
        "repository_url=https%3A%2F%2Fgithub.com%2Fheidrickla%2Fha-app-builder"
    )

    result = await hass.config_entries.flow.async_configure(
        result["flow_id"], untouched(result)
    )
    assert result["type"] is FlowResultType.FORM
    assert result["step_id"] == "install_addon"
    assert result["errors"] == {"base": "addon_missing"}

    supervisor.install("f5e61df7_app_builder")
    result = await hass.config_entries.flow.async_configure(
        result["flow_id"], untouched(result)
    )
    assert result["type"] is FlowResultType.CREATE_ENTRY
    assert result["data"] == {CONF_BUILDER_URL: "/f5e61df7_app_builder"}


async def test_the_add_on_step_takes_a_typed_link(
    hass: HomeAssistant, supervisor: Supervisor
) -> None:
    result = await hass.config_entries.flow.async_init(
        DOMAIN, context={"source": SOURCE_USER}
    )
    result = await hass.config_entries.flow.async_configure(
        result["flow_id"], untouched(result)
    )
    assert result["step_id"] == "install_addon"
    result = await hass.config_entries.flow.async_configure(
        result["flow_id"], _link("http://builder.example:8099")
    )
    assert result["type"] is FlowResultType.CREATE_ENTRY
    assert result["data"] == {CONF_BUILDER_URL: "http://builder.example:8099"}


async def test_supervisor_without_an_answer_is_said_and_retried(
    hass: HomeAssistant, supervisor: Supervisor
) -> None:
    supervisor.addons = None
    result = await hass.config_entries.flow.async_init(
        DOMAIN, context={"source": SOURCE_USER}
    )
    result = await hass.config_entries.flow.async_configure(
        result["flow_id"], untouched(result)
    )
    assert result["type"] is FlowResultType.FORM
    assert result["step_id"] == "install_addon"
    assert result["errors"] == {"base": "supervisor_error"}
    assert _collapsed(result)

    supervisor.addons = []
    supervisor.install("f5e61df7_app_builder")
    result = await hass.config_entries.flow.async_configure(
        result["flow_id"], untouched(result)
    )
    assert result["data"] == {CONF_BUILDER_URL: "/f5e61df7_app_builder"}


async def test_user_step_takes_a_typed_link(hass: HomeAssistant) -> None:
    result = await hass.config_entries.flow.async_init(
        DOMAIN, context={"source": SOURCE_USER}
    )
    result = await hass.config_entries.flow.async_configure(
        result["flow_id"], _link(" http://builder.example:8099 ")
    )
    assert result["type"] is FlowResultType.CREATE_ENTRY
    assert result["data"] == {CONF_BUILDER_URL: "http://builder.example:8099"}


async def test_user_step_without_supervisor_or_a_link(hass: HomeAssistant) -> None:
    result = await hass.config_entries.flow.async_init(
        DOMAIN, context={"source": SOURCE_USER}
    )
    result = await hass.config_entries.flow.async_configure(
        result["flow_id"], untouched(result)
    )
    assert result["type"] is FlowResultType.CREATE_ENTRY
    assert result["data"] == {CONF_BUILDER_URL: None}


async def test_user_step_refuses_a_bad_link_then_recovers(hass: HomeAssistant) -> None:
    result = await hass.config_entries.flow.async_init(
        DOMAIN, context={"source": SOURCE_USER}
    )
    result = await hass.config_entries.flow.async_configure(
        result["flow_id"], _link("not a url")
    )
    assert result["type"] is FlowResultType.FORM
    assert result["step_id"] == "user"
    assert result["errors"] == {CONF_BUILDER_URL: "invalid_url"}
    # The error opens the section and keeps what was typed.
    assert not _collapsed(result)
    (key,) = result["data_schema"].schema
    (field,) = result["data_schema"].schema[key].schema.schema
    assert field.description == {"suggested_value": "not a url"}
    # The frontend puts it back in the field, so Submit untouched sends it again.
    assert untouched(result) == _link("not a url")

    result = await hass.config_entries.flow.async_configure(
        result["flow_id"], _link("/abc123_app_builder")
    )
    assert result["type"] is FlowResultType.CREATE_ENTRY
    assert result["data"] == {CONF_BUILDER_URL: "/abc123_app_builder"}


async def test_a_second_entry_is_refused(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    entry.add_to_hass(hass)
    result = await hass.config_entries.flow.async_init(
        DOMAIN, context={"source": SOURCE_USER}
    )
    assert result["type"] is FlowResultType.ABORT
    assert result["reason"] == "already_configured"


async def test_discovery_offers_then_creates_the_entry(hass: HomeAssistant) -> None:
    result = await hass.config_entries.flow.async_init(
        DOMAIN,
        context={"source": SOURCE_HASSIO},
        data=_discovery({CONF_BUILDER_URL: "/abc123_app_builder"}),
    )
    assert result["type"] is FlowResultType.FORM
    assert result["step_id"] == "hassio_confirm"

    result = await hass.config_entries.flow.async_configure(result["flow_id"], {})
    assert result["type"] is FlowResultType.CREATE_ENTRY
    assert result["data"] == {CONF_BUILDER_URL: "/abc123_app_builder"}
    # The id is fixed, never the discovery uuid, so a withdrawn discovery cannot
    # remove the entry.
    assert result["result"].unique_id == DOMAIN


async def test_supervisor_s_announcement_starts_this_flow(hass: HomeAssistant) -> None:
    # The message the add-on sends (addon/crates/ha/tests/client.rs), through core's
    # hassio discovery view as Supervisor delivers it.
    client = SimpleNamespace(
        addons=SimpleNamespace(
            addon_info=AsyncMock(return_value=SimpleNamespace(name="App Builder"))
        )
    )
    with patch(
        "homeassistant.components.hassio.discovery.get_supervisor_client",
        return_value=client,
    ):
        view = HassIODiscovery(hass)
        await view.async_process_new(
            Discovery(
                addon="0f1e2d3c_app_builder",
                service="app_builder",
                uuid=UUID(int=1),
                config={CONF_BUILDER_URL: "/0f1e2d3c_app_builder"},
            )
        )
        # Core starts a discovery flow as a background task.
        await hass.async_block_till_done(wait_background_tasks=True)
    (flow,) = hass.config_entries.flow.async_progress_by_handler(DOMAIN)
    assert flow["context"]["source"] == SOURCE_HASSIO
    assert flow["step_id"] == "hassio_confirm"

    result = await hass.config_entries.flow.async_configure(flow["flow_id"], {})
    assert result["type"] is FlowResultType.CREATE_ENTRY
    assert result["data"] == {CONF_BUILDER_URL: "/0f1e2d3c_app_builder"}


async def test_discovery_without_a_link_still_offers_the_entry(
    hass: HomeAssistant,
) -> None:
    result = await hass.config_entries.flow.async_init(
        DOMAIN, context={"source": SOURCE_HASSIO}, data=_discovery({})
    )
    result = await hass.config_entries.flow.async_configure(result["flow_id"], {})
    assert result["data"] == {CONF_BUILDER_URL: None}


@pytest.mark.parametrize("link", ["bad link", 5])
async def test_discovery_with_an_unusable_link_aborts(
    hass: HomeAssistant, link: Any
) -> None:
    result = await hass.config_entries.flow.async_init(
        DOMAIN,
        context={"source": SOURCE_HASSIO},
        data=_discovery({CONF_BUILDER_URL: link}),
    )
    assert result["type"] is FlowResultType.ABORT
    assert result["reason"] == "invalid_discovery"


async def test_discovery_updates_the_link_of_the_configured_entry(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    entry.add_to_hass(hass)
    await hass.config_entries.async_setup(entry.entry_id)
    first = entry.runtime_data

    result = await hass.config_entries.flow.async_init(
        DOMAIN,
        context={"source": SOURCE_HASSIO},
        data=_discovery({CONF_BUILDER_URL: "/new_slug"}),
    )
    assert result["type"] is FlowResultType.ABORT
    assert result["reason"] == "already_configured"
    await hass.async_block_till_done()
    assert entry.data[CONF_BUILDER_URL] == "/new_slug"
    assert entry.runtime_data is not first


async def test_reconfigure_changes_the_link_and_reloads(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    entry.add_to_hass(hass)
    await hass.config_entries.async_setup(entry.entry_id)
    first = entry.runtime_data

    result = await entry.start_reconfigure_flow(hass)
    assert result["type"] is FlowResultType.FORM
    assert result["step_id"] == "reconfigure"
    suggested = {
        str(key): key.description["suggested_value"]
        for key in result["data_schema"].schema
        if key.description
    }
    assert suggested == {CONF_BUILDER_URL: "/abc123_app_builder"}

    result = await hass.config_entries.flow.async_configure(
        result["flow_id"], {CONF_BUILDER_URL: "https://builder.example"}
    )
    assert result["type"] is FlowResultType.ABORT
    assert result["reason"] == "reconfigure_successful"
    await hass.async_block_till_done()
    assert entry.data[CONF_BUILDER_URL] == "https://builder.example"
    assert entry.state is ConfigEntryState.LOADED
    assert entry.runtime_data is not first


async def test_reconfigure_refuses_a_bad_link_then_clears_it(
    hass: HomeAssistant, entry: MockConfigEntry
) -> None:
    entry.add_to_hass(hass)
    result = await entry.start_reconfigure_flow(hass)
    result = await hass.config_entries.flow.async_configure(
        result["flow_id"], {CONF_BUILDER_URL: "//nope"}
    )
    assert result["type"] is FlowResultType.FORM
    assert result["errors"] == {CONF_BUILDER_URL: "invalid_url"}

    result = await hass.config_entries.flow.async_configure(result["flow_id"], {})
    assert result["reason"] == "reconfigure_successful"
    assert entry.data[CONF_BUILDER_URL] is None


async def test_reconfigure_refuses_an_entry_with_another_id(
    hass: HomeAssistant,
) -> None:
    other = MockConfigEntry(domain=DOMAIN, unique_id="something_else", data={})
    other.add_to_hass(hass)
    result = await other.start_reconfigure_flow(hass)
    assert result["type"] is FlowResultType.ABORT
    assert result["reason"] == "unique_id_mismatch"
