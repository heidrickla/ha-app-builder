"""Enforcement of a published app's manifest on every read and call (architecture section 5)."""

from __future__ import annotations

import re
from collections.abc import Callable, Collection, Mapping
from dataclasses import dataclass
from typing import Any, Final

import probatio as vol
from homeassistant.core import HomeAssistant, valid_entity_id
from homeassistant.helpers import config_validation as cv
from homeassistant.helpers import entity_registry as er
from homeassistant.helpers import target as target_helpers

from . import reads, rules
from .actions import Descriptions, scan_actions
from .const import DOMAIN
from .descriptions import home_descriptions
from .errors import (
    INVALID_TARGET,
    NOT_GRANTED,
    OUTSIDE_MANIFEST,
    AppError,
)
from .instances import instance_of
from .rules import (
    ALL_REFUSED,
    TARGET_KEYS,
    CallPlan,
    Needs,
    call_findings,
    call_plan,
    expand_members,
    is_template,
    service_reasons,
    target_ids,
)


def granted_items(
    record: Mapping[str, Any], users: Collection[str] | None = None
) -> set[str]:
    """The items an admin granted for these users: sensitive entries and internet hosts.

    A grant with no `users` covers everyone. One that names users covers a set of users
    only when it names each of them; with no users given (None), it covers no one.
    """
    out: set[str] = set()
    for grant in record.get("grants", []):
        named = grant.get("users")
        if named is None or (users is not None and set(users) <= set(named)):
            out.add(grant["item"])
    return out


def device_class_of(hass: HomeAssistant, entity_id: str) -> str | None:
    """The live device class: the state's attribute, else the registry's."""
    state = hass.states.get(entity_id)
    if state is not None and (cls := state.attributes.get("device_class")):
        return str(cls)
    entry = er.async_get(hass).async_get(entity_id)
    if entry is not None:
        return entry.device_class or entry.original_device_class
    return None


def owned_ids(hass: HomeAssistant, record: Mapping[str, Any]) -> set[str]:
    """The entities this app owns: its owned records, bound by registry unique_id and mark.

    A name, a prefix or an `owns` entry alone owns nothing. A record counts only when
    the entity registry holds that entity id with the record's unique_id, the entry's mark
    is the record's instance (the item the add-on's broker made, not a later one of the same
    id: `instances.py`), and the manifest lists it in `owns`.
    """
    listed = set(record["manifest"]["access"].get("owns", []))
    registry = er.async_get(hass)
    found: set[str] = set()
    for owned in record.get("owned", []):
        entity_id = owned["entity_id"]
        entry = registry.async_get(entity_id)
        if (
            entity_id in listed
            and entry is not None
            and entry.unique_id == owned["unique_id"]
            and owned.get("instance") is not None
            and instance_of(entry) == owned["instance"]
        ):
            found.add(entity_id)
    return found


def effective_access(hass: HomeAssistant, record: Mapping[str, Any]) -> dict[str, Any]:
    """The manifest's access with `owns` narrowed to what the app verifiably owns."""
    access = dict(record["manifest"]["access"])
    access["owns"] = sorted(owned_ids(hass, record))
    return access


# Entities that only report: a helper of these domains acts on nothing it names.
READ_ONLY_DOMAINS: Final = frozenset(
    {"sensor", "binary_sensor", "weather", "event", "image", "device_tracker"}
)
# Overlapping, so `states.lock.front_door.entity_id` yields `lock.front_door` too.
ENTITY_TOKEN: Final = re.compile(r"(?=([a-z0-9_]+\.[a-z0-9_]+))")
# A stand-in lock that a helper with an unreadable action is linked to, so it counts as sensitive.
OPAQUE_TARGET: Final = "lock.opaque_template_target"
UUID_TOKEN: Final = re.compile(r"[0-9a-f]{32}")


def _named_by(hass: HomeAssistant, value: Any, found: set[str]) -> None:
    """The entities (and the devices' entities) a config entry's options name, any depth."""
    registry = er.async_get(hass)
    if isinstance(value, str):
        if UUID_TOKEN.fullmatch(value):
            resolved = er.async_resolve_entity_id(registry, value)
            if resolved is not None:
                found.add(resolved)
            for entry in er.async_entries_for_device(registry, value):
                found.add(entry.entity_id)
            return
        for token in set(ENTITY_TOKEN.findall(value.lower())):
            if hass.states.get(token) is not None or registry.async_get(token):
                found.add(token)
    elif isinstance(value, Mapping):
        for key, inner in value.items():
            _named_by(hass, str(key), found)
            _named_by(hass, inner, found)
    elif isinstance(value, list | tuple):
        for inner in value:
            _named_by(hass, inner, found)


