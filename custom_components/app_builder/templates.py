"""What a template reads, found by a static walk of its syntax tree (architecture section 5).

The template is parsed with Home Assistant's own environment and walked once per pass,
with every guard taken both ways, until the bindings settle. Every value is a set of
abstract atoms, so a value that could be an entity id carries what it could name: a known
text, a text with a known prefix, a state object, a list of them, an input variable
Home Assistant provides, or anything at all. A function, filter or test is judged by the
reviewed table `NAMES`; a name the table lacks, a callable named by a computed value and
a construct the walk does not know make the result opaque, which reads every state.

The result is conservative: what Home Assistant's RenderInfo records for any rendering
is contained in it (tests/test_class_templates.py checks this), but RenderInfo is never
the authority.
"""

from __future__ import annotations

import json
import os
import string
from collections.abc import Callable, Iterable, Mapping
from dataclasses import dataclass, field
from typing import Any, Final

import jinja2
from homeassistant.core import HomeAssistant, valid_domain, valid_entity_id
from homeassistant.helpers.template import TemplateEnvironment
from jinja2 import nodes

INVENTORY_VERSION: Final = "2026.10.4"

# How each name of the environment is judged, by (kind, name). The kinds:
#   num, bool: a number or a truth value; reads nothing.
#   text: some text; reads nothing.
#   any: any value; reads nothing.
#   same: the first argument (or the piped value) unchanged, joined with the rest.
#   items: a list of the elements of the arguments.
#   item: one element of the arguments.
#   state: reads the entity the first argument names.
#   expand: reads every entity its arguments name, with group and zone members.
#   distance: reads every entity its arguments name.
#   produce: entity ids from the registry; called with literal arguments.
#   lookup: other registry ids and names; called with literal arguments.
#   registry: a registry or repair fact; reads no state.
#   special: handled by name in `_Walk.special`.
NAMES: Final[Mapping[tuple[str, str], str]] = {
    **{("global", n): "num" for n in (
        "acos", "asin", "atan", "atan2", "average", "bitwise_and", "bitwise_or",
        "bitwise_xor", "clamp", "cos", "e", "float", "int", "log", "median", "pi",
        "remap", "sin", "sqrt", "tan", "tau", "wrap", "bool", "is_number", "as_timestamp",
        "as_datetime", "as_local", "as_timedelta", "now", "utcnow", "timedelta",
        "today_at", "strptime", "relative_time", "time_since", "time_until", "version",
    )},
    **{("global", n): "text" for n in (
        "lipsum", "md5", "sha1", "sha256", "sha512", "slugify", "typeof", "urlencode",
        "pack", "unpack", "timedelta_string",
    )},
    **{("global", n): "items" for n in (
        "difference", "flatten", "intersect", "set", "shuffle", "symmetric_difference",
        "tuple", "union", "zip",
    )},
    ("global", "statistical_mode"): "item",
    ("global", "max"): "item",
    ("global", "min"): "item",
    ("global", "iif"): "special",
    ("global", "dict"): "special",
    ("global", "range"): "special",
    ("global", "cycler"): "items",
    ("global", "joiner"): "any",
    ("global", "namespace"): "special",
    ("global", "apply"): "special",
    ("global", "as_function"): "special",
    ("global", "combine"): "special",
    ("global", "merge_response"): "same",
    ("global", "states"): "state",
    ("global", "is_state"): "state",
    ("global", "is_state_attr"): "state",
    ("global", "state_attr"): "state",
    ("global", "has_value"): "state",
    ("global", "state_translated"): "state",
    ("global", "state_attr_translated"): "state",
    ("global", "expand"): "expand",
    ("global", "closest"): "expand",
    ("global", "distance"): "distance",
    **{("global", n): "produce" for n in (
        "area_entities", "device_entities", "floor_entities", "integration_entities",
        "label_entities",
    )},
    **{("global", n): "lookup" for n in (
        "area_devices", "area_id", "area_name", "areas", "config_entry_id", "device_id",
        "device_name", "floor_areas", "floor_id", "floor_name", "floors", "label_areas",
        "label_description", "label_devices", "label_id", "label_name", "labels",
    )},
    **{("global", n): "registry" for n in (
        "config_entry_attr", "device_attr", "entity_name", "is_device_attr",
        "is_hidden_entity", "issue", "issues",
    )},
    **{("filter", n): "num" for n in (
        "abs", "acos", "asin", "atan", "atan2", "average", "bitwise_and", "bitwise_or",
        "bitwise_xor", "bool", "clamp", "cos", "count", "e", "float", "int", "is_number",
        "length", "log", "median", "multiply", "ord", "remap", "round", "sin", "sqrt",
        "tan", "wordcount", "wrap", "as_timestamp", "as_datetime", "as_local",
        "as_timedelta", "today_at", "relative_time", "time_since", "time_until",
        "version", "add", "filesizeformat", "contains", "regex_match", "regex_search",
    )},
    **{("filter", n): "text" for n in (
        "base64_decode", "base64_encode", "center", "escape", "forceescape", "format",
        "from_hex", "indent", "md5", "ordinal", "pack", "pprint", "regex_findall_index",
        "regex_replace", "sha1", "sha256", "sha512", "slugify", "striptags",
        "timestamp_custom", "timestamp_local", "timestamp_utc", "timedelta_string",
        "to_json", "tojson", "truncate", "typeof", "unpack", "urlencode", "urlize",
        "wordwrap", "xmlattr", "join", "capitalize", "lower", "upper", "title", "trim",
        "replace", "string",
    )},
    **{("filter", n): "items" for n in (
        "batch", "difference", "flatten", "intersect", "list", "reverse", "shuffle",
        "slice", "symmetric_difference", "union", "unique", "sort", "regex_findall",
        "dictsort", "items", "groupby",
    )},
    **{("filter", n): "item" for n in (
        "first", "last", "random", "statistical_mode", "max", "min", "sum",
    )},
    **{("filter", n): "same" for n in ("d", "default", "safe", "is_defined")},
    ("filter", "from_json"): "any",
    ("filter", "attr"): "special",
    ("filter", "map"): "special",
    ("filter", "select"): "special",
    ("filter", "reject"): "special",
    ("filter", "selectattr"): "special",
    ("filter", "rejectattr"): "special",
    ("filter", "apply"): "special",
    ("filter", "as_function"): "special",
    ("filter", "iif"): "special",
    ("filter", "combine"): "special",
    ("filter", "states"): "state",
    ("filter", "state_attr"): "state",
    ("filter", "has_value"): "state",
    ("filter", "state_translated"): "state",
    ("filter", "state_attr_translated"): "state",
    ("filter", "expand"): "expand",
    ("filter", "closest"): "expand",
    **{("filter", n): "produce" for n in (
        "area_entities", "device_entities", "floor_entities", "integration_entities",
        "label_entities",
    )},
    **{("filter", n): "lookup" for n in (
        "area_devices", "area_id", "area_name", "config_entry_id", "device_id",
        "device_name", "floor_areas", "floor_id", "floor_name", "label_areas",
        "label_description", "label_devices", "label_id", "label_name", "labels",
    )},
    **{("filter", n): "registry" for n in (
        "config_entry_attr", "device_attr", "entity_name", "issue",
    )},
    **{("test", n): "bool" for n in (
        "!=", "<", "<=", "==", ">", ">=", "boolean", "callable", "contains", "datetime",
        "defined", "divisibleby", "eq", "equalto", "escaped", "even", "false", "filter",
        "float", "ge", "greaterthan", "gt", "in", "integer", "is_number", "iterable",
        "le", "lessthan", "list", "lower", "lt", "mapping", "match", "ne", "none",
        "number", "odd", "sameas", "search", "sequence", "set", "string", "string_like",
        "test", "true", "tuple", "undefined", "upper",
    )},
    ("test", "is_state"): "state",
    ("test", "is_state_attr"): "state",
    ("test", "has_value"): "state",
    ("test", "is_device_attr"): "registry",
    ("test", "is_hidden_entity"): "registry",
    ("test", "apply"): "special",
}  # fmt: skip

# The environment's extensions the table was reviewed against.
EXTENSIONS: Final = frozenset({
    "jinja2.ext.ExprStmtExtension", "jinja2.ext.LoopControlExtension",
    *(f"homeassistant.helpers.template.extensions.{m}" for m in (
        "areas.AreaExtension", "base64.Base64Extension",
        "collection.CollectionExtension", "config_entries.ConfigEntryExtension",
        "crypto.CryptoExtension", "datetime.DateTimeExtension",
        "devices.DeviceExtension", "entities.EntityExtension",
        "floors.FloorExtension", "functional.FunctionalExtension",
        "issues.IssuesExtension", "labels.LabelExtension", "math.MathExtension",
        "regex.RegexExtension", "serialization.SerializationExtension",
        "state.StateExtension", "string.StringExtension",
        "type_cast.TypeCastExtension", "version.VersionExtension",
    )),
})  # fmt: skip

