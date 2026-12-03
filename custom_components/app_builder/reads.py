"""What an entity's state is made from, for the one read rule (architecture section 5).

Reading an entity reads what its state shows. A group's or a scene's state lists members, a
zone's lists persons, a template entity's state is rendered from what its templates read
(found through `templates.analyze`), and a helper set up from a config entry is made from
the entities its options name. `rules.read_refusal` follows these sources to the end.

The answer is kept until something it rests on changes; `invalidate` is called by the
freshness listeners in `gate.py` on every registry, config entry, state membership and
template reload change. `source_keys` names, in the gate's keys, what reading an entity
rests on, so a decision is made stale only by a change that can alter it.
"""

from __future__ import annotations

from collections.abc import Iterable, Mapping
from dataclasses import dataclass, field
from typing import Any, Final

from homeassistant.core import HomeAssistant, valid_entity_id
from homeassistant.helpers import entity_platform
from homeassistant.helpers import entity_registry as er
from homeassistant.helpers.template import Template

from . import templates
from .templates import has_template

SOURCES_KEY: Final = "app_builder_read_sources"
# How deep an entity's attributes are searched for the templates it renders.
MAX_SCAN_DEPTH: Final = 4


@dataclass
class _Cache:
    sources: dict[str, frozenset[str]] = field(default_factory=dict)
    keys: dict[str, frozenset[str]] = field(default_factory=dict)
    closures: dict[str, frozenset[str]] = field(default_factory=dict)
    template_entities: dict[str, Any] | None = None
    helper_named: dict[str, frozenset[str]] | None = None
    # A config entry's template reads, with the options object they were read from.
    entries: dict[str, tuple[Any, set[str] | None]] = field(default_factory=dict)


def _cache(hass: HomeAssistant) -> _Cache:
    cache = hass.data.get(SOURCES_KEY)
    if not isinstance(cache, _Cache):
        cache = _Cache()
        hass.data[SOURCES_KEY] = cache
    return cache


def invalidate(hass: HomeAssistant) -> None:
    """Forget every answer; the next read asks again."""
    hass.data[SOURCES_KEY] = _Cache()


def entity_sources(hass: HomeAssistant, entity_id: str) -> frozenset[str]:
    """The entities this entity's state is made from, one step deep."""
    cache = _cache(hass)
    found = cache.sources.get(entity_id)
    if found is None:
        found = frozenset(_sources(hass, cache, entity_id))
        cache.sources[entity_id] = found
    return found


def _sources(hass: HomeAssistant, cache: _Cache, entity_id: str) -> set[str]:
    out = set(templates.state_members(hass)(entity_id))
    keys: set[str] = set()
    if cache.template_entities is None:
        cache.template_entities = {
            e.entity_id: e
            for platform in entity_platform.async_get_platforms(hass, "template")
            for e in platform.entities.values()
        }
    entity = cache.template_entities.get(entity_id)
    if entity is not None:
        read = template_reads(hass, entity)
        out |= expand_reads(hass, read)
        keys |= {f"domain:{d}" for d in read.domains} | dependency_keys(read.deps)
        if read.all_states:
            keys.add("all")
    if cache.helper_named is None:
        cache.helper_named = _helper_named(hass)
    if entity_id in cache.helper_named:
        # The entry's options name entities and devices through the registry.
        out |= cache.helper_named[entity_id]
        keys.add("registry")
    out.discard(entity_id)
    cache.keys[entity_id] = frozenset(keys)
    return {e for e in out if valid_entity_id(e)}


def source_keys(hass: HomeAssistant, entity_id: str) -> frozenset[str]:
    """The gate's keys of what reading an entity rests on: it, everything its state is
    made from, and the kinds of change that would alter those (`gate.py`)."""
    cache = _cache(hass)
    found = cache.closures.get(entity_id)
    if found is not None:
        return found
    keys: set[str] = set()
    seen = {entity_id}
    queue = [entity_id]
    while queue:
        current = queue.pop()
        keys.add(f"entity:{current}")
        for nxt in entity_sources(hass, current):
            if nxt not in seen:
                seen.add(nxt)
                queue.append(nxt)
        keys |= cache.keys.get(current, frozenset())
    found = frozenset(keys)
    cache.closures[entity_id] = found
    return found