def _same_reads(found: set[str] | None) -> Callable[[str], set[str] | None]:
    """A reader that gives every template of an entry what the whole entry reads."""
    return lambda _text: found


def device_graph(
    hass: HomeAssistant, descriptions: Descriptions
) -> dict[str, set[str]]:
    """What acting on an entity can act on, as links between entity ids.

    Entities on one device are linked both ways. A config entry whose options name
    entities (a template helper's actions and templates, a switch_as_x source, a
    thermostat's heater, any helper's source) links its own entities and the ones it
    names both ways, unless it only reports. The action steps of such an entry are
    followed only in the shapes `actions.step_ids` allows, a template in their data to
    what the entry's templates read; a step off the list links the entry's entities to a
    stand-in lock, so they count as sensitive. A group, a
    scene or any entity that lists members in its state links to them one way, the
    way a call reaches them.
    """
    registry = er.async_get(hass)
    graph: dict[str, set[str]] = {}

    def link(a: str, b: str, *, both: bool = True) -> None:
        if a != b:
            graph.setdefault(a, set()).add(b)
            if both:
                graph.setdefault(b, set()).add(a)

    by_device: dict[str, list[str]] = {}
    for entry in registry.entities.values():
        if entry.device_id:
            by_device.setdefault(entry.device_id, []).append(entry.entity_id)
    for members in by_device.values():
        for a in members:
            for b in members:
                link(a, b, both=False)
    for config in hass.config_entries.async_entries():
        named: set[str] = set()
        _named_by(hass, dict(config.options), named)
        # A template in a step's data is followed to what any template of the entry reads.
        whole = reads.entry_template_reads(hass, config)
        scan = scan_actions(descriptions, config.options, _same_reads(whole))
        named |= scan.entity_ids
        own = {
            e.entity_id
            for e in er.async_entries_for_config_entry(registry, config.entry_id)
        }
        if not own:
            continue
        acts = any(e.split(".", 1)[0] not in READ_ONLY_DOMAINS for e in own)
        if acts and scan.closed:
            for a in own:
                link(a, OPAQUE_TARGET, both=False)
        if not named:
            continue
        if config.domain == "group":
            for a in own:
                for b in named:
                    link(a, b, both=False)
        elif any(e.split(".", 1)[0] not in READ_ONLY_DOMAINS for e in own):
            for a in own | named:
                for b in own | named:
                    link(a, b, both=False)
    for state in hass.states.async_all():
        for member in direct_members(hass, state.entity_id):
            link(state.entity_id, member, both=False)
    return graph


def target_keys(targets: list[dict[str, list[str]]]) -> set[str]:
    """The gate's keys of what resolving these targets rests on."""
    keys: set[str] = set()
    for target in targets:
        keys |= {f"entity:{e}" for e in target.get("entity_id", [])}
        keys |= {f"device:{d}" for d in target.get("device_id", [])}
        if target.get("area_id"):
            keys.add("area")
        if target.get("floor_id"):
            keys |= {"floor", "area"}
        if target.get("label_id"):
            keys.add("label")
    return keys


def touched_keys(
    hass: HomeAssistant, graph: Mapping[str, set[str]], reached: set[str]
) -> set[str]:
    """Every entity a call reaches or is linked to, and their devices: what its verdict reads."""
    registry = er.async_get(hass)
    touched = set(reached)
    for entity_id in reached:
        touched.update(reachable(graph, entity_id))
    keys = {f"entity:{e}" for e in touched}
    for entity_id in touched:
        entry = registry.async_get(entity_id)
        if entry is not None and entry.device_id:
            keys.add(f"device:{entry.device_id}")
    return keys


def reachable(graph: Mapping[str, set[str]], entity_id: str) -> list[str]:
    """Every entity linked to this one, directly or through others, without itself."""
    seen = {entity_id}
    queue = [entity_id]
    while queue:
        for nxt in graph.get(queue.pop(), ()):
            if nxt not in seen:
                seen.add(nxt)
                queue.append(nxt)
    seen.discard(entity_id)
    return sorted(seen)


def read_matches(hass: HomeAssistant, read: str, entity_id: str) -> bool:
    """Whether one read entry matches an entity (the table of section 5)."""
    return rules.read_matches(read, entity_id, _classes(hass))


def _classes(hass: HomeAssistant) -> rules.ClassOf:
    return lambda entity_id: device_class_of(hass, entity_id)


def _granted(
    record: Mapping[str, Any], users: Collection[str] | None = None
) -> rules.Granted:
    items = granted_items(record, users)
    return lambda item: item in items


