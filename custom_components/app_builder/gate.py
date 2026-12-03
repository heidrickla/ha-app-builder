"""Run-entry authorization for owned automations and scripts, and keeping it fresh (section 5).

Home Assistant loads an owned configuration whoever wrote it: the builder, the agent
through the builder, or a person in Home Assistant's editor. Only a check inside Home
Assistant's own run path holds for every writer, so the gate wraps the places a run
starts, `AutomationEntity.async_trigger` (before its variables and conditions) and
`ScriptEntity._async_start_run`, and the place each step of a run starts,
`_ScriptRun._async_step`. A configuration an app governs (a record lists its entity id or
unique id, or either starts with a published app's owned prefix) runs only with a current
decision: one judged for exactly the
configuration loaded (its fingerprint), not made stale since, allowed, and for an app
whose record still binds that entity id to that unique id in the entity registry.
Anything else is held: an automation's run is skipped, a script's start raises, and a
step of a run in progress ends the run. Until an entry has loaded the records, a unique id
with the builder's prefix is presumed owned.

Each decision names what it rests on as keys (`entity:<id>`, `device:<id>`,
`domain:<domain>`, `all`, `area`, `floor`, `label`, `integration`, `registry`,
`loader`, or `*` for everything). Each change Home Assistant reports is turned into keys
synchronously, before any run can start: the registries, group and zone membership, a
device class, an entity appearing or going. Every decision whose keys meet a change's is
stale at once. A change of what every decision rests on (config entries, the custom
templates, services, components, users, an app's manifest, grants, audience or
ownership) makes them all stale. Stale decisions are judged again one second after the
last change (at most five seconds after the first); one that fails raises the
`owned_held` repair. A judgement records the change count it began at, so a change during
its awaits leaves it stale. The gate never turns an automation on or off, so a manual off
stays.

A run that passes carries its app and configuration in a context variable, which the
`app_builder.call` service reads as the step's provenance.
"""

from __future__ import annotations

import asyncio
import contextvars
import logging
from collections import deque
from collections.abc import Callable, Collection, Iterable, Mapping
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Any, Final, cast

import probatio as vol
from homeassistant.auth import EVENT_USER_ADDED, EVENT_USER_REMOVED, EVENT_USER_UPDATED
from homeassistant.components.automation import (
    EVENT_AUTOMATION_RELOADED,
    AutomationEntity,
)
from homeassistant.config_entries import SIGNAL_CONFIG_ENTRY_CHANGED
from homeassistant.const import (
    EVENT_CALL_SERVICE,
    EVENT_COMPONENT_LOADED,
    EVENT_SERVICE_REGISTERED,
    EVENT_SERVICE_REMOVED,
    EVENT_STATE_CHANGED,
)
from homeassistant.core import (
    Event,
    HassJob,
    HomeAssistant,
    ServiceCall,
    ServiceResponse,
    SupportsResponse,
    callback,
)
from homeassistant.exceptions import HomeAssistantError, ServiceValidationError
from homeassistant.helpers import area_registry as ar
from homeassistant.helpers import device_registry as dr
from homeassistant.helpers import entity_registry as er
from homeassistant.helpers import floor_registry as fr
from homeassistant.helpers import issue_registry as ir
from homeassistant.helpers import label_registry as lr
from homeassistant.helpers.dispatcher import async_dispatcher_connect
from homeassistant.helpers.event import async_call_later
from homeassistant.helpers.script import _AbortScript, _ScriptRun
from homeassistant.helpers.service import async_register_admin_service
from homeassistant.util.hass_dict import HassKey

from . import owned, reads, templates
from .const import DOMAIN
from .enforce import check_call
from .errors import AppError
from .rules import OWNABLE, parse_entity

try:
    from homeassistant.components.script.entity import ScriptEntity
except ImportError:  # Home Assistant 2026.10 exports ScriptEntity from the package.
    from homeassistant.components.script import ScriptEntity

if TYPE_CHECKING:
    from .manager import AppManager

_LOGGER = logging.getLogger(__name__)

