"""The manifest rules, ported from addon/crates/manifest-rules.

Names and constants match the Rust crate. `tests/fixtures/manifest_rules.json`,
written by addon/crates/manifest-rules, holds inputs and decisions both sides must agree on.
"""

from __future__ import annotations

import ipaddress
from collections.abc import Callable, Collection, Mapping, Sequence
from dataclasses import dataclass, field
from typing import Any, Final

OWNABLE: Final = ("automation", "script")
HELPER_DOMAINS: Final = (
    "counter",
    "input_boolean",
    "input_button",
    "input_datetime",
    "input_number",
    "input_select",
    "input_text",
    "schedule",
    "timer",
)
SENSITIVE_DOMAINS: Final = ("lock", "alarm_control_panel")
# The one row of what reading needs a grant for: reading a lock, a
# garage door or the alarm is free and acting on them is not; reading a camera needs the grant.
SENSITIVE_READS: Final = ("camera",)
SENSITIVE_SERVICES: Final = (
    "update.install",
    "homeassistant.restart",
    "homeassistant.stop",
    "remote.send_command",
    "remote.learn_command",
    "remote.delete_command",
)
SENSITIVE_SERVICE_DOMAINS: Final = ("hassio", "backup")
RISKY_COVER_CLASSES: Final = ("garage", "gate", "door")
# Integrations whose services hand text to a conversation or LLM agent, which may act on
# the home with the tools its owner gave it. A service of these that the table below does
# not classify counts as handing text to an agent.
AGENT_DOMAINS: Final = ("ai_task", "assist_satellite", "conversation")
# Reviewed against Home Assistant core's services.yaml of those domains: True when the
# service gives free text to an agent that can act, False when it only speaks it, plays
# it, generates an image or reloads. A test fails when a service of those domains is missing.
AGENT_SERVICES: Final = {
    "ai_task.generate_data": True,
    "ai_task.generate_image": False,
    "assist_satellite.announce": False,
    "assist_satellite.ask_question": False,
    "assist_satellite.start_conversation": True,
    "conversation.process": True,
    "conversation.reload": False,
}
# A field of this selector type names the agent that takes the text, in any integration.
AGENT_SELECTORS: Final = ("conversation_agent", "assist_pipeline")
# Where a selector's configuration names an entity domain or an entity: the `domain` of the
# selector or of each of its filters, and the ids of `entity_id` and `include_entities`.
AGENT_DOMAIN_KEYS: Final = ("domain",)
AGENT_ID_KEYS: Final = ("entity_id", "include_entities")
CORE_SERVICE_DOMAINS: Final = (
    "automation",
    "backup",
    "group",
    "hassio",
    "homeassistant",
    "logbook",
    "notify",
    "persistent_notification",
    "recorder",
    "scene",
    "script",
    "system_log",
    "tts",
    "zone",
)
OTHER_ENTITY_DOMAINS: Final = (
    "automation",
    "group",
    "person",
    "scene",
    "script",
    "sun",
    "zone",
)
MOBILE_APP: Final = "notify.mobile_app_"
# Entities that run actions of their own: a call on one the app does not own is sensitive.
PROXY_DOMAINS: Final = ("script", "automation", "scene")


@dataclass(frozen=True)
class Sel:
    """A read or owned entry: `*`, `domain.*`, `domain.*[class]` or `domain.object_id`."""

    kind: str  # "all", "domain" or "entity"
    domain: str | None = None
    detail: str | None = (
        None  # the device class for "domain", the object id for "entity"
    )


@dataclass
class ServiceInfo:
    """What check.rs reads from its catalogue for one service."""

    fields: list[str] = field(default_factory=list)
    # None: the service takes no target. []: any entity. Otherwise the entity domains.
    target: list[str] | None = None
    # Field name to the type of its selector; a field with no entry names no selector.
    selectors: dict[str, str] = field(default_factory=dict)
    # Field name to a selector that names an agent, whole (`catalogue_spec`), which the agent
    # check reads; no other field keeps more than its type.
    specs: dict[str, dict[str, Any]] = field(default_factory=dict)
    # Home Assistant's `response` of the description (`{"optional": bool}`) when the service
    # answers with a response; None when it answers none or the source does not say.
    response: dict[str, bool] | None = None

    def description(self) -> dict[str, Any]:
        """The service as Home Assistant describes it to a client."""
        out: dict[str, Any] = {
            "fields": {
                name: self.specs.get(name)
                or (
                    {"selector": {self.selectors[name]: {}}}
                    if name in self.selectors
                    else {}
                )
                for name in self.fields
            }
        }
        if self.target is not None:
            out["target"] = {"entity": [{"domain": self.target}]} if self.target else {}
        if self.response is not None:
            out["response"] = dict(self.response)
        return out


@dataclass
class Catalogue:
    """The services catalogue: every service, the entity platforms and the device classes."""

    ha_version: str = ""
    platforms: list[str] = field(default_factory=list)
    device_classes: dict[str, list[str]] = field(default_factory=dict)
    services: dict[str, ServiceInfo] = field(default_factory=dict)

    def is_entity_domain(self, domain: str) -> bool:
        return (
            domain in self.platforms
            or domain in HELPER_DOMAINS
            or domain in OTHER_ENTITY_DOMAINS
        )

    def is_core_domain(self, domain: str) -> bool:
        return self.is_entity_domain(domain) or domain in CORE_SERVICE_DOMAINS


def is_slug(s: str) -> bool:
    return bool(s) and all(c in "abcdefghijklmnopqrstuvwxyz0123456789_" for c in s)


def parse_sel(s: str) -> Sel | None:
    if s == "*":
        return Sel("all")
    if "." not in s:
        return None
    domain, rest = s.split(".", 1)
    if not is_slug(domain):
        return None
    if rest == "*":
        return Sel("domain", domain, None)
    if rest.startswith("*[") and rest.endswith("]"):
        cls = rest[2:-1]
        return Sel("domain", domain, cls) if is_slug(cls) else None
    return Sel("entity", domain, rest) if is_slug(rest) else None