def dependency_keys(deps: Iterable[str]) -> set[str]:
    """A template's dependencies (`templates.Reads.deps`) as the gate's keys."""
    keys: set[str] = set()
    for dep in deps:
        kind, _, value = dep.partition(":")
        if kind == "group":
            keys.add(f"entity:{value}")
        elif kind == "domain" or (kind == "device" and value != "*"):
            keys.add(dep)
        elif kind == "device":
            keys.add("registry")
        elif kind == "floor":
            keys |= {"floor", "area"}
        elif kind in ("area", "label", "integration", "registry", "loader"):
            keys.add(kind)
        else:
            keys.add("*")
    return keys


def template_entity_reads(hass: HomeAssistant, entity: Any) -> set[str]:
    """Every entity the templates of a template entity can read, as ids."""
    return expand_reads(hass, template_reads(hass, entity))


def template_reads(hass: HomeAssistant, entity: Any) -> templates.Reads:
    """What the templates of a template entity read.

    A trigger-based entity renders with its trigger's states, which are not bounded
    here, so it reads every state.
    """
    own = getattr(entity, "entity_id", None)
    trigger_based = hasattr(entity, "coordinator")
    inputs: dict[str, templates.InputSpec] = {}
    if isinstance(own, str):
        inputs["this"] = templates.InputSpec(
            value=frozenset({templates.StateOf(entity=own)})
        )
    if trigger_based:
        inputs["trigger"] = templates.InputSpec(reads=templates.Reads(all_states=True))
    reads = templates.Reads()
    for template in sorted(_templates_of(entity), key=lambda t: t.template):
        reads.merge(templates.analyze(hass, template.template, inputs))
    return reads


def expand_reads(hass: HomeAssistant, reads: templates.Reads) -> set[str]:
    """The entities a read result names, with domains and every state as today's entities."""
    if reads.all_states:
        return set(hass.states.async_entity_ids())
    out = set(reads.entities)
    for domain in reads.domains:
        out.update(hass.states.async_entity_ids(domain))
    return out


def _templates_of(entity: Any) -> list[Template]:
    """The templates an entity holds, wherever in its attributes they are."""
    found: dict[int, Template] = {}

    def scan(value: Any, depth: int) -> None:
        if isinstance(value, Template):
            found[id(value)] = value
            return
        if depth >= MAX_SCAN_DEPTH or isinstance(value, str | bytes | int | float):
            return
        if isinstance(value, Mapping):
            for key, inner in value.items():
                scan(key, depth + 1)
                scan(inner, depth + 1)
        elif isinstance(value, list | tuple | set | frozenset):
            for inner in value:
                scan(inner, depth + 1)
        elif isinstance(getattr(value, "template", None), Template):
            scan(value.template, depth + 1)

    for name, value in vars(entity).items():
        if name not in ("hass", "platform", "registry_entry", "device_entry"):
            scan(value, 0)
    return list(found.values())


def _helper_named(hass: HomeAssistant) -> dict[str, frozenset[str]]:
    """For each entity of a helper config entry, the entities the entry's options name."""
    # The enforcement module reads options the same way for what a call reaches.
    from .enforce import _named_by

    registry = er.async_get(hass)
    out: dict[str, set[str]] = {}
    for config in hass.config_entries.async_entries():
        if config.domain == "template":
            continue  # its entities are read through their templates
        named: set[str] = set()
        _named_by(hass, dict(config.options), named)
        if not named:
            continue
        for entry in er.async_entries_for_config_entry(registry, config.entry_id):
            out.setdefault(entry.entity_id, set()).update(named)
    return {k: frozenset(v) for k, v in out.items()}


def entry_template_reads(hass: HomeAssistant, entry: Any) -> set[str] | None:
    """`options_template_reads` of a config entry, kept while its options are the same object."""
    cache = _cache(hass)
    kept = cache.entries.get(entry.entry_id)
    if kept is not None and kept[0] is entry.options:
        return kept[1]
    found = options_template_reads(hass, entry.options)
    cache.entries[entry.entry_id] = (entry.options, found)
    return found


def options_template_reads(hass: HomeAssistant, options: Any) -> set[str] | None:
    """What every template in a config entry's options can read; None when one is unbounded.

    The whole entry is one scope: a step's value can render a variable another step set.
    """
    texts: list[str] = []

    def walk(value: Any) -> None:
        if isinstance(value, str):
            if has_template(value):
                texts.append(value)
        elif isinstance(value, Mapping):
            for key, inner in value.items():
                walk(key)
                walk(inner)
        elif isinstance(value, list | tuple):
            for inner in value:
                walk(inner)

    walk(options)
    reads = templates.Reads()
    for text in sorted(set(texts)):
        reads.merge(templates.analyze(hass, text))
    if reads.all_states:
        return None
    return expand_reads(hass, reads)