# The functions that return the value of the state they read, rather than a truth value.
STATE_VALUE: Final = frozenset({"states", "state_attr", "state_translated"})
# An entity producer's registry kind, recorded as a dependency.
PRODUCER_KIND: Final = {
    "area_entities": "area",
    "device_entities": "device",
    "floor_entities": "floor",
    "integration_entities": "integration",
    "label_entities": "label",
}
# What makes Home Assistant render a text as a template.
TEMPLATE_MARKERS: Final = ("{{", "{%", "{#")


def has_template(text: str) -> bool:
    """Whether Home Assistant would render the text as a template."""
    return any(marker in text for marker in TEMPLATE_MARKERS)


# Above this many known texts a value keeps only their common prefix.
MAX_TEXTS: Final = 64
# A known text longer than this is kept as its first characters (a prefix), and no text
# method or filter is computed whose result could be longer.
MAX_TEXT_LEN: Final = 1024
MAX_ATOMS: Final = 256
MAX_DEPTH: Final = 4
MAX_PASSES: Final = 12
MAX_MACRO_DEPTH: Final = 4


# ---- abstract values: a frozenset of atoms


@dataclass(frozen=True, slots=True)
class Text:
    """A known text."""

    value: str


@dataclass(frozen=True, slots=True)
class Prefix:
    """Any text starting with `prefix`; the empty prefix is any text."""

    prefix: str


@dataclass(frozen=True, slots=True)
class Other:
    """A number, a truth value, None or a time: never an entity id."""


@dataclass(frozen=True, slots=True)
class Top:
    """Anything at all."""


@dataclass(frozen=True, slots=True)
class States:
    """The `states` object."""


@dataclass(frozen=True, slots=True)
class Domain:
    """`states.<domain>`; None when the domain is not known."""

    domain: str | None


@dataclass(frozen=True, slots=True)
class StateOf:
    """A state object: of one entity, of some entity of a domain, or of any entity."""

    entity: str | None = None
    domain: str | None = None


@dataclass(frozen=True, slots=True)
class Seq:
    """A list, tuple or other iterable, by the atoms of its elements."""

    items: frozenset[Any]


@dataclass(frozen=True, slots=True)
class Dict:
    """A mapping, by the atoms of its keys and of its values."""

    keys: frozenset[Any]
    values: frozenset[Any]


@dataclass(frozen=True, slots=True)
class Fn:
    """A global, filter or test of the environment, used as a value."""

    kind: str
    name: str


@dataclass(frozen=True, slots=True)
class MacroRef:
    """A macro of the walk; `returns` when wrapped by `as_function`."""

    key: int
    returns: bool = False


@dataclass(frozen=True, slots=True)
class Returns:
    """The `returns` callback `as_function` hands a macro."""

    key: int


@dataclass(frozen=True, slots=True)
class Method:
    """An attribute of a value about to be called, such as `'a,b'.split`."""

    name: str
    base: frozenset[Any]


@dataclass(frozen=True, slots=True)
class Input:
    """A variable Home Assistant provides (`trigger`, `this`, a response), at a depth.

    `root` is the variable, `state` a state object inside it, `id` an entity id inside it
    and `value` anything else inside it.
    """

    name: str
    level: str = "root"


@dataclass(frozen=True, slots=True)
class Ns:
    """A namespace object, by the node that made it."""

    key: int


@dataclass(frozen=True, slots=True)
class Module:
    """An imported template."""

    name: str


@dataclass(frozen=True, slots=True)
class Loop:
    """The `loop` variable of a for loop over these elements."""

    items: frozenset[Any]


@dataclass(frozen=True, slots=True)
class SelfRef:
    """`self`, whose attributes are the template's blocks."""


OTHER: Final = Other()
TOP: Final = Top()
ANY_TEXT: Final = Prefix("")
# Data from outside the template (a field, a parsed text): any plain value, never a states object.
DATA: Final = Input("", "value")
Val = frozenset[Any]
V_OTHER: Final[Val] = frozenset({OTHER})
V_TOP: Final[Val] = frozenset({TOP})
V_DATA: Final[Val] = frozenset({DATA})
# Text filters computed on known texts with Home Assistant's own function: pure and cheap.
COMPUTED_FILTERS: Final = frozenset(
    {
        "lower",
        "upper",
        "capitalize",
        "title",
        "trim",
        "replace",
        "string",
        "join",
        "slugify",
    }
)
V_TEXT: Final[Val] = frozenset({ANY_TEXT})
EMPTY: Final[Val] = frozenset()
# A namespace attribute set from a mapping whose keys are not known.
NS_ANY: Final = "\0any"


def text_atom(value: str) -> Any:
    """A known text, or its first characters when it is too long to keep."""
    return Text(value) if len(value) <= MAX_TEXT_LEN else Prefix(value[:MAX_TEXT_LEN])


def fits(name: str, text: str, args: list[str]) -> bool:
    """Whether a text method or filter of known texts can be computed in bounded memory.

    `format` is computed only with plain positional fields and no format spec, `replace`
    and `join` only when their result stays within MAX_TEXT_LEN.
    """
    if any(len(a) > MAX_TEXT_LEN for a in [text, *args]):
        return False
    if name == "format":
        try:
            fields = list(string.Formatter().parse(text))
        except ValueError:
            return False
        return all(
            f is None or ((f == "" or f.isdigit()) and not spec and conv in (None, "s"))
            for _, f, spec, conv in fields
        )
    if name == "replace" and len(args) >= 2:
        old, new = args[0], args[1]
        hits = text.count(old) if old else len(text) + 1
        return len(text) + hits * len(new) <= MAX_TEXT_LEN
    if name == "join" and args:
        return len(text) * max(len(args[0]) - 1, 0) + len(args[0]) <= MAX_TEXT_LEN
    return True


def const(value: Any, depth: int = 0) -> Val:
    """The atoms of a constant Python value."""
    if isinstance(value, str):
        return frozenset({text_atom(value)})
    if depth > MAX_DEPTH:
        return V_TOP
    if isinstance(value, Mapping):
        keys: set[Any] = set()
        values: set[Any] = set()
        for k, v in value.items():
            keys |= const(k, depth + 1)
            values |= const(v, depth + 1)
        return frozenset({Dict(_widen(frozenset(keys)), _widen(frozenset(values)))})
    if isinstance(value, list | tuple | set | frozenset):
        items: set[Any] = set()
        for v in value:
            items |= const(v, depth + 1)
        return frozenset({Seq(_widen(frozenset(items)))})
    return V_OTHER


def _widen(val: Val) -> Val:
    """Keep a value finite: many texts become their common prefix, many atoms anything."""
    texts = [a.value for a in val if isinstance(a, Text)]
    if len(texts) > MAX_TEXTS:
        val = frozenset(a for a in val if not isinstance(a, Text)) | {
            Prefix(os.path.commonprefix(texts))
        }
    if len(val) > MAX_ATOMS:
        return V_TOP
    return val


def _depth(atom: Any) -> int:
    if isinstance(atom, Seq):
        return 1 + max((_depth(a) for a in atom.items), default=0)
    if isinstance(atom, Dict):
        return 1 + max((_depth(a) for a in atom.keys | atom.values), default=0)
    return 0


def seq(items: Iterable[Any]) -> Val:
    """A list whose elements are these atoms."""
    inner = _widen(frozenset(items))
    atom = Seq(inner)
    return V_TOP if _depth(atom) > MAX_DEPTH else frozenset({atom})


# ---- what a template reads


@dataclass
class Reads:
    """What a template, or a whole configuration, reads.

    `deps` are what the answer depends on beyond the template's text: `area:<id>` and
    the other registry kinds of an entity producer (`*` when the argument is not
    literal), `group:<id>` for a group whose members were followed, `registry`, `loader`.
    """

    entities: set[str] = field(default_factory=set)
    domains: set[str] = field(default_factory=set)
    all_states: bool = False
    opaque: set[str] = field(default_factory=set)
    deps: set[str] = field(default_factory=set)

    def merge(self, other: Reads) -> None:
        self.entities |= other.entities
        self.domains |= other.domains
        self.all_states = self.all_states or other.all_states
        self.opaque |= other.opaque
        self.deps |= other.deps

    def snapshot(self) -> tuple[Any, ...]:
        return (
            frozenset(self.entities),
            frozenset(self.domains),
            self.all_states,
            frozenset(self.opaque),
            frozenset(self.deps),
        )

    def contains(
        self, entities: Iterable[str], domains: Iterable[str], all_states: bool
    ) -> bool:
        """Whether observed reads (RenderInfo's) are within these."""
        if self.all_states:
            return True
        if all_states:
            return False
        return all(d in self.domains for d in domains) and all(
            e in self.entities or e.split(".", 1)[0] in self.domains for e in entities
        )