def parse_entity(s: str) -> tuple[str, str] | None:
    sel = parse_sel(s)
    if sel is None or sel.kind != "entity":
        return None
    assert sel.domain is not None
    assert sel.detail is not None
    return sel.domain, sel.detail


def app_key(app_id: str) -> str:
    """An app id as the part of an owned id after `ab_`: `-` becomes `_`."""
    return app_id.replace("-", "_")


def owned_prefix(app_id: str) -> str:
    """What every owned entity id of the app starts with after its domain."""
    return f"ab_{app_key(app_id)}_"


def prefix_conflict(a: str, b: str) -> bool:
    """Whether the owned prefix of one app starts the other's."""
    pa, pb = owned_prefix(a), owned_prefix(b)
    return a != b and (pa.startswith(pb) or pb.startswith(pa))


def owns_errors(
    app_id: str, owns: Sequence[str], others: Mapping[str, Sequence[str]]
) -> list[str]:
    """What is wrong with an app's `owns` against the other apps.

    `others` maps each other app id to the entity ids it owns. An id owned is the
    app's by its prefix and by no other app's record or prefix.
    """
    prefix = owned_prefix(app_id)
    errs = [
        f"app id `{app_id}` and app `{other}` have owned prefixes that start one "
        "another: choose an id that is not a prefix of another app's, with `-` read as `_`"
        for other in others
        if prefix_conflict(app_id, other)
    ]
    for owned in owns:
        parsed = parse_entity(owned)
        if parsed is None:
            continue
        object_id = parsed[1]
        if not object_id.startswith(prefix):
            errs.append(
                f"owned id `{owned}` must start with `{prefix}` after the domain"
            )
        for other, theirs in others.items():
            if other == app_id:
                continue
            if owned in theirs:
                errs.append(f"owned id `{owned}` is owned by app `{other}`")
            elif object_id.startswith(owned_prefix(other)):
                errs.append(
                    f"owned id `{owned}` falls under the prefix of app `{other}`"
                )
    return errs


def is_kebab(s: str) -> bool:
    return bool(s) and all(
        p and all(c in "abcdefghijklmnopqrstuvwxyz0123456789" for c in p)
        for p in s.split("-")
    )


def _is_ip(s: str) -> bool:
    try:
        ipaddress.ip_address(s)
    except ValueError:
        return False
    return True


def is_host(s: str) -> bool:
    """A bare DNS host name of two or more labels.

    An IP literal is refused, and so is a name whose last label is all digits,
    which some resolvers read as an address (`127.1`).
    """
    if _is_ip(s):
        return False
    labels = s.split(".")
    return (
        len(labels) >= 2
        and not all(c in "0123456789" for c in labels[-1])
        and all(
            label
            and not label.startswith("-")
            and not label.endswith("-")
            and all(c in "abcdefghijklmnopqrstuvwxyz0123456789-" for c in label)
            for label in labels
        )
    )


def markup_ok(text: str) -> bool:
    """`<code>` is the only markup a reply or a grant text may carry."""
    stripped = text.replace("<code>", "").replace("</code>", "")
    return "<" not in stripped and ">" not in stripped


def domain_of(s: str) -> str:
    return s.split(".", 1)[0]


def service_fields(cat: Catalogue, call: str) -> list[str] | None:
    """The fields a service describes; None when the service is unknown."""
    if call.startswith(MOBILE_APP):
        return sorted(mobile_app_description()["fields"])
    service = cat.services.get(call)
    return list(service.fields) if service is not None else None


def covered(access: Mapping[str, Any], entity: str) -> bool:
    """check.rs `covered`: the whole domain matches a `domain.*[class]` read."""
    parsed = parse_entity(entity)
    if parsed is None:
        return False
    d = parsed[0]
    if entity in access.get("owns", []):
        return True
    for r in access.get("reads", []):
        sel = parse_sel(r)
        if sel is None:
            continue
        if sel.kind == "all":
            return True
        if sel.kind == "domain" and sel.domain == d:
            return True
        if sel.kind == "entity" and r == entity:
            return True
    return False


def target_ok(
    cat: Catalogue, access: Mapping[str, Any], call: str, target: str
) -> str | None:
    """None when the target is allowed, else the reason."""
    if parse_entity(target) is None:
        return f"target `{target}` is not an entity id"
    if not covered(access, target):
        return f"target `{target}` is neither read nor owned"
    return target_fits(cat, call, target)


def target_fits(cat: Catalogue, call: str, target: str) -> str | None:
    """None when the service takes an entity of the target's domain, else the reason."""
    parsed = parse_entity(target)
    if parsed is None:
        return f"target `{target}` is not an entity id"
    service = cat.services.get(call)
    domains = service.target if service else None
    if domains is not None:
        if domains and parsed[0] not in domains:
            return f"`{call}` targets {', '.join(domains)} entities, not `{target}`"
    elif not call.startswith(MOBILE_APP) and service is not None:
        return f"`{call}` takes no target"
    return None


ClassOf = Callable[[str], str | None]
Members = Callable[[str], Sequence[str]]
# The other entities on the same device (or wrapped by this one), for an entity id.
Siblings = Callable[[str], Sequence[str]]


def cover_sensitive(classes: ClassOf | None, object_id: str) -> bool:
    """A cover is sensitive when its live class is risky; with no class the name decides."""
    live = classes(f"cover.{object_id}") if classes else None
    if live is not None:
        return live in RISKY_COVER_CLASSES
    return "garage" in object_id or "gate" in object_id


def _entity_sensitive_test(
    any_domain: bool,
    affected: set[str],
    classes: ClassOf | None,
    siblings: Siblings | None = None,
    owns: Collection[str] = (),
) -> Callable[[str], bool]:
    """Whether one entity needs a grant given the domains the calls affect."""

    def affects(domain: str) -> bool:
        return any_domain or domain in affected

    def test(entity_id: str) -> bool:
        parsed = parse_entity(entity_id)
        if parsed is None:
            return False
        domain, _object_id = parsed
        if domain in SENSITIVE_READS:
            return True
        if domain in SENSITIVE_DOMAINS or domain in PROXY_DOMAINS:
            return affects(domain)
        return affects(domain) and (
            intrinsically_sensitive(entity_id, classes)
            or sibling_sensitive(entity_id, classes, siblings, owns)
        )

    return test