def read_refusal(
    hass: HomeAssistant,
    record: Mapping[str, Any],
    entity_id: str,
    users: Collection[str] | None,
    access: Mapping[str, Any] | None = None,
) -> tuple[str, str] | None:
    """The one read rule (`rules.read_refusal`) for this app and these users.

    Every read path asks it: the app's states, its subscription, its history, and what
    an owned automation or script reads.
    """
    return rules.read_refusal(
        access if access is not None else effective_access(hass, record),
        entity_id,
        _classes(hass),
        _granted(record, users),
        lambda e: sorted(reads.entity_sources(hass, e)),
    )


def read_needs(
    hass: HomeAssistant,
    record: Mapping[str, Any],
    entity_id: str,
    users: Collection[str] | None,
    access: Mapping[str, Any] | None = None,
) -> Needs:
    """What a grant would cover for the app to read the entity (`rules.read_findings`): empty
    when it may read it already."""
    return rules.read_findings(
        access if access is not None else effective_access(hass, record),
        entity_id,
        _classes(hass),
        _granted(record, users),
        lambda e: sorted(reads.entity_sources(hass, e)),
    )[1]


def may_read(
    hass: HomeAssistant,
    record: Mapping[str, Any],
    entity_id: str,
    users: Collection[str] | None,
) -> bool:
    return read_refusal(hass, record, entity_id, users) is None


def canonical_ids(hass: HomeAssistant, key: str, value: Any) -> list[str]:
    """The ids a target value names, read by Home Assistant's own validators.

    An `entity_id` is read as `cv.TARGET_SERVICE_FIELDS` reads it (a comma list split, case
    lowered) and registry ids resolve to entity ids; `none` names nothing and `all` is
    refused, since it names no entity a check can see. The other keys are read as
    `rules.target_ids` reads them. Raises AppError(invalid_target).
    """
    try:
        if key != "entity_id":
            return target_ids(key, value)
        if value is None:
            return []
        if isinstance(value, str) and is_template(value):
            raise ValueError(
                "`entity_id` holds a template, which a call does not render"
            )
        validated = cv.comp_entity_ids_or_uuids(value)
        if validated == "none":
            return []
        if validated == "all":
            raise ValueError(ALL_REFUSED)
        return er.async_validate_entity_ids(er.async_get(hass), validated)
    # Home Assistant's validator raises TypeError on a value that is neither text nor a list.
    except (ValueError, TypeError, vol.Invalid) as err:
        raise AppError(INVALID_TARGET, str(err)) from err


def canonical_entity_id(hass: HomeAssistant, value: Any) -> str:
    """One entity id (a history request names exactly one)."""
    if not isinstance(value, str):
        raise AppError(INVALID_TARGET, "`entity_id` is not a text")
    ids = canonical_ids(hass, "entity_id", value)
    if len(ids) != 1:
        raise AppError(INVALID_TARGET, "`entity_id` names one entity")
    return ids[0]


def direct_members(hass: HomeAssistant, entity_id: str) -> list[str]:
    """The entities a group, light group, scene or cover group lists in its state."""
    state = hass.states.get(entity_id)
    found = state.attributes.get("entity_id") if state else None
    if isinstance(found, str):
        found = [found]
    if not isinstance(found, (list, tuple)):
        return []
    return [m for m in found if isinstance(m, str) and valid_entity_id(m)]


@dataclass(frozen=True)
class Checked:
    """What a call runs: the data as sent with its target keys as checked, and every entity
    it acts on."""

    data: dict[str, Any]
    entity_ids: list[str]


def _resolve(
    hass: HomeAssistant,
    targets: list[dict[str, list[str]]],
    own: bool,
    acts: Callable[[str], bool],
) -> set[str]:
    """The entities the planned targets name, resolved and groups expanded, as one set.

    The call's own target (the first map, when `own`) keeps of what it reaches through a
    device, an area, a floor or a label what Home Assistant's handler acts on (`acts`); the
    ids it names stay as named. A field's target is the service's own to use, so it keeps
    everything it reaches.
    """
    found: set[str] = set()
    for index, target in enumerate(targets):
        selection = target_helpers.TargetSelection(
            {key: list(dict.fromkeys(ids)) for key, ids in target.items()}
        )
        referenced = target_helpers.async_extract_referenced_entity_ids(
            hass, selection, True
        )
        indirect = referenced.indirectly_referenced
        if own and index == 0:
            indirect = {e for e in indirect if acts(e)}
        found |= set(target.get("entity_id", []))
        found |= referenced.referenced | indirect
    try:
        return expand_members(found, lambda e: direct_members(hass, e))
    except ValueError as err:
        raise AppError(INVALID_TARGET, str(err)) from err