GATE_KEY: HassKey[Gate] = HassKey(f"{DOMAIN}_gate")
OWNED_PREFIX: Final = "ab_"
RECOMPUTE_DELAY: Final = 1.0
MAX_DELAY: Final = 5.0
HELD_ISSUE: Final = "owned_held"
# A change every decision rests on.
EVERYTHING: Final = "*"
# How many changes are kept to judge a decision made while they happened.
LOG_SIZE: Final = 4096
# State attributes a decision rests on: group and zone membership, and the device class.
WATCHED_ATTRIBUTES: Final = ("entity_id", "persons", "device_class")
# Entity registry fields that move an entity in or out of an area, label or target.
PLACEMENT_FIELDS: Final = frozenset(
    {"area_id", "device_id", "labels", "hidden_by", "disabled_by", "entity_category"}
)
# Services whose run changes what a template or a helper reads.
RELOADS: Final = frozenset(
    {
        ("homeassistant", "reload_custom_templates"),
        ("homeassistant", "reload_all"),
        ("homeassistant", "reload_config_entry"),
        ("template", "reload"),
        ("group", "reload"),
        ("zone", "reload"),
    }
)

# What the records own: (domain, unique id) pairs and entity ids.
type Owners = tuple[frozenset[tuple[str, str]], frozenset[str]]

# The owned run in progress, as (app id, domain, unique id).
RUN: contextvars.ContextVar[tuple[str, str, str] | None] = contextvars.ContextVar(
    "app_builder_owned_run", default=None
)

PROXY_SCHEMA: Final = vol.Schema(
    {
        vol.Required("app_id"): str,
        vol.Required("step_id"): str,
        vol.Required("service"): str,
        vol.Optional("target", default=dict): dict,
        vol.Optional("data", default=dict): dict,
    }
)


@dataclass
class Decision:
    """Whether one owned configuration may run, what it was judged as, and on what."""

    app_id: str
    domain: str
    unique_id: str
    fingerprint: str
    since: int
    loader: Any
    problems: list[str] = field(default_factory=list)
    steps: dict[str, str] = field(default_factory=dict)
    deps: frozenset[str] = frozenset({EVERYTHING})
    stale: bool = False

    @property
    def allowed(self) -> bool:
        return not self.problems


def affects(keys: Collection[str], deps: Collection[str]) -> bool:
    """Whether a change with these keys touches a decision resting on these."""
    return EVERYTHING in keys or EVERYTHING in deps or not set(keys).isdisjoint(deps)


def _error(*, translation_key: str, **placeholders: str) -> ServiceValidationError:
    return ServiceValidationError(
        translation_domain=DOMAIN,
        translation_key=translation_key,
        translation_placeholders=placeholders,
    )