def affected_domains(
    cat: Catalogue, access: Mapping[str, Any]
) -> tuple[bool, set[str]]:
    """Whether a call can reach any domain, and the domains the calls reach."""
    affected: set[str] = set()
    any_domain = False
    for call in access.get("calls", []):
        affected.add(domain_of(call))
        service = cat.services.get(call)
        if service is not None and service.target is not None:
            if service.target:
                affected.update(service.target)
            else:
                any_domain = True
    return any_domain, affected


def required_sensitive(
    cat: Catalogue,
    access: Mapping[str, Any],
    classes: ClassOf | None = None,
    members: Members | None = None,
    siblings: Siblings | None = None,
    entities: Members | None = None,
) -> set[str]:
    """What a version touches that only an admin grant allows.

    A cover entity is sensitive by its live device class (`classes`); where the
    lookup gives none, its name decides. `members` lists a group entity's
    members (the `entity_id` attribute of its state), so a read of a group is
    as sensitive as the most sensitive thing it reaches. A service that takes
    any entity can reach every domain. `siblings` lists the other entities on an
    entity's device: an entity whose device carries a lock, an alarm panel, a
    camera or a risky cover is as sensitive as it, and `entities` lists the known
    entities of a domain so a selector read that matches one is listed too.
    """
    lookup = members if members is not None else no_members
    any_domain, affected = affected_domains(cat, access)
    out = {c for c in access.get("calls", []) if service_needs_grant(cat, c)}

    entity_sensitive = _entity_sensitive_test(
        any_domain, affected, classes, siblings, access.get("owns", ())
    )

    def affects(domain: str) -> bool:
        return any_domain or domain in affected

    def guarded(domain: str) -> bool:
        return domain in SENSITIVE_DOMAINS or domain in PROXY_DOMAINS

    for read in access.get("reads", []):
        sel = parse_sel(read)
        if sel is None:
            continue
        domain = sel.domain or ""
        sensitive = False
        if sel.kind == "all":
            # Every state, with calls that act on entities: the calls can reach anything.
            sensitive = any(
                (svc := cat.services.get(c)) is not None and svc.target is not None
                for c in access.get("calls", [])
            )
        elif sel.kind == "domain":
            if domain in SENSITIVE_READS:
                sensitive = True
            elif guarded(domain):
                sensitive = affects(domain)
            elif domain == "cover":
                sensitive = affects("cover") and (
                    sel.detail is None or sel.detail in RISKY_COVER_CLASSES
                )
            elif affects(domain) and entities is not None:
                sensitive = any(
                    read_matches(read, e, classes) and entity_sensitive(e)
                    for e in entities(domain)
                )
        elif sel.kind == "entity":
            try:
                sensitive = any(
                    entity_sensitive(m) for m in expand_members({read}, lookup)
                )
            except ValueError:
                sensitive = True  # a group too large to expand cannot be shown safe
        if sensitive:
            out.add(read)
    return out


def access_errors(
    cat: Catalogue,
    access: Mapping[str, Any],
    requires: Sequence[str],
    classes: ClassOf | None = None,
    members: Members | None = None,
    siblings: Siblings | None = None,
    entities: Members | None = None,
    needed_elsewhere: Collection[str] = (),
) -> list[str]:
    """Every error the access object earns against the catalogue, as messages.

    `needed_elsewhere` are sensitive items something other than the access rows needs,
    such as an owned automation's conversation trigger; they are not reported as unneeded.
    """
    errs: list[str] = []
    reads: list[str] = list(access.get("reads", []))
    calls: list[str] = list(access.get("calls", []))
    owns: list[str] = list(access.get("owns", []))
    internet: list[str] = list(access.get("internet", []))
    sensitive: list[str] = list(access.get("sensitive", []))
    for r in reads:
        sel = parse_sel(r)
        if sel is None:
            errs.append(
                f"read `{r}` is not `*`, `domain.*`, `domain.*[class]` or an entity id"
            )
        elif sel.kind != "all":
            d = sel.domain or ""
            if not cat.is_entity_domain(d):
                errs.append(f"read `{r}`: `{d}` is not an entity domain")
            if (
                sel.kind == "domain"
                and sel.detail is not None
                and sel.detail not in cat.device_classes.get(d, [])
            ):
                errs.append(f"read `{r}`: `{sel.detail}` is not a {d} device class")
    for o in owns:
        parsed = parse_entity(o)
        if parsed is None or not (parsed[0] in OWNABLE or parsed[0] in HELPER_DOMAINS):
            errs.append(
                f"owns `{o}`: an app owns automations, scripts and helpers only"
            )
        if o in reads:
            errs.append(f"`{o}` is owned, so it is not also listed as a read")
    for c in calls:
        if c.startswith(MOBILE_APP):
            if not is_slug(c[len(MOBILE_APP) :]):
                errs.append(f"call `{c}` is not a mobile app notify service")
            continue
        service = cat.services.get(c)
        if service is None:
            errs.append(f"`{c}` is not a service in Home Assistant {cat.ha_version}")
            continue
        d = domain_of(c)
        if not cat.is_core_domain(d) and d not in requires:
            errs.append(f"`{c}` comes from the `{d}` integration: add it to `requires`")
        if service.target is not None:
            domains = service.target
            touches = False
            for r in [*reads, *owns]:
                sel = parse_sel(r)
                if sel is None:
                    continue
                if sel.kind == "all" or not domains or sel.domain in domains:
                    touches = True
                    break
            if not touches:
                kinds = ", ".join(domains) if domains else "any"
                errs.append(
                    f"`{c}` acts on {kinds} entities, and the app reads or owns none"
                )
    for items in (reads, calls, owns, internet, sensitive):
        seen: set[str] = set()
        for item in items:
            if item in seen and item not in sensitive:
                errs.append(f"`{item}` is listed twice")
            seen.add(item)
    for s in access.get("stores", []):
        what = str(s.get("what", ""))
        if not what.strip() or len(what.encode()) > 40:
            errs.append("a store's `what` is 1 to 40 characters")
    for h in internet:
        if not is_host(h):
            errs.append(f"internet `{h}` is not a bare host name")
    needed = required_sensitive(cat, access, classes, members, siblings, entities)
    listed = set(sensitive)
    any_domain, affected = affected_domains(cat, access)
    entity_sensitive = _entity_sensitive_test(
        any_domain, affected, classes, siblings, access.get("owns", ())
    )

    def explicit_for(selector: str) -> set[str]:
        """Listed entity ids a domain selector matches that are sensitive themselves."""
        if (sel := parse_sel(selector)) is None or sel.kind != "domain":
            return set()
        return {
            e
            for e in listed
            if parse_entity(e) is not None
            and read_matches(selector, e, classes)
            and entity_sensitive(e)
        }

    satisfied = {m for m in needed - listed if explicit_for(m)}
    errs.extend(
        f"`{m}` is sensitive: list it in access.sensitive"
        for m in sorted(needed - listed - satisfied)
    )
    explicit = {e for m in needed - listed for e in explicit_for(m)}
    errs.extend(
        f"`{x}` is in access.sensitive but nothing here makes it sensitive"
        for x in sorted(listed - needed - explicit - set(needed_elsewhere))
    )
    return errs