@dataclass(frozen=True)
class InputSpec:
    """A variable Home Assistant provides to a template.

    `value` is its atoms (an `Input` atom by default), `reads` what it carries, `ids`
    the entity ids it can name (None: any), and `attrs` known attributes.
    """

    reads: Reads = field(default_factory=Reads)
    ids: frozenset[str] | None = None
    attrs: Mapping[str, Val] = field(default_factory=dict)
    value: Val | None = None


Members = Callable[[str], Iterable[str]]


class Unsupported(Exception):
    """A construct the walk does not know."""


@dataclass
class _Macro:
    node: nodes.Macro | nodes.CallBlock
    caller: Val = EMPTY


class _Walk:
    """One analysis of one template, run to a fixed point."""

    def __init__(
        self,
        hass: HomeAssistant,
        env: TemplateEnvironment,
        inputs: Mapping[str, InputSpec],
        members: Members,
        open_names: bool,
    ) -> None:
        self.hass = hass
        self.env = env
        self.inputs = inputs
        self.members = members
        self.open_names = open_names
        # Names assigned before this point on every path; a name not yet assigned is
        # looked up in the render's variables, as jinja does.
        self.definite: list[set[str]] = [set()]
        self.branch = 0
        self.returned: dict[int, Val] = {}
        self.reads = Reads()
        self.vars: dict[str, Val] = {}
        self.ns: dict[tuple[int, str], Val] = {}
        self.macros: dict[int, _Macro] = {}
        self.modules: dict[str, dict[str, Val]] = {}
        self.layers: list[dict[str, Val]] = []
        self.macro_stack: list[int] = []
        self.memo: dict[tuple[Any, ...], Val] = {}
        self.loading: set[str] = set()
        self.parsed: dict[str, nodes.Template] = {}

    # ---- driving

    def run(self, tree: nodes.Template) -> Reads:
        for _ in range(MAX_PASSES):
            before = (
                self.reads.snapshot(),
                _freeze(self.vars),
                _freeze(self.ns),
                _freeze(self.returned),
            )
            self.memo.clear()
            self.definite = [set()]
            self.branch = 0
            self.body(tree.body)
            after = (
                self.reads.snapshot(),
                _freeze(self.vars),
                _freeze(self.ns),
                _freeze(self.returned),
            )
            if after == before:
                return self.reads
        self.opaque("a template whose values do not settle")
        return self.reads

    def opaque(self, why: str) -> None:
        self.reads.opaque.add(why)
        self.reads.all_states = True

    # ---- bindings

    def bind(self, name: str, val: Val) -> None:
        layer = self.layers[-1] if self.layers else self.vars
        layer[name] = _widen(layer.get(name, EMPTY) | val)

    def lookup(self, name: str) -> Val:
        out: Val = EMPTY
        bound = False
        for layer in [self.vars, *self.layers]:
            if name in layer:
                out |= layer[name]
                bound = True
        if bound and any(name in names for names in self.definite):
            return out
        if name in self.inputs:
            spec = self.inputs[name]
            self.reads.merge(spec.reads)
            return out | (
                spec.value if spec.value is not None else frozenset({Input(name)})
            )
        if name == "states":
            return out | {States()}
        if name == "self":
            return out | {SelfRef()}
        if name in self.env.globals:
            return out | {Fn("global", name)}
        # Any other name may be handed in by whoever runs the template, as plain data.
        return out | (V_DATA if self.open_names else EMPTY)

    def define(self, target: nodes.Node | str) -> None:
        """Mark the names a statement assigns as assigned on every later path."""
        if self.branch == 0:
            self.definite[-1] |= {target} if isinstance(target, str) else _names(target)

    def scoped(self, names: Iterable[str]) -> _Scope:
        return _Scope(self, set(names))

    def bind_target(self, target: nodes.Node, val: Val) -> None:
        if isinstance(target, nodes.Name):
            self.bind(target.name, val)
        elif isinstance(target, nodes.NSRef):
            for atom in self.lookup(target.name):
                if isinstance(atom, Ns):
                    key = (atom.key, target.attr)
                    self.ns[key] = _widen(self.ns.get(key, EMPTY) | val)
        elif isinstance(target, nodes.Tuple):
            parts = self.elements(val)
            for item in target.items:
                self.bind_target(item, parts)
        else:
            raise Unsupported(type(target).__name__)

    # ---- reads

    def read_ids(self, val: Val, *, closure: bool = False) -> None:
        """Record the reads of a value used as an entity id or a state."""
        for atom in val:
            match atom:
                case Text(value=v):
                    v = v.lower()
                    if valid_entity_id(v):
                        self.read_entity(v, closure=closure)
                case Prefix(prefix=p):
                    self.read_prefix(p.lower(), closure=closure)
                case StateOf(entity=e, domain=d):
                    if e is not None:
                        self.read_entity(e, closure=closure)
                    elif d is not None:
                        self.read_domain(d, closure=closure)
                    else:
                        self.reads.all_states = True
                case Seq(items=items):
                    self.read_ids(items, closure=closure)
                case Dict(keys=keys):
                    self.read_ids(keys, closure=closure)
                case Input(name=name, level=level):
                    spec = self.inputs.get(name, InputSpec())
                    self.reads.merge(spec.reads)
                    if level == "value" or spec.ids is None:
                        self.reads.all_states = True
                    else:
                        for e in spec.ids:
                            self.read_entity(e, closure=closure)
                case States():
                    self.reads.all_states = True
                case Domain(domain=d):
                    if d is None:
                        self.reads.all_states = True
                    else:
                        self.read_domain(d, closure=closure)
                case Top():
                    self.reads.all_states = True
                case _:
                    # A bound method, a number or a function is never an entity id.
                    pass

    def read_entity(self, entity_id: str, *, closure: bool) -> None:
        self.reads.entities.add(entity_id)
        if not closure:
            return
        seen = {entity_id}
        queue = [entity_id]
        while queue:
            current = queue.pop()
            found = list(self.members(current))
            if found:
                self.reads.deps.add(f"group:{current}")
            for member in found:
                member = member.lower()
                if valid_entity_id(member) and member not in seen:
                    seen.add(member)
                    self.reads.entities.add(member)
                    queue.append(member)

    def read_prefix(self, prefix: str, *, closure: bool = False) -> None:
        domain, dot, _ = prefix.partition(".")
        if dot and valid_domain(domain):
            self.read_domain(domain, closure=closure)
        else:
            self.reads.all_states = True

    def read_domain(self, domain: str, *, closure: bool) -> None:
        """A domain read; through `expand`, the members of its groups are read too."""
        self.reads.domains.add(domain)
        if closure:
            self.reads.deps.add(f"domain:{domain}")
            for entity_id in self.hass.states.async_entity_ids(domain):
                self.read_entity(entity_id, closure=True)

    def consume(self, val: Val) -> None:
        """A value used whole (iterated, counted, serialised): a states object reads all it holds."""
        for atom in val:
            match atom:
                case States():
                    self.reads.all_states = True
                case Domain(domain=d):
                    if d is None:
                        self.reads.all_states = True
                    else:
                        self.reads.domains.add(d)
                case Seq(items=items):
                    self.consume(items)
                case Dict(keys=keys, values=values):
                    self.consume(keys | values)
                case Top():
                    self.reads.all_states = True
                case _:
                    pass

    def truth(self, val: Val) -> None:
        """A value tested for truth: a states object counts what it holds, which reads it."""
        for atom in val:
            match atom:
                case States() | Top():
                    self.reads.all_states = True
                case Domain(domain=d):
                    if d is None:
                        self.reads.all_states = True
                    else:
                        self.reads.domains.add(d)
                case _:
                    pass

    def elements(self, val: Val) -> Val:
        """The atoms of the elements of a value that is iterated."""
        out: set[Any] = set()
        for atom in val:
            match atom:
                case Seq(items=items):
                    out |= items
                case Dict(keys=keys):
                    out |= keys
                case Text() | Prefix():
                    out.add(ANY_TEXT)
                case States():
                    self.reads.all_states = True
                    out.add(StateOf())
                case Domain(domain=d):
                    if d is None:
                        self.reads.all_states = True
                    else:
                        self.reads.domains.add(d)
                    out.add(StateOf(domain=d))
                case Input(name=name):
                    out.add(Input(name, "value"))
                case Loop(items=items):
                    out |= items
                case Other():
                    pass
                case _:
                    out.add(TOP)
        return _widen(frozenset(out))

    # ---- attributes

    def attr(self, val: Val, name: str) -> Val:
        out: set[Any] = set()
        for atom in val:
            out |= self.attr_atom(atom, name)
        return _widen(frozenset(out))

    def attr_atom(self, atom: Any, name: str) -> Val:
        match atom:
            case States():
                if "." in name:
                    self.read_ids(const(name))
                    return frozenset({StateOf(entity=name.lower())})
                if valid_domain(name):
                    return frozenset({Domain(name)})
                return EMPTY
            case Domain(domain=d):
                if d is None:
                    self.reads.all_states = True
                    return frozenset({StateOf()})
                entity = f"{d}.{name}"
                self.read_ids(const(entity))
                return frozenset({StateOf(entity=entity.lower())})
            case StateOf(entity=e, domain=d):
                return self.state_attr(e, d, name)
            case Input(name=var, level=level):
                spec = self.inputs.get(var, InputSpec())
                if level == "root" and name in spec.attrs:
                    return spec.attrs[name]
                if name == "entity_id" and level in ("root", "state"):
                    return frozenset({Input(var, "id")})
                if level == "root" and name in ("to_state", "from_state"):
                    return frozenset({Input(var, "state")})
                return frozenset({Input(var, "value")})
            case Dict(values=values):
                return values | {Method(name, frozenset({atom}))}
            case Seq(items=items):
                return frozenset({Method(name, frozenset({atom}))}) | (
                    items if name.isdigit() else EMPTY
                )
            case Ns(key=key):
                return self.ns.get((key, name), EMPTY) | self.ns.get(
                    (key, NS_ANY), EMPTY
                )
            case Module(name=module):
                return self.modules.get(module, {}).get(name, V_TOP)
            case Loop(items=items):
                if name in ("previtem", "nextitem"):
                    return items
                if name in ("cycle", "changed"):
                    return frozenset({Method(name, frozenset({atom}))})
                return V_OTHER
            case SelfRef():
                return frozenset({Fn("block", name)})
            case Text() | Prefix():
                return frozenset({Method(name, frozenset({atom}))})
            case Other():
                return frozenset({Method(name, frozenset({atom}))})
            case Top():
                return V_TOP
            case _:
                return V_TOP

    def state_attr(self, entity: str | None, domain: str | None, name: str) -> Val:
        if name == "entity_id":
            if entity is not None:
                return frozenset({Text(entity)})
            return frozenset({Prefix(f"{domain}." if domain else "")})
        if name == "domain":
            if entity is not None:
                return frozenset({Text(entity.split(".", 1)[0])})
            return frozenset({Text(domain)}) if domain else V_TEXT
        if name == "attributes":
            # A group lists its members here; any other attribute may hold any id.
            members = list(self.members(entity)) if entity is not None else []
            if entity is not None and members:
                self.reads.deps.add(f"group:{entity}")
            return frozenset(
                {Dict(V_TEXT, frozenset({TOP, *seq(Text(m) for m in members)}))}
            )
        if name in ("state", "name", "object_id", "state_with_unit"):
            return V_TEXT
        if name in ("as_dict", "format_state"):
            return frozenset({Method(name, V_TOP)})
        return V_OTHER | V_TEXT

    # ---- calls

    def call(
        self,
        callee: Val,
        args: list[Val],
        kwargs: dict[str, Val],
        extra: Val,
        node: nodes.Node,
    ) -> Val:
        out: set[Any] = set()
        for atom in callee:
            out |= self.call_atom(atom, args, kwargs, extra, node)
        return _widen(frozenset(out))

    def call_atom(
        self,
        atom: Any,
        args: list[Val],
        kwargs: dict[str, Val],
        extra: Val,
        node: nodes.Node,
    ) -> Val:
        match atom:
            case States():
                return self.apply("global", "states", args, kwargs, extra, node)
            case Fn(kind=kind, name=name):
                if kind == "block":
                    return V_TEXT
                return self.apply(kind, name, args, kwargs, extra, node)
            case MacroRef(key=key, returns=returns):
                return self.call_macro(key, args, kwargs, extra, returns=returns)
            case Returns(key=key):
                captured = frozenset().union(*args, *kwargs.values(), extra)
                self.returned[key] = _widen(self.returned.get(key, EMPTY) | captured)
                return V_OTHER
            case Method(name=name, base=base):
                return self.method(name, base, args, kwargs, extra)
            case Top() | Input():
                self.read_ids(atom_val(atom))
                self.opaque("a call of a value the walk does not know")
                return V_TOP
            case Text() | Prefix() | Other() | Seq() | Dict():
                # Plain data is not callable: the render stops here and gives nothing.
                return EMPTY
            case _:
                return V_TOP

    def method(
        self, name: str, base: Val, args: list[Val], kwargs: dict[str, Val], extra: Val
    ) -> Val:
        every = frozenset().union(*args, *kwargs.values(), extra)
        out: set[Any] = set()
        for atom in base:
            if isinstance(atom, Text) and all(isinstance(a, Text) for a in every):
                out |= self.text_method(atom.value, name, args)
            elif isinstance(atom, Text | Prefix):
                out |= _text_result(name)
            elif isinstance(atom, Seq):
                out |= atom.items | every if name in ("pop", "index") else V_TOP
            elif isinstance(atom, Dict):
                if name in ("get", "pop", "setdefault"):
                    out |= atom.values | (args[1] if len(args) > 1 else EMPTY)
                elif name in ("keys",):
                    out |= seq(atom.keys)
                elif name in ("values",):
                    out |= seq(atom.values)
                elif name in ("items",):
                    out |= seq(atom.keys | atom.values)
                else:
                    out.add(TOP)
            elif isinstance(atom, Loop):
                out |= every if name == "cycle" else V_OTHER
            elif isinstance(atom, Other):
                out |= V_OTHER | V_TEXT
            else:
                out.add(TOP)
        return frozenset(out)

    def text_method(self, text: str, name: str, args: list[Val]) -> Val:
        """A pure text method on known texts, computed."""
        texts = [sorted(a.value for a in arg if isinstance(a, Text)) for arg in args]
        combos: list[list[str]] = [[]]
        for options in texts:
            combos = [[*c, o] for c in combos for o in options][:MAX_TEXTS]
        pure = {
            "lower", "upper", "strip", "lstrip", "rstrip", "title", "capitalize",
            "replace", "split", "rsplit", "join", "format", "removeprefix",
            "removesuffix", "startswith", "endswith", "casefold", "swapcase",
            "zfill", "center", "ljust", "rjust", "partition", "rpartition",
        }  # fmt: skip
        if name not in pure:
            return _text_result(name)
        out: set[Any] = set()
        for combo in combos:
            if not fits(name, text, combo):
                out |= _text_result(name)
                continue
            try:
                result = getattr(text, name)(*combo)
            except Exception:  # whatever a known text raises, the result is opaque
                self.opaque(f"the text method `{name}` fails on a known text")
                return V_TOP
            out |= const(result)
        return frozenset(out)

    def call_macro(
        self,
        key: int,
        args: list[Val],
        kwargs: dict[str, Val],
        extra: Val,
        *,
        returns: bool = False,
    ) -> Val:
        macro = self.macros[key]
        node = macro.node
        memo = (key, tuple(args), tuple(sorted(kwargs.items())), extra, returns)
        if memo in self.memo:
            return self.memo[memo]
        # A recursive call sees this until the call settles: any text, or anything returned.
        self.memo[memo] = V_TOP if returns else V_TEXT
        deep = self.macro_stack.count(key) >= MAX_MACRO_DEPTH
        params = [a.name for a in node.args]
        layer: dict[str, Val] = {}
        defaults = list(node.defaults)
        offset = len(params) - len(defaults)
        for index, param in enumerate(params):
            if deep:
                layer[param] = V_TOP
                continue
            given = args[index] if index < len(args) else kwargs.get(param)
            value = given if given is not None else EMPTY
            if index >= offset:
                value |= self.expr(defaults[index - offset])
            if extra:
                value |= extra
            layer[param] = value or V_TOP
        layer["varargs"] = seq(frozenset().union(*args[len(params) :])) | extra
        layer["kwargs"] = frozenset(
            {Dict(const_keys(kwargs), frozenset().union(*kwargs.values(), extra))}
        )
        layer["caller"] = macro.caller
        if returns:
            layer["returns"] = frozenset({Returns(key)})
        self.layers.append(layer)
        self.macro_stack.append(key)
        branch, self.branch = self.branch, 0
        self.definite.append(set(layer))
        try:
            self.body(node.body)
        finally:
            self.definite.pop()
            self.branch = branch
            self.macro_stack.pop()
            self.layers.pop()
        result = (self.returned.get(key, EMPTY) | V_OTHER) if returns else V_TEXT
        self.memo[memo] = result
        return result

    # ---- names of the environment

    def apply(
        self,
        kind: str,
        name: str,
        args: list[Val],
        kwargs: dict[str, Val],
        extra: Val,
        node: nodes.Node,
    ) -> Val:
        """Run a global, filter or test by its row of `NAMES`; args[0] is the piped value."""
        table = {
            "global": self.env.globals,
            "filter": self.env.filters,
            "test": self.env.tests,
        }
        how = NAMES.get((kind, name))
        if how is None:
            for value in [*args, *kwargs.values(), extra]:
                self.read_ids(value)
            self.opaque(f"{kind} `{name}` is not in the reviewed table")
            return V_TOP
        if name not in table[kind]:
            # Not registered here (a limited environment): Home Assistant refuses it.
            return V_TOP
        every = (
            frozenset().union(*args, *kwargs.values(), extra)
            if args or kwargs or extra
            else EMPTY
        )
        if how == "special":
            return self.special(kind, name, args, kwargs, extra, node)
        if how == "bool":
            self.consume(every)
            return V_OTHER
        if how == "num":
            # A conversion hands back its argument or its default when it cannot convert.
            self.consume(every)
            return V_OTHER | every
        if how == "text":
            self.consume(every)
            computed = self.text_filter(name, args, kwargs)
            return computed if computed != V_TEXT else V_TEXT | every
        if how == "any":
            self.consume(every)
            return V_DATA
        if how == "same":
            if name in ("d", "default") and args:
                self.truth(args[0])  # with `boolean`, the value is tested for truth
            return every or V_TOP
        if how == "items":
            self.consume(every)
            parts: set[Any] = set()
            for arg in [*args, *kwargs.values(), extra]:
                parts |= self.elements(arg)
            if name in ("batch", "slice", "zip", "groupby", "dictsort", "items"):
                return seq(seq(parts) | parts)
            return seq(parts)
        if how == "item":
            self.consume(every)
            if len(args) == 1 and not kwargs:
                return self.elements(args[0]) or V_OTHER
            return self.elements(every) | every | V_OTHER
        if how == "state":
            subject = args[0] if args else extra or V_TOP
            self.read_ids(subject)
            if extra:
                self.read_ids(extra)
            return (
                V_TEXT
                if name in STATE_VALUE
                else (V_DATA if name == "state_attr_translated" else V_OTHER)
            )
        if how in ("expand", "distance"):
            for value in [*args, *kwargs.values(), extra]:
                self.read_ids(value, closure=how == "expand")
            if how == "distance":
                return V_OTHER
            return seq(self.states_of(every))
        if how == "produce":
            return self.produce(name, args, kwargs, extra)
        if how == "lookup":
            return self.lookup_registry(kind, name, args, kwargs, extra)
        if how == "registry":
            self.reads.deps.add("registry")
            self.consume(every)
            return V_OTHER if kind == "test" else V_DATA
        raise Unsupported(how)

    def states_of(self, val: Val) -> Val:
        """The state objects `expand` returns for a value it was handed."""
        out: set[Any] = set()
        for atom in val:
            match atom:
                case Text(value=v) if valid_entity_id(v.lower()):
                    out.add(StateOf(entity=v.lower()))
                case StateOf():
                    out.add(atom)
                case Seq(items=items):
                    out |= self.states_of(items)
                case Domain(domain=d):
                    out.add(StateOf(domain=d))
                case Prefix(prefix=p) if "." in p:
                    out.add(StateOf(domain=p.split(".", 1)[0]))
                case Other():
                    pass
                case _:
                    out.add(StateOf())
        # Members found through groups are states too.
        out |= {StateOf(entity=e) for e in self.reads.entities}
        return frozenset(out)

    def text_filter(self, name: str, args: list[Val], kwargs: dict[str, Val]) -> Val:
        """A text filter: computed on known texts, a known prefix kept where it survives."""
        if name in COMPUTED_FILTERS and (combos := self.literal_args(args, kwargs)):
            out: set[Any] = set()
            for combo, _ in combos:
                if not fits(name, str(combo[0]), [str(c) for c in combo[1:]]):
                    out |= V_TEXT
                    continue
                try:
                    out |= const(self.run_ha("filter", name, combo))
                except (
                    Exception
                ):  # whatever Home Assistant raises, the result is opaque
                    self.opaque(f"the filter `{name}` fails on a known text")
                    return V_TOP
            return frozenset(out)
        if name in ("lower", "string") and args and not kwargs and len(args) == 1:
            subject = args[0]
            if subject and all(isinstance(a, Prefix | Text) for a in subject):
                return frozenset(
                    Prefix(
                        (a.prefix if isinstance(a, Prefix) else a.value).lower()
                        if name == "lower"
                        else (a.prefix if isinstance(a, Prefix) else a.value)
                    )
                    for a in subject
                )
        return V_TEXT

    def literal_args(
        self, args: list[Val], kwargs: dict[str, Val]
    ) -> list[tuple[list[Any], dict[str, Any]]] | None:
        """Every combination of the known texts the arguments can be; None when one is not known."""
        options: list[list[Any]] = []
        for arg in args:
            texts = [a.value for a in arg if isinstance(a, Text)]
            if not arg or len(texts) != len(arg):
                return None
            options.append(sorted(texts))
        if kwargs:
            return None
        combos: list[list[Any]] = [[]]
        for opts in options:
            combos = [[*c, o] for c in combos for o in opts]
            if len(combos) > MAX_TEXTS:
                return None
        return [(c, {}) for c in combos]

    def run_ha(self, kind: str, name: str, args: list[Any]) -> Any:
        """Call Home Assistant's own function for a reviewed name with literal arguments."""
        table = {"global": self.env.globals, "filter": self.env.filters}[kind]
        func = table[name]
        passed = getattr(func, "jinja_pass_arg", None)
        if passed is jinja2.utils._PassArg.environment:
            return func(self.env, *args)
        if passed is jinja2.utils._PassArg.eval_context:
            return func(nodes.EvalContext(self.env), *args)
        if passed is not None:
            # Home Assistant's own wrappers discard the context.
            return func(None, *args)
        return func(*args)

    def produce(
        self, name: str, args: list[Val], kwargs: dict[str, Val], extra: Val
    ) -> Val:
        dep = PRODUCER_KIND[name]
        combos = self.literal_args(args, kwargs) if not extra else None
        if combos is None:
            self.reads.deps.add(f"{dep}:*")
            self.consume(frozenset().union(*args, *kwargs.values(), extra))
            return seq({Prefix("")})
        ids: set[Any] = set()
        for combo, _ in combos:
            self.reads.deps.add(f"{dep}:{combo[0] if combo else ''}")
            try:
                found = self.run_ha("global", name, combo)
            except Exception:
                continue
            ids |= {Text(str(e)) for e in found or ()}
        return seq(ids)

    def lookup_registry(
        self, kind: str, name: str, args: list[Val], kwargs: dict[str, Val], extra: Val
    ) -> Val:
        self.reads.deps.add("registry")
        combos = self.literal_args(args, kwargs) if not extra else None
        if combos is None:
            self.consume(frozenset().union(*args, *kwargs.values(), extra))
            return V_DATA
        out: set[Any] = set()
        for combo, _ in combos:
            try:
                out |= const(self.run_ha(kind, name, combo))
            except Exception:
                out.add(OTHER)
        return frozenset(out) or V_OTHER

    def special(
        self,
        kind: str,
        name: str,
        args: list[Val],
        kwargs: dict[str, Val],
        extra: Val,
        node: nodes.Node,
    ) -> Val:
        every = (
            frozenset().union(*args, *kwargs.values(), extra)
            if args or kwargs or extra
            else EMPTY
        )
        if name == "iif":
            self.truth(args[0] if args else extra)
            return frozenset().union(*args[1:], *kwargs.values(), extra) | V_OTHER
        if name == "dict":
            return frozenset(
                {
                    Dict(
                        const_keys(kwargs),
                        frozenset().union(
                            *kwargs.values(), extra, *(self.elements(a) for a in args)
                        ),
                    )
                }
            )
        if name == "combine":
            values: set[Any] = set()
            for atom in every:
                values |= atom.values if isinstance(atom, Dict) else {TOP}
            return frozenset({Dict(V_TEXT, frozenset(values))})
        if name == "range":
            return seq({OTHER})
        if name == "namespace":
            key = id(node)
            for attr_name, value in kwargs.items():
                self.ns[(key, attr_name)] = _widen(
                    self.ns.get((key, attr_name), EMPTY) | value
                )
            # A mapping handed in, or spread, sets attributes whose names are not known.
            spread: set[Any] = set(extra)
            for atom in frozenset().union(*args):
                if isinstance(atom, Dict):
                    spread |= atom.values
                elif not isinstance(atom, Other):
                    spread.add(TOP)
            if spread:
                self.ns[(key, NS_ANY)] = _widen(
                    self.ns.get((key, NS_ANY), EMPTY) | frozenset(spread)
                )
            return frozenset({Ns(key)})
        if name == "attr":
            subject = args[0] if args else V_TOP
            names = args[1] if len(args) > 1 else V_TOP
            out: set[Any] = set()
            for atom in names:
                if isinstance(atom, Text):
                    out |= self.attr(subject, atom.value)
                else:
                    self.read_ids(subject)
                    self.opaque("`attr` with a computed name")
                    out.add(TOP)
            return frozenset(out)
        if name == "as_function":
            subject = args[0] if args else extra
            return frozenset(
                MacroRef(a.key, returns=True) if isinstance(a, MacroRef) else a
                for a in subject
            )
        if name == "apply":
            subject = args[0] if args else V_TOP
            fn = args[1] if len(args) > 1 else V_TOP
            result = self.call(fn, [subject, *args[2:]], kwargs, extra, node)
            return V_OTHER if kind == "test" else result
        if name in ("map", "select", "reject", "selectattr", "rejectattr"):
            return self.higher(name, args, kwargs, extra, node)
        raise Unsupported(name)

    def higher(
        self,
        name: str,
        args: list[Val],
        kwargs: dict[str, Val],
        extra: Val,
        node: nodes.Node,
    ) -> Val:
        """`map`, `select`, `reject`, `selectattr` and `rejectattr` over a list."""
        subject = args[0] if args else V_TOP
        items = self.elements(subject)
        rest = args[1:]
        if extra:
            self.read_ids(extra)
            self.opaque(f"`{name}` with arguments spread from a value")
            return seq({TOP})
        if name == "map" and "attribute" in kwargs:
            out: set[Any] = set()
            for atom in kwargs["attribute"]:
                if isinstance(atom, Text):
                    out |= self.attr_path(items, atom.value)
                else:
                    self.opaque("`map` with a computed attribute")
                    out.add(TOP)
            return seq(out | kwargs.get("default", EMPTY))
        if name in ("selectattr", "rejectattr"):
            attr_names = rest[0] if rest else V_TOP
            projected: set[Any] = set()
            for atom in attr_names:
                if isinstance(atom, Text):
                    projected |= self.attr_path(items, atom.value)
                else:
                    self.opaque(f"`{name}` with a computed attribute")
                    projected.add(TOP)
            if len(rest) > 1:
                self.by_name(
                    "test", rest[1], [frozenset(projected), *rest[2:]], kwargs, node
                )
            else:
                self.truth(frozenset(projected))
            return seq(items)
        if not rest:
            self.truth(items)
            return seq(items)
        kind = "filter" if name == "map" else "test"
        result = self.by_name(kind, rest[0], [items, *rest[1:]], kwargs, node)
        return seq(result if name == "map" else items)

    def by_name(
        self,
        kind: str,
        names: Val,
        args: list[Val],
        kwargs: dict[str, Val],
        node: nodes.Node,
    ) -> Val:
        """Apply the filter or test a text names to each element."""
        out: set[Any] = set()
        for atom in names:
            if isinstance(atom, Text):
                out |= self.apply(kind, atom.value, args, kwargs, EMPTY, node)
            else:
                for value in args:
                    self.read_ids(value)
                self.opaque(f"a {kind} named by a computed value")
                out.add(TOP)
        return frozenset(out)

    def attr_path(self, val: Val, path: str) -> Val:
        for part in path.split("."):
            val = self.attr(val, part) if not part.isdigit() else self.elements(val)
        return val

    # ---- statements and expressions

    def body(self, items: list[nodes.Node]) -> None:
        for item in items:
            self.stmt(item)

    def stmt(self, node: nodes.Node) -> None:
        handler = STATEMENTS.get(type(node))
        if handler is None:
            if isinstance(node, nodes.Expr):
                self.expr(node)
                return
            self.opaque(f"a `{type(node).__name__}` statement the walk does not know")
            return
        handler(self, node)

    def expr(self, node: nodes.Node) -> Val:
        handler = EXPRESSIONS.get(type(node))
        if handler is None:
            self.opaque(f"a `{type(node).__name__}` expression the walk does not know")
            return V_TOP
        return handler(self, node)

    def call_args(
        self, node: nodes.Call | nodes.Filter | nodes.Test
    ) -> tuple[list[Val], dict[str, Val], Val]:
        args = [self.expr(a) for a in node.args]
        kwargs = {str(k.key): self.expr(k.value) for k in node.kwargs}
        extra: Val = EMPTY
        if node.dyn_args is not None:
            extra |= self.elements(self.expr(node.dyn_args))
        if node.dyn_kwargs is not None:
            dyn = self.expr(node.dyn_kwargs)
            for atom in dyn:
                extra |= atom.values if isinstance(atom, Dict) else {TOP}
        return args, kwargs, extra

    def load(self, name_val: Val) -> list[tuple[str, nodes.Template]]:
        """The parsed templates an import, include or extends names."""
        out: list[tuple[str, nodes.Template]] = []
        names: list[str] = []
        for atom in name_val:
            if isinstance(atom, Text):
                names.append(atom.value)
            elif isinstance(atom, Seq):
                names += [a.value for a in atom.items if isinstance(a, Text)]
                if any(not isinstance(a, Text) for a in atom.items):
                    self.opaque("a template loaded by a computed name")
            else:
                self.opaque("a template loaded by a computed name")
        self.reads.deps.add("loader")
        for name in names:
            if name in self.loading:
                continue
            # Parsed once per walk: a fresh tree each pass gives fresh macros, never settling.
            tree = self.parsed.get(name)
            if tree is None:
                try:
                    source, _, _ = self.env.loader.get_source(self.env, name)  # type: ignore[union-attr]
                    tree = self.env.parse(source)
                except jinja2.TemplateNotFound:
                    continue
                except jinja2.TemplateError:
                    self.opaque(f"the template `{name}` does not parse")
                    continue
                self.parsed[name] = tree
            out.append((name, tree))
        return out

    def run_loaded(self, name: str, tree: nodes.Template) -> None:
        self.loading.add(name)
        try:
            self.body(tree.body)
        finally:
            self.loading.discard(name)