class Gate:
    """The decisions of one Home Assistant instance, and the changes they must survive."""

    def __init__(self, hass: HomeAssistant) -> None:
        self.hass = hass
        self.manager: AppManager | None = None
        self.decisions: dict[tuple[str, str], Decision] = {}
        self.seq = 0
        self.log: deque[tuple[int, frozenset[str]]] = deque(maxlen=LOG_SIZE)
        self._owners: Owners = (frozenset(), frozenset())
        self._timer: Callable[[], None] | None = None
        self._first: float | None = None
        # A recompute after Home Assistant stops has nothing to judge, so the timer ends with it.
        self._fire_job = HassJob(self._fire, cancel_on_shutdown=True)
        self._unsubs: list[Callable[[], None]] = []
        self._held_issues: set[str] = set()
        # The change count the repairs were last raised for; an older recompute keeps off.
        self._issues_since = -1

    # ---- the check at run entry

    def owners(self) -> Owners:
        """The (domain, unique id) pairs and the entity ids the app records own; the last
        ones known while no entry is loaded."""
        manager = self.manager
        if manager is not None:
            pairs: set[tuple[str, str]] = set()
            ids: set[str] = set()
            for record in manager.apps.values():
                for item in record["owned"]:
                    parsed = parse_entity(item["entity_id"])
                    if parsed is not None and parsed[0] in OWNABLE:
                        pairs.add((parsed[0], item["unique_id"]))
                        ids.add(item["entity_id"])
            self._owners = (frozenset(pairs), frozenset(ids))
        return self._owners

    def governs(self, domain: str, entity: Any) -> bool:
        """Whether the configuration runs only with a decision: a record owns it, or it is
        in the builder's namespace, where an app wrote it whether or not one owns it now."""
        unique_id = str(getattr(entity, "unique_id", "") or "")
        entity_id = str(getattr(entity, "entity_id", "") or "")
        pairs, ids = self.owners()
        if (domain, unique_id) in pairs or entity_id in ids:
            return True
        object_id = entity_id.split(".", 1)[-1]
        return unique_id.startswith(OWNED_PREFIX) or object_id.startswith(OWNED_PREFIX)

    def admit(self, domain: str, entity: Any) -> tuple[str, str, str] | None | bool:
        """True for a configuration no app owns, the run's provenance when it may run,
        None when it is held."""
        if not self.governs(domain, entity):
            return True
        unique_id = str(getattr(entity, "unique_id", "") or "")
        decision = self.current(domain, unique_id, entity)
        if decision is None:
            self.schedule(extend=False)
            return None
        return (decision.app_id, domain, unique_id)

    def current(
        self, domain: str, unique_id: str, entity: Any | None = None
    ) -> Decision | None:
        """The decision for a configuration when it is current and allows the run."""
        manager = self.manager
        decision = self.decisions.get((domain, unique_id))
        if manager is None or decision is None or decision.stale:
            return None
        if not decision.allowed or decision.loader != loader_state(self.hass):
            return None
        if entity is None:
            entity = owned.loaded_entity(self.hass, domain, unique_id)
        if entity is None or owned.fingerprint(entity) != decision.fingerprint:
            return None
        record = manager.apps.get(decision.app_id)
        if record is None or not bound(self.hass, record, domain, unique_id, entity):
            return None
        return decision

    def reason(self, domain: str, unique_id: str) -> str:
        """Why a configuration is held, for the log and the caller."""
        decision = self.decisions.get((domain, unique_id))
        if decision is not None and not decision.stale and decision.problems:
            return "; ".join(decision.problems)
        if decision is None and (domain, unique_id) not in self.owners()[0]:
            return (
                f"no app owns it, and its id is in the builder's `{OWNED_PREFIX}` "
                "namespace, where only an app's own configurations run"
            )
        return "it has no current decision"

    # ---- freshness

    @callback
    def changed(self, keys: Iterable[str] = (EVERYTHING,)) -> None:
        """Something decisions may rest on changed: the ones resting on it are stale now."""
        change = frozenset(keys)
        self.seq += 1
        self.log.append((self.seq, change))
        reads.invalidate(self.hass)
        dirty = EVERYTHING in change
        for decision in self.decisions.values():
            if not decision.stale and affects(change, decision.deps):
                decision.stale = True
                dirty = True
        if dirty:
            self.schedule()

    def changed_since(self, since: int, deps: Collection[str]) -> bool:
        """Whether a change after `since` touches these; true when the log is too short."""
        if since >= self.seq:
            return False
        if not self.log or self.log[0][0] > since + 1:
            return True
        return any(seq > since and affects(keys, deps) for seq, keys in self.log)

    @callback
    def schedule(self, *, extend: bool = True) -> None:
        """Judge again one second after the last change, at most MAX_DELAY after the first."""
        if self.manager is None:
            return
        if self._timer is not None:
            if not extend:
                return
            self._timer()
        now = self.hass.loop.time()
        if self._first is None:
            self._first = now
        delay = max(0.0, min(RECOMPUTE_DELAY, self._first + MAX_DELAY - now))
        self._timer = async_call_later(self.hass, delay, self._fire_job)

    @callback
    def _fire(self, _now: Any) -> None:
        self._timer = None
        self._first = None
        self.hass.async_create_background_task(
            self.async_recompute(), "app_builder owned recompute"
        )

    async def async_recompute(self) -> None:
        """Judge every owned configuration of every app again."""
        manager = self.manager
        if manager is None:
            return
        since = self.seq
        judged: set[tuple[str, str]] = set()
        held: dict[str, list[str]] = {}
        for app_id, record in list(manager.apps.items()):
            try:
                found, _ = await decide(self.hass, manager, record, since=since)
            except Exception as err:  # one app's failure holds only its own runs
                _LOGGER.exception(
                    "The owned configurations of %s were not judged", app_id
                )
                found = unjudged(record, since, f"they could not be judged ({err})")
            if self.manager is not manager:
                return
            self.install(found)
            judged |= {(d.domain, d.unique_id) for d in found}
            # One not loaded yet is held without a repair; it is judged once it loads.
            if refused := [p for d in found for p in d.problems]:
                held[app_id] = refused
        pairs = self.owners()[0]
        for key, decision in list(self.decisions.items()):
            if key not in judged and key not in pairs and decision.since <= since:
                del self.decisions[key]
        if since >= self._issues_since:
            self._issues_since = since
            self._sync_issues(manager, held)

    def install(self, found: Iterable[Decision]) -> None:
        """Keep decisions, newest judgement first; one a change has overtaken is stale."""
        for decision in found:
            key = (decision.domain, decision.unique_id)
            existing = self.decisions.get(key)
            if existing is not None and existing.since > decision.since:
                continue
            if self.changed_since(decision.since, decision.deps):
                decision.stale = True
                self.schedule()
            self.decisions[key] = decision

    def _sync_issues(self, manager: AppManager, held: Mapping[str, list[str]]) -> None:
        for app_id in self._held_issues - set(held):
            ir.async_delete_issue(self.hass, DOMAIN, f"{HELD_ISSUE}_{app_id}")
        for app_id, problems in held.items():
            record = manager.apps.get(app_id)
            ir.async_create_issue(
                self.hass,
                DOMAIN,
                f"{HELD_ISSUE}_{app_id}",
                is_fixable=True,
                is_persistent=False,
                severity=ir.IssueSeverity.ERROR,
                translation_key=HELD_ISSUE,
                translation_placeholders={
                    "app": record["name"] if record else app_id,
                    "reason": "; ".join(problems),
                },
            )
        self._held_issues = set(held)

    # ---- lifecycle

    def attach(self, manager: AppManager) -> None:
        self.manager = manager
        self.owners()
        self.changed()

    def detach(self) -> None:
        """Hold every owned configuration until an entry loads again."""
        self.manager = None
        self.decisions.clear()
        self.changed()
        if self._timer is not None:
            self._timer()
            self._timer = None
            self._first = None

    def listen(self) -> None:
        hass = self.hass
        bus = hass.bus
        for name in (
            er.EVENT_ENTITY_REGISTRY_UPDATED,
            dr.EVENT_DEVICE_REGISTRY_UPDATED,
            ar.EVENT_AREA_REGISTRY_UPDATED,
            fr.EVENT_FLOOR_REGISTRY_UPDATED,
            lr.EVENT_LABEL_REGISTRY_UPDATED,
        ):
            self._unsubs.append(bus.async_listen(name, self._on_registry))
        for other in (
            EVENT_USER_ADDED,
            EVENT_USER_UPDATED,
            EVENT_USER_REMOVED,
            EVENT_SERVICE_REGISTERED,
            EVENT_SERVICE_REMOVED,
            EVENT_COMPONENT_LOADED,
        ):
            self._unsubs.append(bus.async_listen(other, self._on_everything))
        self._unsubs.append(
            bus.async_listen(EVENT_AUTOMATION_RELOADED, self._on_reloaded)
        )
        self._unsubs.append(
            bus.async_listen(
                EVENT_STATE_CHANGED, self._on_state, event_filter=_membership_changed
            )
        )
        self._unsubs.append(
            bus.async_listen(
                EVENT_CALL_SERVICE, self._on_everything, event_filter=_reload_called
            )
        )
        self._unsubs.append(
            bus.async_listen(
                EVENT_CALL_SERVICE, self._on_reloaded, event_filter=_owned_reload
            )
        )
        self._unsubs.append(
            async_dispatcher_connect(
                hass, SIGNAL_CONFIG_ENTRY_CHANGED, self._on_config_entry
            )
        )

    @callback
    def _on_config_entry(self, *_: Any) -> None:
        self.changed()

    @callback
    def _on_everything(self, _event: Event[Any]) -> None:
        self.changed()

    @callback
    def _on_state(self, event: Event[Any]) -> None:
        self.changed(state_keys(event.data))

    @callback
    def _on_registry(self, event: Event[Any]) -> None:
        self.changed(registry_keys(self.hass, str(event.event_type), event.data))

    @callback
    def _on_reloaded(self, _event: Event[Any]) -> None:
        # A reload changes only the configuration, which the fingerprint already checks.
        self.schedule()