def grant_errors(
    access: Mapping[str, Any], grant: Mapping[str, Any] | None
) -> list[str]:
    """The grant is present exactly when the access has a sensitive or internet row."""
    needs = bool(access.get("sensitive") or access.get("internet"))
    if needs and grant is None:
        return ["sensitive access or an internet site needs a `grant`"]
    if not needs and grant is not None:
        return ["a `grant` is only for sensitive access or an internet site"]
    if grant is not None and not (
        markup_ok(str(grant.get("text", ""))) and markup_ok(str(grant.get("err", "")))
    ):
        return ["grant text carries markup other than <code>"]
    return []


def requires_errors(cat: Catalogue, requires: Sequence[str]) -> list[str]:
    """Each `requires` entry must be an integration with services outside core."""
    return [
        f"requires `{r}`: not an integration with services outside core"
        for r in requires
        if cat.is_core_domain(r)
        or not any(domain_of(name) == r for name in cat.services)
    ]


# ---- what one call reaches and which of its items need a grant (architecture section 5)
#
# Three invariants hold by construction: a grant is on an item (the service, an entity the
# call reaches), never on the call's data, which goes to Home Assistant as sent; a service is
# bounded by its target only when Home Assistant's own entity component acts on what the
# target names and its response, if it answers one, is reviewed as holding only what the
# target holds, and every other service needs a grant covering whatever it reaches; and each
# target key and each field whose selector resolves is read as `cv.TARGET_SERVICE_FIELDS`
# reads it, its indirect references kept to the entities Home Assistant's handler acts on.

TARGET_KEYS: Final = ("entity_id", "device_id", "area_id", "floor_id", "label_id")
# Services that take no target and are still not sensitive.
NO_TARGET_ALLOWED: Final = ("homeassistant.update_entity",)
# Services whose target names entities of any domain and that act on each through that
# entity's own domain, so the target bounds them as it does that domain's services.
GENERIC_TARGET_SERVICES: Final = (
    "homeassistant.toggle",
    "homeassistant.turn_off",
    "homeassistant.turn_on",
)
# Services of Home Assistant's entity components whose data or response reaches past their
# target, with what each reaches. Reviewed against core's services of every entity domain; a
# test fails when a service there takes free data or answers with a response and is neither
# here nor reviewed as bounded.
DATA_REACH_SERVICES: Final = {
    "assist_satellite.announce": (
        "plays any media on the satellite, a camera of this home among them"
    ),
    "camera.record": (
        "writes a recording to any file Home Assistant may write to, replacing what is "
        "there, and renders the file name as a template, which can read any state"
    ),
    "camera.snapshot": (
        "writes a picture to any file Home Assistant may write to, replacing what is "
        "there, and renders the file name as a template, which can read any state"
    ),
    "image.snapshot": (
        "writes the image to any file Home Assistant may write to, replacing what is there"
    ),
    "media_player.browse_media": (
        "lists and shows any media source the player can reach, the cameras of this home "
        "among them"
    ),
    "media_player.play_media": (
        "plays any media on the player, a camera of this home or a file Home Assistant "
        "serves among them"
    ),
    "media_player.search_media": (
        "finds and shows any media source the player can reach, the cameras of this home "
        "among them"
    ),
}
# Services of Home Assistant's entity components that answer with a response holding only
# what the entities their target names hold, each with what it answers. Any other service
# that answers with a response needs a grant: what a response holds is the service's own.
# Reviewed against core's response services of every entity domain; a test fails when one
# is neither here nor in DATA_REACH_SERVICES.
BOUNDED_RESPONSE_SERVICES: Final = {
    "calendar.get_events": "answers the events of the calendars the target names",
    "schedule.get_schedule": "answers the schedule of the helpers the target names",
    "todo.get_items": "answers the items of the lists the target names",
    "weather.get_forecasts": "answers the forecasts of the weather entities the target names",
}
# The selector types whose field resolves into entities, and the target key each value is
# filed under (None: a whole target, whose target keys are read). Every other field's value
# passes to Home Assistant as the app sent it.
RESOLVING_SELECTORS: Final[Mapping[str, str | None]] = {
    "entity": "entity_id",
    "device": "device_id",
    "area": "area_id",
    "floor": "floor_id",
    "label": "label_id",
    "target": None,
}
MAX_EXPANDED: Final = 2048