def _listing(record: Mapping[str, Any], svc: str) -> dict[str, Any]:
    """`record` with `svc` listed in its calls."""
    out = dict(record)
    access = dict(record["manifest"]["access"])
    access["calls"] = [*access.get("calls", []), svc]
    out["manifest"] = {**record["manifest"], "access": access}
    return out


def _plus_call(needs: Needs, svc: str) -> Needs:
    out = Needs(set(needs.reads), set(needs.calls), set(needs.sensitive))
    out.calls.add(svc)
    return out


async def check_service(
    hass: HomeAssistant,
    record: Mapping[str, Any],
    svc: str,
    *,
    users: Collection[str] | None = None,
) -> None:
    """Check the service of a call whose target is known only when it runs: it is in the
    app's calls, and granted when it needs a grant of its own. Raises AppError."""
    domain, _, name = svc.partition(".")
    description = (await home_descriptions(hass)).get(domain, {}).get(name)
    plan = CallPlan(sensitive=service_reasons(svc, description))
    refusal, needs = call_findings(
        effective_access(hass, record),
        svc,
        plan,
        set(),
        _classes(hass),
        _granted(record, users),
    )
    if refusal is not None:
        raise AppError(*refusal, needs if needs else None)


async def check_call(
    hass: HomeAssistant,
    record: Mapping[str, Any],
    domain: str,
    service: str,
    service_data: Mapping[str, Any],
    target: Mapping[str, Any],
    log: list[str],
    *,
    users: Collection[str] | None = None,
    deps: set[str] | None = None,
) -> Checked:
    """Check a call against the manifest; return what to run and the entities it acts on.

    The call runs when its service is in the app's calls, every entity it reaches is read or
    owned, and the service and every reached entity that needs a grant are granted
    (`rules.call_findings`). Its data goes to Home Assistant as sent, with each target key
    replaced by the ids it was checked as, so what is checked is what runs. `log` receives
    the entity ids for the activity log. `users` are whom the call acts for: the caller, or
    an owned run's whole audience; a grant counts only when it covers them
    (`granted_items`). `deps` receives, before any refusal, the gate's keys of what the
    answer rests on (`gate.py`).
    """
    svc = f"{domain}.{service}"
    access = effective_access(hass, record)
    if domain == DOMAIN:
        raise AppError(
            NOT_GRANTED,
            f"`{svc}` is a step of an owned automation or script, not an app's call",
        )
    if svc not in access.get("calls", []):
        # What a grant would cover: the call, and whatever else the call is refused for with
        # it listed.
        needs: Needs | None = Needs(calls={svc})
        try:
            await check_call(
                hass,
                _listing(record, svc),
                domain,
                service,
                service_data,
                target,
                [],
                users=users,
            )
        except AppError as err:
            needs = None if err.needs is None else _plus_call(err.needs, svc)
        raise AppError(OUTSIDE_MANIFEST, f"`{svc}` is not in the app's calls", needs)
    if "exclude" in service_data or "exclude" in target:
        raise AppError(
            INVALID_TARGET, "target exclusions are not yet checked by App Builder"
        )
    descriptions = await home_descriptions(hass)
    description = descriptions.get(domain, {}).get(service)
    data = {**service_data, **target}
    try:
        plan = call_plan(
            svc,
            description,
            data,
            lambda key, value: canonical_ids(hass, key, value),
        )
    except ValueError as err:
        raise AppError(INVALID_TARGET, str(err)) from err
    has_own = any(k in data for k in TARGET_KEYS)
    own = plan.targets[0] if has_own else {}
    sent = {**data, **own}
    log[:] = sorted({i for t in plan.targets for i in t.get("entity_id", [])})
    if deps is not None:
        deps |= target_keys(plan.targets)
    reached = _resolve(
        hass,
        plan.targets,
        has_own,
        lambda e: rules.acts_indirectly(
            svc,
            description,
            e,
            lambda s: hass.services.has_service(*s.split(".", 1)),
        ),
    )
    log[:] = sorted(reached)
    graph = device_graph(hass, descriptions)
    if deps is not None:
        deps |= touched_keys(hass, graph, reached)
    refusal, needs = call_findings(
        access,
        svc,
        plan,
        reached,
        _classes(hass),
        _granted(record, users),
        lambda e: reachable(graph, e),
    )
    if refusal is not None:
        raise AppError(*refusal, needs if needs else None)
    return Checked(sent, sorted(reached))