# ---- what a change touches


def state_keys(data: Mapping[str, Any]) -> frozenset[str]:
    """The keys of a state change the filter let through."""
    entity_id = str(data.get("entity_id", ""))
    keys = {f"entity:{entity_id}"}
    if data.get("old_state") is None or data.get("new_state") is None:
        keys |= {f"domain:{entity_id.split('.', 1)[0]}", "all"}
    return frozenset(keys)


def registry_keys(
    hass: HomeAssistant, event_type: str, data: Mapping[str, Any]
) -> frozenset[str]:
    """The keys of a registry change: what it names, and the kinds of lookup it moves."""
    keys = {"registry"}
    action = data.get("action")
    changes = data.get("changes") or {}
    if event_type == er.EVENT_ENTITY_REGISTRY_UPDATED:
        ids = [str(data.get("entity_id", ""))]
        if data.get("old_entity_id"):
            ids.append(str(data["old_entity_id"]))
        keys |= {f"entity:{e}" for e in ids}
        if action != "update" or len(ids) > 1:
            keys |= {f"domain:{e.split('.', 1)[0]}" for e in ids}
            keys |= {"all", "area", "floor", "label", "integration"}
        if PLACEMENT_FIELDS & set(changes):
            keys |= {"area", "floor", "label"}
        if {"platform", "config_entry_id"} & set(changes):
            keys.add("integration")
        devices = [changes.get("device_id")]
        entry = er.async_get(hass).async_get(ids[0])
        if entry is not None:
            devices.append(entry.device_id)
        keys |= {f"device:{d}" for d in devices if d}
    elif event_type == dr.EVENT_DEVICE_REGISTRY_UPDATED:
        keys.add(f"device:{data.get('device_id')}")
        if action != "update" or "area_id" in changes:
            keys |= {"area", "floor"}
        if action != "update" or "labels" in changes:
            keys.add("label")
    elif event_type == ar.EVENT_AREA_REGISTRY_UPDATED:
        keys |= {"area", "floor"}
    elif event_type == fr.EVENT_FLOOR_REGISTRY_UPDATED:
        keys.add("floor")
    elif event_type == lr.EVENT_LABEL_REGISTRY_UPDATED:
        keys.add("label")
    else:
        keys.add(EVERYTHING)
    return frozenset(keys)