Idents = Callable[[str, Any], list[str]]
Granted = Callable[[str], bool]


def no_target_allowed(service: str) -> bool:
    """Whether a service without a target may be called without a grant."""
    return service in NO_TARGET_ALLOWED


def resolving(kind: str | None) -> str | None:
    """The resolving selector a field of this type is, or None when its value passes."""
    return kind if kind in RESOLVING_SELECTORS else None


def mobile_app_description() -> dict[str, Any]:
    """The description of a companion app notify service, which Home Assistant builds per device."""
    return {
        "fields": {
            "message": {"selector": {"text": {}}},
            "title": {"selector": {"text": {}}},
            "data": {"selector": {"notification_data": {}}},
        }
    }


def selector_kind(spec: Any) -> str | None:
    """The selector type of a field description, or None when it has no selector."""
    selector = spec.get("selector") if isinstance(spec, Mapping) else None
    if isinstance(selector, Mapping) and selector:
        return str(next(iter(selector)))
    return None


def flat_fields(desc: Mapping[str, Any]) -> dict[str, str | None]:
    """Every field of a description with its selector type, collapsed sections flattened."""
    out: dict[str, str | None] = {}
    fields = desc.get("fields")
    if not isinstance(fields, Mapping):
        return out
    for name, spec in fields.items():
        if isinstance(spec, Mapping) and isinstance(spec.get("fields"), Mapping):
            out.update(flat_fields(spec))
        else:
            out[name] = selector_kind(spec)
    return out


def all_field_specs(desc: Mapping[str, Any]) -> dict[str, Any]:
    """Every field of a description with its whole spec, collapsed sections flattened."""
    out: dict[str, Any] = {}
    fields = desc.get("fields")
    if not isinstance(fields, Mapping):
        return out
    for name, spec in fields.items():
        if isinstance(spec, Mapping) and isinstance(spec.get("fields"), Mapping):
            out.update(all_field_specs(spec))
        else:
            out[name] = spec
    return out


def names_agent(node: Any) -> bool:
    """Whether a selector, a target or any configuration inside one names an agent.

    A `conversation_agent` or `assist_pipeline` selector does. So does any other selector
    (`entity`, `target`, `device`, `area`, `attribute`, an `object` or `choose` holding one,
    in any filter shape) whose configuration lists an agent domain or an entity of one.
    """
    if isinstance(node, Mapping):
        for key, value in node.items():
            if key in AGENT_SELECTORS:
                return True
            items = value if isinstance(value, list | tuple) else [value]
            if key in AGENT_DOMAIN_KEYS and any(i in AGENT_DOMAINS for i in items):
                return True
            if key in AGENT_ID_KEYS and any(
                isinstance(i, str) and domain_of(i) in AGENT_DOMAINS for i in items
            ):
                return True
            if names_agent(value):
                return True
    elif isinstance(node, list | tuple):
        return any(names_agent(item) for item in node)
    return False


def hands_text_to_agent(service: str, desc: Mapping[str, Any] | None) -> bool:
    """Whether the service gives free text to a conversation or LLM agent that can act.

    A reviewed table decides the services of `AGENT_DOMAINS`, and a service of those
    domains the table lacks counts as one. Any other service counts when its target or a
    field's selector names an agent (`names_agent`): "open the garage door" is an
    instruction.
    """
    if service in AGENT_SERVICES:
        return AGENT_SERVICES[service]
    if domain_of(service) in AGENT_DOMAINS:
        return True
    if desc is None:
        return False
    return names_agent(desc.get("target")) or any(
        names_agent(spec.get("selector") if isinstance(spec, Mapping) else None)
        for spec in all_field_specs(desc).values()
    )


def _texts(value: Any) -> list[str]:
    if isinstance(value, str):
        return [value]
    if isinstance(value, list | tuple):
        return [v for v in value if isinstance(v, str)]
    return []


def target_domains(target: Any) -> set[str]:
    """The entity domains a description's target filters name, in any of Home Assistant's
    shapes (one filter or a list, each `domain` a text or a list)."""
    entity = target.get("entity") if isinstance(target, Mapping) else None
    filters = entity if isinstance(entity, list) else [entity]
    return {
        d for f in filters if isinstance(f, Mapping) for d in _texts(f.get("domain"))
    }


def bounded_by_target(service: str, target: Any) -> bool:
    """Whether Home Assistant's entity component of the service's own domain, or a service
    on `GENERIC_TARGET_SERVICES`, acts on what the target names."""
    return service in GENERIC_TARGET_SERVICES or domain_of(service) in target_domains(
        target
    )


def acts_indirectly(
    service: str,
    desc: Mapping[str, Any] | None,
    entity_id: str,
    has_service: Callable[[str], bool],
) -> bool:
    """Whether a call acts on an entity its own target reaches only through a device, an
    area, a floor or a label, as Home Assistant's handler selects it.

    An entity component's service acts on the entities of its own domain
    (`_get_permissible_entity_candidates`); a service on `GENERIC_TARGET_SERVICES` on each
    entity of a domain that has that service (`homeassistant.async_handle_turn_service`).
    Any other service does with its target what it decides, so it acts on every entity.
    `has_service` tells whether Home Assistant has a service, by its full name.
    """
    domain = domain_of(entity_id)
    if service in GENERIC_TARGET_SERVICES:
        name = service.split(".", 1)[1]
        return domain != "homeassistant" and has_service(f"{domain}.{name}")
    target = desc.get("target") if desc is not None else None
    if target is not None and domain_of(service) in target_domains(target):
        return domain == domain_of(service)
    return True