class _Scope:
    """Names bound for a block, and assignments inside it not counted as on every path."""

    def __init__(self, walk: _Walk, names: set[str]) -> None:
        self.walk = walk
        self.names = names

    def __enter__(self) -> None:
        self.walk.definite.append(self.names)
        self.walk.branch += 1

    def __exit__(self, *exc: object) -> None:
        self.walk.branch -= 1
        self.walk.definite.pop()


def _names(target: nodes.Node) -> set[str]:
    return {n.name for n in target.find_all(nodes.Name)} | (
        {target.name} if isinstance(target, nodes.Name) else set()
    )


def atom_val(atom: Any) -> Val:
    return frozenset({atom})


def const_keys(kwargs: Mapping[str, Val]) -> Val:
    return frozenset(Text(k) for k in kwargs)


def _text_result(name: str) -> Val:
    if name in ("split", "rsplit", "partition", "rpartition", "splitlines"):
        return seq({ANY_TEXT})
    if name in ("startswith", "endswith", "isdigit", "count", "find", "index", "rfind"):
        return V_OTHER
    return V_TEXT


def _freeze(table: Mapping[Any, Val]) -> frozenset[tuple[Any, Val]]:
    return frozenset(table.items())


# ---- the statement and expression tables, one entry per jinja2 node class