@callback
def _membership_changed(data: Mapping[str, Any]) -> bool:
    old, new = data.get("old_state"), data.get("new_state")
    if old is None or new is None:
        domain = str(data.get("entity_id", "")).split(".", 1)[0]
        return domain not in OWNABLE
    return any(
        old.attributes.get(k) != new.attributes.get(k) for k in WATCHED_ATTRIBUTES
    )


@callback
def _reload_called(data: Mapping[str, Any]) -> bool:
    return (data.get("domain"), data.get("service")) in RELOADS


@callback
def _owned_reload(data: Mapping[str, Any]) -> bool:
    return data.get("domain") in OWNABLE and data.get("service") == "reload"


def loader_state(hass: HomeAssistant) -> Any:
    """What identifies the custom templates loaded now, cheaply."""
    loader = templates.environment(hass).loader
    return (id(getattr(loader, "sources", None)), getattr(loader, "_reload", None))


def gate_of(hass: HomeAssistant) -> Gate | None:
    return hass.data.get(GATE_KEY)


def bound(
    hass: HomeAssistant,
    record: Mapping[str, Any],
    domain: str,
    unique_id: str,
    entity: Any | None = None,
) -> bool:
    """Whether the record owns the configuration: it lists the pair, the entity registry
    binds that entity id to that unique id, and the loaded entity is that entity."""
    registry = er.async_get(hass)
    for item in record["owned"]:
        entity_id = item["entity_id"]
        if item["unique_id"] != unique_id or not entity_id.startswith(f"{domain}."):
            continue
        entry = registry.async_get(entity_id)
        return (
            entry is not None
            and entry.unique_id == unique_id
            and (entity is None or getattr(entity, "entity_id", None) == entity_id)
        )
    return False


def unjudged(record: Mapping[str, Any], since: int, why: str) -> list[Decision]:
    """A refused decision for every owned automation and script of a record."""
    found: list[Decision] = []
    for item in record["owned"]:
        parsed = parse_entity(item["entity_id"])
        if parsed is not None and parsed[0] in OWNABLE:
            found.append(
                Decision(
                    record["app_id"],
                    parsed[0],
                    item["unique_id"],
                    "",
                    since,
                    None,
                    [f"`{item['entity_id']}`: {why}"],
                )
            )
    return found