def service_reasons(service: str, desc: Mapping[str, Any] | None) -> list[str]:
    """Why a service needs a grant whatever a call carries; empty when it needs none.

    `desc` is the service as Home Assistant describes it; None means no description is
    known. A system service, one whose data or response reaches past its target, one with
    no description, a phone notification, one that takes no target off the allowlist, an
    integration's own service (its target does not bound it), one that answers with a
    response not reviewed as bounded and one that hands text to an agent each need a grant
    that covers whatever they reach.
    """
    out: list[str] = []
    if service in SENSITIVE_SERVICES or domain_of(service) in SENSITIVE_SERVICE_DOMAINS:
        out.append(f"`{service}` needs a grant whatever it carries")
    if (reach := DATA_REACH_SERVICES.get(service)) is not None:
        out.append(f"`{service}` {reach}, so it needs a grant whatever it carries")
    if service.startswith(MOBILE_APP):
        out.append(
            f"`{service}` sends a notification to a phone, which can show any camera, "
            "open any link and run commands on the phone"
        )
        return out
    if desc is None:
        out.append(f"`{service}` has no description to check a call against")
        return out
    if "target" not in desc:
        if not no_target_allowed(service):
            out.append(
                f"`{service}` takes no target, so what it reaches cannot be checked"
            )
    elif not bounded_by_target(service, desc["target"]):
        out.append(
            f"`{service}` is the `{domain_of(service)}` integration's own service, which "
            "does what the integration decides with what it is given, so what it reaches "
            "cannot be checked"
        )
    if not out and "response" in desc and service not in BOUNDED_RESPONSE_SERVICES:
        out.append(
            f"`{service}` answers with a response that no review shows holds only what "
            "its target holds, so what it answers cannot be checked"
        )
    if not out and hands_text_to_agent(service, desc):
        out.append(
            f"`{service}` hands text to a conversation agent that can act, so it needs "
            "a grant whatever it carries"
        )
    return out


def catalogue_spec(spec: Any) -> dict[str, Any]:
    """What the catalogue keeps of one field's spec beyond the selector type: the selector
    whole when it names an agent, so the agent check reads the same selectors on the
    catalogue as on a live description. Empty otherwise."""
    if isinstance(spec, Mapping) and names_agent(spec.get("selector")):
        return {"selector": dict(spec["selector"])}
    return {}


def service_needs_grant(cat: Catalogue, service: str) -> bool:
    """Whether a call to the service needs a grant whatever it carries (`service_reasons`).

    A service the catalogue does not list is not decided here, but for a system service and
    a phone notification.
    """
    if (
        service in SENSITIVE_SERVICES
        or domain_of(service) in SENSITIVE_SERVICE_DOMAINS
        or service.startswith(MOBILE_APP)
    ):
        return bool(service_reasons(service, None))
    info = cat.services.get(service)
    return info is not None and bool(service_reasons(service, info.description()))


def shorten(text: str) -> str:
    return text if len(text) <= 40 else text[:40] + "..."


def is_template(text: str) -> bool:
    return "{{" in text or "{%" in text


def valid_entity_id(entity_id: str) -> bool:
    """An entity id as Home Assistant's `VALID_ENTITY_ID` takes it: neither part starts or
    ends with `_`, and no `__` appears anywhere."""
    parsed = parse_entity(entity_id)
    return (
        "__" not in entity_id
        and parsed is not None
        and all(not p.startswith("_") and not p.endswith("_") for p in parsed)
    )


ALL_REFUSED: Final = (
    "`entity_id: all` names every entity, which the app cannot be checked against: list "
    "the entities"
)
TEMPLATE_REFUSED: Final = "`entity_id` holds a template, which a call does not render"


def target_ids(key: str, value: Any) -> list[str]:
    """The ids a target key holds, read as Home Assistant's `cv.TARGET_SERVICE_FIELDS` reads
    them. An `entity_id` is a text, split at commas with each part trimmed, or a list of
    texts; each id is lowered and must be an entity id. `none` in any case, or null, names
    nothing, and `all` is refused, since it names no entity a check can see. The other keys
    take `none`, null, a text or a list of texts, each kept as it is. Raises ValueError with
    the reason.
    """
    not_texts = f"`{key}` is not a text or a list of texts"
    if key != "entity_id":
        if value is None or value == "none":
            return []
        if isinstance(value, str):
            return [value]
        if isinstance(value, list) and all(isinstance(i, str) for i in value):
            return list(value)
        raise ValueError(not_texts)
    if value is None:
        return []
    if isinstance(value, str):
        if value.lower() == "none":
            return []
        if value.lower() == "all":
            raise ValueError(ALL_REFUSED)
        if is_template(value):
            raise ValueError(TEMPLATE_REFUSED)
        parts = [p.strip() for p in value.split(",")]
    elif isinstance(value, list) and all(isinstance(i, str) for i in value):
        parts = list(value)
    else:
        raise ValueError(not_texts)
    out: list[str] = []
    for part in parts:
        if is_template(part):
            raise ValueError(TEMPLATE_REFUSED)
        if not valid_entity_id(part.lower()):
            raise ValueError(
                f"`entity_id` holds `{shorten(part)}`, which is not an entity id"
            )
        out.append(part.lower())
    return out


def entity_id_arg(value: Any) -> str:
    """A single entity id argument, such as the entity of a history request: a text read as
    `target_ids` reads an `entity_id`, naming exactly one entity. Raises ValueError."""
    if not isinstance(value, str):
        raise ValueError("`entity_id` is not a text")
    ids = target_ids("entity_id", value)
    if len(ids) != 1:
        raise ValueError(f"`entity_id` names {len(ids)} entities, not one")
    return ids[0]


@dataclass
class CallPlan:
    """What a call asks of the checks: the targets to resolve and why its service needs a grant."""

    # Target maps to resolve into entities, each holding only TARGET_KEYS with lists of ids:
    # the call's own target keys first, then one per resolving field.
    targets: list[dict[str, list[str]]] = field(default_factory=list)
    # Why the service needs a grant that names it (`service_reasons`); empty when none.
    sensitive: list[str] = field(default_factory=list)
    # The service takes a target, or the call names one: resolving to no entity is a refusal.
    expects_entities: bool = False