def _s_output(w: _Walk, node: nodes.Output) -> None:
    for item in node.nodes:
        w.expr(item)


def _s_assign(w: _Walk, node: nodes.Assign) -> None:
    w.bind_target(node.target, w.expr(node.node))
    w.define(node.target)


def _s_assign_block(w: _Walk, node: nodes.AssignBlock) -> None:
    w.body(node.body)
    value: Val = V_TEXT
    if all(
        isinstance(b, nodes.Output)
        and all(isinstance(n, nodes.TemplateData) for n in b.nodes)
        for b in node.body
    ):
        text = "".join(n.data for b in node.body for n in b.nodes)  # type: ignore[attr-defined]
        value = frozenset({text_atom(text)})
    if node.filter is not None:
        value = _filter_chain(w, node.filter, value)
    w.bind_target(node.target, value)
    w.define(node.target)


def _filter_chain(w: _Walk, node: nodes.Filter, value: Val) -> Val:
    """A filter whose piped value is `value` (a filter block or a set block's filter)."""
    inner = (
        value
        if node.node is None
        else _filter_chain(w, node.node, value)
        if isinstance(node.node, nodes.Filter)
        else w.expr(node.node)
    )
    args, kwargs, extra = w.call_args(node)
    return w.apply("filter", node.name, [inner, *args], kwargs, extra, node)