async def analyze_owned(
    hass: HomeAssistant, record: Mapping[str, Any]
) -> tuple[dict[tuple[str, str], owned.Analysis], list[str]]:
    """The analysis of every owned automation and script of an app as loaded now."""
    found: dict[tuple[str, str], owned.Analysis] = {}
    problems: list[str] = []
    for item in record["owned"]:
        parsed = parse_entity(item["entity_id"])
        if parsed is None or parsed[0] not in OWNABLE:
            continue
        domain = parsed[0]
        entity = owned.loaded_entity(hass, domain, item["unique_id"])
        if entity is None:
            problems.append(f"`{item['entity_id']}` is not loaded")
            continue
        try:
            analysis = await owned.analyze_entity(hass, domain, entity)
        except Exception as err:  # an analysis that fails holds the run
            _LOGGER.exception("%s was not analysed", item["entity_id"])
            analysis = owned.Analysis(domain, item["unique_id"], item["entity_id"])
            analysis.problems.append(
                f"`{item['entity_id']}` could not be analysed ({err})"
            )
        if entity.entity_id != item["entity_id"]:
            analysis.problems.append(
                f"`{item['entity_id']}` is not the entity with unique id "
                f"`{item['unique_id']}` (that is `{entity.entity_id}`)"
            )
        found[(domain, item["unique_id"])] = analysis
    return found, problems


def current_since(hass: HomeAssistant) -> int:
    """The change count now: a judgement begun here is stale after any later change."""
    gate = gate_of(hass)
    return gate.seq if gate is not None else 0


async def decide(
    hass: HomeAssistant,
    manager: AppManager,
    record: Mapping[str, Any],
    analyses: Mapping[tuple[str, str], owned.Analysis] | None = None,
    *,
    since: int | None = None,
) -> tuple[list[Decision], list[str]]:
    """The decision for every owned automation and script of an app, and the problems.

    `since` is the change count read before the analyses began; a change after it that
    touches a decision leaves that decision stale when it is installed.
    """
    if since is None:
        since = current_since(hass)
    loader = loader_state(hass)
    problems: list[str] = []
    if analyses is None:
        analyses, problems = await analyze_owned(hass, record)
    users = await owned.audience(hass, record, manager.may_open)
    found: list[Decision] = []
    for (domain, unique_id), analysis in analyses.items():
        try:
            verdict = await owned.verdict(hass, record, analysis, users)
        except Exception as err:  # a judgement that fails holds the run
            _LOGGER.exception("%s was not judged", analysis.entity_id)
            verdict = owned.Verdict(
                [f"`{analysis.entity_id}` could not be judged ({err})"]
            )
        found.append(
            Decision(
                record["app_id"],
                domain,
                unique_id,
                analysis.fingerprint,
                since,
                loader,
                verdict.problems,
                dict(analysis.steps),
                verdict.deps,
            )
        )
        problems += verdict.problems
    return found, problems


# ---- the hooks in Home Assistant's run path

_ORIGINAL: dict[str, Any] = {}