def _resolve_field(
    name: str, key: str | None, value: Any, idents: Idents
) -> dict[str, list[str]]:
    """The target map of one resolving field; a whole target keeps its target keys and
    leaves the rest to Home Assistant."""
    if key is not None:
        return {key: idents(key, value)}
    if not isinstance(value, Mapping):
        raise ValueError(f"`{name}` is not a target")
    if "exclude" in value:
        raise ValueError(
            f"`{name}` uses target exclusions, which App Builder cannot check"
        )
    return {k: idents(k, v) for k, v in sorted(value.items()) if k in TARGET_KEYS}


def call_plan(
    service: str,
    desc: Mapping[str, Any] | None,
    data: Mapping[str, Any],
    idents: Idents = target_ids,
) -> CallPlan:
    """Plan one call. `data` is the service data with the target merged in, as Home
    Assistant merges them; every field that does not resolve passes untouched.

    `idents(key, value)` gives the ids a value holds or raises ValueError; the integration
    passes one that applies Home Assistant's own validators and resolves registry ids.
    Raises ValueError when a target is one Home Assistant rejects, or `all`.
    """
    if service.startswith(MOBILE_APP):
        desc = mobile_app_description()
    plan = CallPlan(
        sensitive=service_reasons(service, desc),
        expects_entities=desc is not None and "target" in desc,
    )
    own: dict[str, list[str]] = {}
    for key in TARGET_KEYS:
        if key in data:
            own[key] = idents(key, data[key])
            plan.expects_entities = True
    if own:
        plan.targets.append(own)
    fields = flat_fields(desc) if desc is not None else {}
    for key, value in sorted(data.items()):
        if key in TARGET_KEYS or key not in fields:
            continue
        if (how := resolving(fields[key])) is not None:
            plan.targets.append(
                _resolve_field(key, RESOLVING_SELECTORS[how], value, idents)
            )
            plan.expects_entities = True
    return plan


def no_siblings(_entity_id: str) -> list[str]:
    """A lookup that knows no device siblings."""
    return []


def intrinsically_sensitive(entity_id: str, classes: ClassOf | None) -> bool:
    """A lock, an alarm panel, a camera, or a cover sensitive by class or name."""
    parsed = parse_entity(entity_id)
    if parsed is None:
        return False
    domain, object_id = parsed
    if domain in SENSITIVE_DOMAINS or domain in SENSITIVE_READS:
        return True
    return domain == "cover" and cover_sensitive(classes, object_id)


def sibling_sensitive(
    entity_id: str,
    classes: ClassOf | None,
    siblings: Siblings | None,
    owns: Collection[str] = (),
) -> bool:
    """Whether another entity linked to this one is sensitive, or a script, scene or
    automation the app does not own (acting on this one may run it)."""
    return siblings is not None and any(
        s != entity_id
        and (
            intrinsically_sensitive(s, classes)
            or (domain_of(s) in PROXY_DOMAINS and s not in owns)
        )
        for s in siblings(entity_id)
    )


def no_members(_entity_id: str) -> list[str]:
    """A lookup that knows no members."""
    return []


def expand_members(ids: set[str], members: Members) -> set[str]:
    """The ids and every member of a group among them, recursively.

    A member that is not a canonical entity id is ignored; a cycle ends where it
    began. Raises ValueError when the groups reach more than MAX_EXPANDED entities.
    """
    seen: set[str] = set()
    queue = sorted(ids)
    while queue:
        entity_id = queue.pop()
        if entity_id in seen:
            continue
        seen.add(entity_id)
        if len(seen) > MAX_EXPANDED:
            raise ValueError(f"the groups reach more than {MAX_EXPANDED} entities")
        queue.extend(
            m
            for m in members(entity_id)
            if parse_entity(m) is not None and m not in seen
        )
    return seen


def read_matches(read: str, entity: str, classes: ClassOf | None) -> bool:
    """Whether a read entry matches an entity, with the entity's live device class."""
    sel = parse_sel(read)
    if sel is None:
        return False
    if sel.kind == "all":
        return True
    if sel.kind == "entity":
        return read == entity
    if domain_of(entity) != sel.domain:
        return False
    return sel.detail is None or (classes(entity) if classes else None) == sel.detail


def covered_runtime(
    access: Mapping[str, Any],
    entity: str,
    classes: ClassOf | None,
    granted: Granted,
    *,
    camera_needs_grant: bool = True,
) -> bool:
    """Whether the entity is owned, or matched by a read.

    With `camera_needs_grant`, an entity of a domain in `SENSITIVE_READS` counts only when
    it is granted too. The integration's read paths use `read_refusal`, which also follows
    what an entity's state is made from; this stays as the add-on's mirror has it.
    """
    if entity in access.get("owns", []):
        return True
    reads = [r for r in access.get("reads", []) if read_matches(r, entity, classes)]
    if camera_needs_grant and domain_of(entity) in SENSITIVE_READS:
        return bool(reads) and has_grant(access, entity, classes, granted)
    return bool(reads)


@dataclass
class Needs:
    """What a grant would cover for a refused read or call: the items to list in the manifest's
    reads and calls, and the sensitive items to list and grant. Found by the same checks that
    refuse, so granting exactly these clears every refusal they found."""

    reads: set[str] = field(default_factory=set)
    calls: set[str] = field(default_factory=set)
    sensitive: set[str] = field(default_factory=set)

    def __bool__(self) -> bool:
        return bool(self.reads or self.calls or self.sensitive)

    def merge(self, other: Needs) -> None:
        self.reads |= other.reads
        self.calls |= other.calls
        self.sensitive |= other.sensitive

    def covers(self, other: Needs) -> bool:
        return (
            other.reads <= self.reads
            and other.calls <= self.calls
            and other.sensitive <= self.sensitive
        )

    def rows(self) -> dict[str, list[str]]:
        return {
            "reads": sorted(self.reads),
            "calls": sorted(self.calls),
            "sensitive": sorted(self.sensitive),
        }