def _s_for(w: _Walk, node: nodes.For) -> None:
    iterable = w.expr(node.iter)
    items = w.elements(iterable)
    w.bind_target(node.target, items)
    w.bind("loop", frozenset({Loop(items)}))
    if node.recursive:
        # loop(...) walks the body again over a new list; that list may be anything.
        w.bind("loop", frozenset({Fn("loop", "recursive")}))
        w.bind_target(node.target, V_TOP)
    with w.scoped(_names(node.target) | {"loop"}):
        if node.test is not None:
            w.truth(w.expr(node.test))
        w.body(node.body)
    with w.scoped(()):
        w.body(node.else_)


def _s_if(w: _Walk, node: nodes.If) -> None:
    w.truth(w.expr(node.test))
    with w.scoped(()):
        w.body(node.body)
        for branch in node.elif_:
            _s_if(w, branch)
        w.body(node.else_)


def _s_macro(w: _Walk, node: nodes.Macro) -> None:
    key = id(node)
    w.macros.setdefault(key, _Macro(node))
    w.bind(node.name, frozenset({MacroRef(key)}))
    w.define(node.name)


def _s_call_block(w: _Walk, node: nodes.CallBlock) -> None:
    key = id(node)
    w.macros.setdefault(key, _Macro(node))
    caller = frozenset({MacroRef(key)})
    call = node.call
    callee = w.expr(call.node)
    args, kwargs, extra = w.call_args(call)
    for atom in callee:
        if isinstance(atom, MacroRef):
            w.macros[atom.key].caller = w.macros[atom.key].caller | caller
    w.call(callee, args, kwargs, extra, call)