def install_hooks() -> None:
    """Wrap the places an automation or script run, and each step of it, starts; once."""
    if _ORIGINAL:
        return
    trigger = AutomationEntity.async_trigger
    start = ScriptEntity._async_start_run
    step = _ScriptRun._async_step
    _ORIGINAL.update(trigger=trigger, start=start, step=step)

    async def gated_trigger(
        self: AutomationEntity,
        run_variables: dict[str, Any],
        context: Any = None,
        skip_condition: bool = False,
    ) -> Any:
        # A run can start inside the listener of the very change that makes its decision
        # stale; yielding once lets every listener of that change run first.
        await asyncio.sleep(0)
        verdict = _verdict(self.hass, "automation", self)
        if verdict is None:
            _LOGGER.warning("%s is held: %s", self.entity_id, _held(self.hass, self))
            return None
        token = RUN.set(None if verdict is True else verdict)
        try:
            return await trigger(self, run_variables, context, skip_condition)
        finally:
            RUN.reset(token)

    async def gated_start(
        self: ScriptEntity, variables: dict[str, Any] | None, context: Any, wait: bool
    ) -> ServiceResponse:
        await asyncio.sleep(0)
        verdict = _verdict(self.hass, "script", self)
        if verdict is None:
            # The reason names entities the caller may not read; it goes to the log only.
            _LOGGER.warning("%s is held: %s", self.entity_id, _held(self.hass, self))
            raise HomeAssistantError(
                translation_domain=DOMAIN,
                translation_key="owned_held",
                translation_placeholders={"entity": str(self.entity_id)},
            )
        token = RUN.set(None if verdict is True else verdict)
        try:
            return cast(ServiceResponse, await start(self, variables, context, wait))
        finally:
            RUN.reset(token)

    async def gated_step(self: _ScriptRun, log_exceptions: bool) -> None:
        # Each step of an owned run starts only while its decision is still current.
        run = RUN.get()
        if run is not None:
            gate = gate_of(self._hass)
            if gate is None or gate.current(run[1], run[2]) is None:
                _LOGGER.warning(
                    "%s.%s is held before its next step: %s",
                    run[1],
                    run[2],
                    "no gate" if gate is None else gate.reason(run[1], run[2]),
                )
                raise _AbortScript(f"{run[1]}.{run[2]} is held")
        await step(self, log_exceptions)

    AutomationEntity.async_trigger = gated_trigger  # type: ignore[method-assign]
    ScriptEntity._async_start_run = gated_start
    _ScriptRun._async_step = gated_step  # type: ignore[method-assign]


def _verdict(hass: HomeAssistant, domain: str, entity: Any) -> Any:
    gate = gate_of(hass)
    # With no gate the integration was never set up in this instance; once it was, an
    # unloaded entry leaves the gate without a manager, which holds every owned run.
    return True if gate is None else gate.admit(domain, entity)


def _held(hass: HomeAssistant, entity: Any) -> str:
    gate = gate_of(hass)
    domain = str(entity.entity_id).split(".", 1)[0]
    return "no gate" if gate is None else gate.reason(domain, str(entity.unique_id))


def async_setup_gate(hass: HomeAssistant) -> Gate:
    """The instance's gate, its listeners and the `app_builder.call` service."""
    install_hooks()
    gate = gate_of(hass)
    if gate is None:
        gate = Gate(hass)
        hass.data[GATE_KEY] = gate
        gate.listen()

    async def handle_call(call: ServiceCall) -> ServiceResponse:
        return await _proxy(hass, call)

    async_register_admin_service(
        hass,
        DOMAIN,
        "call",
        handle_call,
        schema=PROXY_SCHEMA,
        supports_response=SupportsResponse.OPTIONAL,
    )
    return gate


async def _proxy(hass: HomeAssistant, call: ServiceCall) -> ServiceResponse:
    """`app_builder.call`: a rendered step of an owned run, checked as the app's own call."""
    run = RUN.get()
    gate = gate_of(hass)
    data = call.data
    if run is None or gate is None or gate.manager is None:
        raise _error(translation_key="call_outside_run")
    app_id, domain, unique_id = run
    if data["app_id"] != app_id:
        raise _error(
            translation_key="call_other_app", app=app_id, named=str(data["app_id"])
        )
    decision = gate.current(domain, unique_id)
    if decision is None or decision.steps.get(data["step_id"]) != data["service"]:
        raise _error(translation_key="call_unreviewed_step", step=str(data["step_id"]))
    manager = gate.manager
    record = manager.apps[app_id]
    parsed = parse_entity(data["service"])
    if parsed is None:
        raise _error(translation_key="call_not_a_service", service=str(data["service"]))
    users = await owned.audience(hass, record, manager.may_open)
    try:
        checked = await check_call(
            hass,
            record,
            parsed[0],
            parsed[1],
            data["data"],
            data["target"],
            [],
            users=users,
        )
    except AppError as err:
        raise _error(translation_key="call_refused", detail=err.message) from err
    # The awaits above may have let something change; the decision must still hold.
    if gate.current(domain, unique_id) is not decision or gate.manager is not manager:
        raise _error(translation_key="call_changed")
    return await hass.services.async_call(
        parsed[0],
        parsed[1],
        checked.data,
        blocking=True,
        context=call.context,
        return_response=call.return_response,
    )