def read_findings(
    access: Mapping[str, Any],
    entity: str,
    classes: ClassOf | None,
    granted: Granted,
    sources: Members | None = None,
) -> tuple[tuple[str, str] | None, Needs]:
    """The one read rule: why the app may not read the entity, as (code, message), or None when
    it may; and what a grant would cover. Every refusal of a read can be granted.

    The entity must be owned or matched by a read. Reading it reads what its state shows:
    `sources` lists, for an entity, the entities its state is made from (a group's members,
    a template helper's reads), followed to the end. Each one of a domain in
    `SENSITIVE_READS` needs a grant, on itself or on the entity read; a grant on the
    entity read covers everything it reaches, however much that is, and is the one asked for.
    """
    refusal: tuple[str, str] | None = None
    needs = Needs()
    if not covered_runtime(access, entity, classes, granted, camera_needs_grant=False):
        refusal = ("outside_manifest", f"`{entity}` is not in the app's reads")
        needs.reads.add(entity)
    if has_grant(access, entity, classes, granted):
        return refusal, needs
    seen = {entity}
    queue = [entity]
    while queue:
        current = queue.pop()
        if domain_of(current) in SENSITIVE_READS and not has_grant(
            access, current, classes, granted
        ):
            needs.sensitive.add(entity)
            if refusal is None and current == entity:
                refusal = ("not_granted", f"reading `{entity}` needs an admin grant")
            elif refusal is None:
                refusal = (
                    "not_granted",
                    f"reading `{entity}` reads `{current}`, which needs an admin grant",
                )
            return refusal, needs
        for nxt in sources(current) if sources is not None else ():
            if nxt not in seen and parse_entity(nxt) is not None:
                if len(seen) >= MAX_EXPANDED:
                    needs.sensitive.add(entity)
                    return refusal or (
                        "not_granted",
                        f"reading `{entity}` reaches more than {MAX_EXPANDED} entities "
                        f"to check: that needs an admin grant on `{entity}`",
                    ), needs
                seen.add(nxt)
                queue.append(nxt)
    return refusal, needs


def read_refusal(
    access: Mapping[str, Any],
    entity: str,
    classes: ClassOf | None,
    granted: Granted,
    sources: Members | None = None,
) -> tuple[str, str] | None:
    """The one read rule (`read_findings`): why the app may not read the entity, as (code,
    message); None when it may."""
    return read_findings(access, entity, classes, granted, sources)[0]


def entity_needs_grant(
    access: Mapping[str, Any],
    entity: str,
    classes: ClassOf | None,
    siblings: Siblings | None = None,
) -> bool:
    """Whether a call that reaches the entity needs a grant.

    A lock, an alarm panel, a camera, a cover with a risky class, or a script,
    automation or scene the app does not own (it runs actions the manifest does
    not name; an owned one is checked when it is published). Also any entity whose
    device or wrapped source carries one of those: a switch behind a lock is a lock.
    """
    parsed = parse_entity(entity)
    if parsed is None:
        return False
    if sibling_sensitive(entity, classes, siblings, access.get("owns", ())):
        return True
    domain, object_id = parsed
    # Acting on a camera (a snapshot, a stream) reads it.
    if domain in SENSITIVE_DOMAINS or domain in SENSITIVE_READS:
        return True
    if domain == "cover":
        return cover_sensitive(classes, object_id)
    return domain in PROXY_DOMAINS and entity not in access.get("owns", [])


def has_grant(
    access: Mapping[str, Any], entity: str, classes: ClassOf | None, granted: Granted
) -> bool:
    """Whether a granted read matches the entity, or the entity is itself listed and granted.

    A listed entity id that is not a call grants just that entity under a wider read.
    """
    listed = access.get("sensitive", [])
    if any(
        r in listed and granted(r) and read_matches(r, entity, classes)
        for r in access.get("reads", [])
    ):
        return True
    return (
        entity in listed
        and entity not in access.get("calls", [])
        and parse_entity(entity) is not None
        and granted(entity)
    )


def call_findings(
    access: Mapping[str, Any],
    service: str,
    plan: CallPlan,
    reached: set[str],
    classes: ClassOf | None,
    granted: Granted,
    siblings: Siblings | None = None,
) -> tuple[tuple[str, str] | None, Needs | None]:
    """The first refusal, in the order of section 5, as (code, message), or None when the call
    may run; and what a grant would cover, or None when no grant would let it run.

    `reached` is the full set the call reaches, its groups expanded. Every check runs, so the
    needs hold each item any check refused for, not only the first. The call's data plays no
    part: a grant is on the service and on each entity the call reaches.
    """
    refusal: tuple[str, str] | None = None
    needs = Needs()

    def refuse(code: str, message: str) -> None:
        nonlocal refusal
        if refusal is None:
            refusal = (code, message)

    if service not in access.get("calls", []):
        refuse("outside_manifest", f"`{service}` is not in the app's calls")
        needs.calls.add(service)
    if plan.sensitive and not (
        service in access.get("sensitive", []) and granted(service)
    ):
        refuse("not_granted", f"`{service}` needs an admin grant")
        needs.sensitive.add(service)
    for entity in sorted(reached):
        if not covered_runtime(
            access, entity, classes, granted, camera_needs_grant=False
        ):
            refuse("outside_manifest", f"`{entity}` is not in the app's reads or owns")
            needs.reads.add(entity)
    if not reached and plan.expects_entities:
        refuse("invalid_target", "the target resolves to no entity")
        return refusal, None
    for entity in sorted(reached):
        if entity_needs_grant(access, entity, classes, siblings) and not has_grant(
            access, entity, classes, granted
        ):
            refuse("not_granted", f"`{entity}` needs an admin grant")
            needs.sensitive.add(entity)
    return refusal, needs


def call_refusal(
    access: Mapping[str, Any],
    service: str,
    plan: CallPlan,
    reached: set[str],
    classes: ClassOf | None,
    granted: Granted,
    siblings: Siblings | None = None,
) -> tuple[str, str] | None:
    """The first refusal (`call_findings`), as (code, message); None when the call may run."""
    return call_findings(access, service, plan, reached, classes, granted, siblings)[0]