def _s_filter_block(w: _Walk, node: nodes.FilterBlock) -> None:
    w.body(node.body)
    _filter_chain(w, node.filter, V_TEXT)


def _s_with(w: _Walk, node: nodes.With) -> None:
    names: set[str] = set()
    for target, value in zip(node.targets, node.values, strict=True):
        w.bind_target(target, w.expr(value))
        names |= _names(target)
    with w.scoped(names):
        w.body(node.body)


def _s_block(w: _Walk, node: nodes.Block) -> None:
    w.body(node.body)


def _s_extends(w: _Walk, node: nodes.Extends) -> None:
    for name, tree in w.load(w.expr(node.template)):
        w.run_loaded(name, tree)


def _s_include(w: _Walk, node: nodes.Include) -> None:
    for name, tree in w.load(w.expr(node.template)):
        w.run_loaded(name, tree)


def _s_import(w: _Walk, node: nodes.Import) -> None:
    for name, tree in w.load(w.expr(node.template)):
        exports = _exports(w, name, tree)
        w.bind(node.target, frozenset({Module(name)}))
        w.modules.setdefault(name, {}).update(exports)
    w.define(node.target)


def _s_from_import(w: _Walk, node: nodes.FromImport) -> None:
    for name, tree in w.load(w.expr(node.template)):
        exports = _exports(w, name, tree)
        for item in node.names:
            source, alias = item if isinstance(item, tuple) else (item, item)
            w.bind(alias, exports.get(source, V_TOP))
    for item in node.names:
        w.define(item[1] if isinstance(item, tuple) else item)


def _exports(w: _Walk, name: str, tree: nodes.Template) -> dict[str, Val]:
    """Run an imported template in a layer of its own; what it defines is exported."""
    layer: dict[str, Val] = {}
    w.layers.append(layer)
    branch, w.branch = w.branch, 0
    w.definite.append(set())
    try:
        w.run_loaded(name, tree)
    finally:
        w.definite.pop()
        w.branch = branch
        w.layers.pop()
    return layer


def _s_expr_stmt(w: _Walk, node: nodes.ExprStmt) -> None:
    w.expr(node.node)


def _s_scope(w: _Walk, node: nodes.Scope) -> None:
    w.body(node.body)


def _s_overlay(w: _Walk, node: nodes.OverlayScope) -> None:
    w.consume(w.expr(node.context))
    w.body(node.body)


def _s_eval_context(w: _Walk, node: nodes.EvalContextModifier) -> None:
    for option in node.options:
        w.expr(option.value)


def _s_scoped_eval_context(w: _Walk, node: nodes.ScopedEvalContextModifier) -> None:
    _s_eval_context(w, node)
    w.body(node.body)


def _s_nothing(w: _Walk, node: nodes.Node) -> None:
    return None


STATEMENTS: Final[Mapping[type[nodes.Node], Callable[[_Walk, Any], None]]] = {
    nodes.Output: _s_output,
    nodes.Assign: _s_assign,
    nodes.AssignBlock: _s_assign_block,
    nodes.For: _s_for,
    nodes.If: _s_if,
    nodes.Macro: _s_macro,
    nodes.CallBlock: _s_call_block,
    nodes.FilterBlock: _s_filter_block,
    nodes.With: _s_with,
    nodes.Block: _s_block,
    nodes.Extends: _s_extends,
    nodes.Include: _s_include,
    nodes.Import: _s_import,
    nodes.FromImport: _s_from_import,
    nodes.ExprStmt: _s_expr_stmt,
    nodes.Scope: _s_scope,
    nodes.OverlayScope: _s_overlay,
    nodes.EvalContextModifier: _s_eval_context,
    nodes.ScopedEvalContextModifier: _s_scoped_eval_context,
    nodes.Break: _s_nothing,
    nodes.Continue: _s_nothing,
}


def _e_const(w: _Walk, node: nodes.Const) -> Val:
    return const(node.value)


def _e_template_data(w: _Walk, node: nodes.TemplateData) -> Val:
    return const(node.data)


def _e_name(w: _Walk, node: nodes.Name) -> Val:
    return w.lookup(node.name)


def _e_nsref(w: _Walk, node: nodes.NSRef) -> Val:
    return w.attr(w.lookup(node.name), node.attr)


def _e_list(w: _Walk, node: nodes.List | nodes.Tuple) -> Val:
    items: set[Any] = set()
    for item in node.items:
        items |= w.expr(item)
    return seq(items)


def _e_dict(w: _Walk, node: nodes.Dict) -> Val:
    keys: set[Any] = set()
    values: set[Any] = set()
    for pair in node.items:
        keys |= w.expr(pair.key)
        values |= w.expr(pair.value)
    return frozenset({Dict(_widen(frozenset(keys)), _widen(frozenset(values)))})


def _e_getattr(w: _Walk, node: nodes.Getattr) -> Val:
    return w.attr(w.expr(node.node), node.attr)


def _e_getitem(w: _Walk, node: nodes.Getitem) -> Val:
    base = w.expr(node.node)
    if isinstance(node.arg, nodes.Slice):
        _e_slice(w, node.arg)
        out: set[Any] = set()
        for atom in base:
            if isinstance(atom, Text | Prefix):
                out.add(ANY_TEXT)
            elif isinstance(atom, Seq):
                out.add(atom)
            else:
                w.consume(atom_val(atom))
                out.add(TOP)
        return frozenset(out)
    key = w.expr(node.arg)
    out = set()
    for atom in key:
        if isinstance(atom, Text):
            out |= w.attr(base, atom.value)
            continue
        for item in base:
            out |= _computed_item(w, item, atom)
    return _widen(frozenset(out))


def _computed_item(w: _Walk, base: Any, key: Any) -> Val:
    """`base[key]` when the key is not one known text."""
    match base:
        case States():
            if isinstance(key, Prefix) and "." in key.prefix:
                w.read_prefix(key.prefix.lower())
                return frozenset({StateOf(domain=key.prefix.split(".", 1)[0].lower())})
            if isinstance(key, Other):
                return EMPTY
            w.reads.all_states = True
            return frozenset({StateOf(), Domain(None)})
        case Domain(domain=d):
            # Any key is looked up as an object id of the domain, a number included.
            if d is None:
                w.reads.all_states = True
            else:
                w.reads.domains.add(d)
            return frozenset({StateOf(domain=d)})
        case Ns(key=ns):
            return frozenset().union(
                *(value for (k, _), value in w.ns.items() if k == ns)
            )
        case Seq(items=items):
            return items
        case Dict(values=values):
            return values
        case Text() | Prefix():
            return V_TEXT
        case StateOf() | Top():
            return V_TOP
        case _:
            return w.attr_atom(base, "\0computed")


def _e_slice(w: _Walk, node: nodes.Slice) -> Val:
    for part in (node.start, node.stop, node.step):
        if part is not None:
            w.expr(part)
    return V_OTHER


def _e_concat(w: _Walk, node: nodes.Concat) -> Val:
    return _concat(w, [w.expr(n) for n in node.nodes])


def _concat(w: _Walk, parts: list[Val]) -> Val:
    """The texts `a ~ b ~ ...` can be: computed for known texts, else their known prefix."""
    results: set[str] = {""}
    for index, part in enumerate(parts):
        texts = {a.value for a in part if isinstance(a, Text)}
        if part and len(texts) == len(part):
            results = {r + t for r in results for t in texts}
            if len(results) > MAX_TEXTS or any(len(r) > MAX_TEXT_LEN for r in results):
                for later in parts[index + 1 :]:
                    w.consume(later)
                common = os.path.commonprefix(sorted(results))
                return frozenset({Prefix(common[:MAX_TEXT_LEN])})
            continue
        # The first part not known exactly ends what is known.
        prefixes: set[str] = set()
        for atom in part:
            if isinstance(atom, Text):
                prefixes.add(atom.value)
            elif isinstance(atom, Prefix):
                prefixes.add(atom.prefix)
            else:
                prefixes.add("")
        for later in parts[index + 1 :]:
            w.consume(later)
        return frozenset(Prefix(r + p) for r in results for p in prefixes)
    return frozenset(text_atom(r) for r in results)


def _e_add(w: _Walk, node: nodes.Add) -> Val:
    left, right = w.expr(node.left), w.expr(node.right)
    out: set[Any] = set()
    if any(isinstance(a, Text | Prefix) for a in left):
        out |= _concat(
            w, [frozenset(a for a in left if isinstance(a, Text | Prefix)), right]
        )
    if any(isinstance(a, Seq) for a in left | right):
        out |= seq({i for a in left | right if isinstance(a, Seq) for i in a.items})
    if any(isinstance(a, Top | Input) for a in left | right):
        out.add(TOP)
    return frozenset(out) or V_OTHER


def _e_mod(w: _Walk, node: nodes.Mod) -> Val:
    left, right = w.expr(node.left), w.expr(node.right)
    w.consume(right)
    out: set[Any] = set()
    for atom in left:
        if isinstance(atom, Text) and "%" in atom.value:
            out.add(Prefix(atom.value.split("%", 1)[0]))
        elif isinstance(atom, Text | Prefix):
            out.add(atom if isinstance(atom, Prefix) else Prefix(atom.value))
        else:
            out.add(OTHER)
    return frozenset(out) or V_OTHER


def _e_binary(w: _Walk, node: nodes.BinExpr) -> Val:
    left, right = w.expr(node.left), w.expr(node.right)
    both = left | right
    if isinstance(node, nodes.Mul):
        # A list or a text repeated: the same elements, or any text.
        out: set[Any] = {a for a in both if isinstance(a, Seq)}
        if any(isinstance(a, Text | Prefix) for a in both):
            out.add(ANY_TEXT)
        if any(isinstance(a, Top | Input) for a in both):
            out.add(TOP)
        if out:
            return frozenset(out) | V_OTHER
    w.consume(both)
    return V_OTHER


def _e_and_or(w: _Walk, node: nodes.And | nodes.Or) -> Val:
    left = w.expr(node.left)
    w.truth(left)
    return left | w.expr(node.right)


def _e_unary(w: _Walk, node: nodes.UnaryExpr) -> Val:
    value = w.expr(node.node)
    if isinstance(node, nodes.Not):
        w.truth(value)
    else:
        w.consume(value)
    return V_OTHER


def _e_compare(w: _Walk, node: nodes.Compare) -> Val:
    values = [w.expr(node.expr)] + [w.expr(op.expr) for op in node.ops]
    for op, value in zip(node.ops, values[1:], strict=True):
        if op.op in ("in", "notin"):
            w.consume(value)
    # A state object compared with a text reads it; it was recorded when it was made.
    return V_OTHER


def _e_cond(w: _Walk, node: nodes.CondExpr) -> Val:
    w.truth(w.expr(node.test))
    out = w.expr(node.expr1)
    if node.expr2 is not None:
        out |= w.expr(node.expr2)
    return out | (EMPTY if node.expr2 is not None else V_OTHER)


def _e_call(w: _Walk, node: nodes.Call) -> Val:
    callee = w.expr(node.node)
    args, kwargs, extra = w.call_args(node)
    return w.call(callee, args, kwargs, extra, node)


def _e_filter(w: _Walk, node: nodes.Filter) -> Val:
    subject = w.expr(node.node) if node.node is not None else V_TEXT
    args, kwargs, extra = w.call_args(node)
    return w.apply("filter", node.name, [subject, *args], kwargs, extra, node)


def _e_test(w: _Walk, node: nodes.Test) -> Val:
    subject = w.expr(node.node)
    args, kwargs, extra = w.call_args(node)
    w.apply("test", node.name, [subject, *args], kwargs, extra, node)
    return V_OTHER


def _e_mark(w: _Walk, node: nodes.MarkSafe | nodes.MarkSafeIfAutoescape) -> Val:
    return w.expr(node.expr)


def _e_context(w: _Walk, node: nodes.Node) -> Val:
    # The whole render context: every variable, state objects included.
    w.opaque("a reference to the whole render context")
    return V_TOP


EXPRESSIONS: Final[Mapping[type[nodes.Node], Callable[[_Walk, Any], Val]]] = {
    nodes.Const: _e_const,
    nodes.TemplateData: _e_template_data,
    nodes.Name: _e_name,
    nodes.NSRef: _e_nsref,
    nodes.List: _e_list,
    nodes.Tuple: _e_list,
    nodes.Dict: _e_dict,
    nodes.Getattr: _e_getattr,
    nodes.Getitem: _e_getitem,
    nodes.Slice: _e_slice,
    nodes.Concat: _e_concat,
    nodes.Add: _e_add,
    nodes.Sub: _e_binary,
    nodes.Mul: _e_binary,
    nodes.Div: _e_binary,
    nodes.FloorDiv: _e_binary,
    nodes.Mod: _e_mod,
    nodes.Pow: _e_binary,
    nodes.And: _e_and_or,
    nodes.Or: _e_and_or,
    nodes.Not: _e_unary,
    nodes.Neg: _e_unary,
    nodes.Pos: _e_unary,
    nodes.Compare: _e_compare,
    nodes.CondExpr: _e_cond,
    nodes.Call: _e_call,
    nodes.Filter: _e_filter,
    nodes.Test: _e_test,
    nodes.MarkSafe: _e_mark,
    nodes.MarkSafeIfAutoescape: _e_mark,
    nodes.ContextReference: _e_context,
    nodes.DerivedContextReference: _e_context,
    nodes.EnvironmentAttribute: _e_context,
    nodes.ExtensionAttribute: _e_context,
    nodes.ImportedName: _e_context,
    nodes.InternalName: _e_context,
}

# Node classes that are neither statements nor expressions the walk evaluates on their own.
HELPER_NODES: Final = frozenset(
    {nodes.Keyword, nodes.Pair, nodes.Operand, nodes.Template}
)
# The abstract bases, never in a parsed tree.
ABSTRACT_NODES: Final = frozenset(
    {
        nodes.Node,
        nodes.Stmt,
        nodes.Expr,
        nodes.Helper,
        nodes.BinExpr,
        nodes.UnaryExpr,
        nodes.Literal,
    }
    | {getattr(nodes, "_FilterTestCommon")}  # noqa: B009 - jinja's private base of Filter and Test
)


def state_members(hass: HomeAssistant) -> Members:
    """The entities `expand` follows from an entity: a group's members, a zone's persons.

    Any entity that lists ids in its `entity_id` attribute is followed, which covers
    every group platform and over-approximates the rest.
    """

    def members(entity_id: str) -> list[str]:
        state = hass.states.get(entity_id)
        if state is None:
            return []
        found: list[str] = []
        for key in ("entity_id", "persons"):
            value = state.attributes.get(key)
            if isinstance(value, str):
                value = [value]
            if isinstance(value, list | tuple):
                found += [v for v in value if isinstance(v, str)]
        return found

    return members


# ---- the entry points


def environment(hass: HomeAssistant) -> TemplateEnvironment:
    """Home Assistant's template environment for this instance, made once."""
    key = "app_builder_template_environment"
    env = hass.data.get(key)
    if not isinstance(env, TemplateEnvironment):
        env = TemplateEnvironment(hass)
        hass.data[key] = env
    return env


def loader_generation(hass: HomeAssistant) -> str:
    """A digest of the custom templates the loader holds, so a reload is seen."""
    loader = environment(hass).loader
    sources = getattr(loader, "sources", None)
    return json.dumps(sorted(sources.items()) if isinstance(sources, Mapping) else None)


def analyze(
    hass: HomeAssistant,
    source: str,
    inputs: Mapping[str, InputSpec] | None = None,
    members: Members | None = None,
    *,
    open_names: bool = True,
) -> Reads:
    """What a template reads, statically; opaque and every state when it does not parse.

    `inputs` are the variables Home Assistant provides. With `open_names`, any other
    name may be handed in by whoever runs the template, as plain data.
    """
    env = environment(hass)
    try:
        tree = env.parse(source)
    except Exception:  # a TemplateError, or a parser that gives up
        reads = Reads()
        reads.opaque.add("a template that does not parse")
        reads.all_states = True
        return reads
    walk = _Walk(hass, env, inputs or {}, members or state_members(hass), open_names)
    try:
        return walk.run(tree)
    except Unsupported as err:
        walk.opaque(f"a construct the walk does not know: {err}")
    except RecursionError:
        walk.opaque("a template nested too deeply to walk")
    except Exception as err:  # an analysis that fails reads every state
        walk.opaque(f"the analysis failed ({type(err).__name__})")
    return walk.reads
