"""The one cut made to what reaches an app: the access token of a camera or an image.

A state is cut as the add-on's `ha::strip_tokens` cuts it for the builder
(`addon/crates/ha/src/tokens.rs`): the `access_token` attribute, and the `token` query
parameter of a text `entity_picture` and `entity_picture_local`. Every other attribute
passes as Home Assistant reports it. A service response is free data a script or an
integration composes, so it is cut by value: every live token of a camera or an image.
"""

from __future__ import annotations

from collections.abc import Mapping
from typing import Any, Final

from homeassistant.core import HomeAssistant, State

# The attributes that hold an address Home Assistant signs with the access token.
PICTURES: Final = ("entity_picture", "entity_picture_local")
# The components whose entities keep their recent access tokens in `access_tokens`
# (`camera/__init__.py`, `image/__init__.py`), by the key of their `EntityComponent`.
TOKEN_COMPONENTS: Final = ("camera", "image")
HEX: Final = frozenset(b"0123456789abcdefABCDEF")


def strip_tokens(attributes: Mapping[str, Any]) -> dict[str, Any]:
    """The attributes without the access token: `access_token` dropped, and the `token`
    query parameter taken off a text `entity_picture` and `entity_picture_local`, keeping
    the other parameters in their order and dropping a `?` left with none."""
    out = {k: v for k, v in attributes.items() if k != "access_token"}
    for key in PICTURES:
        if isinstance(address := out.get(key), str):
            out[key] = _without_token(address)
    return out


def app_state(state: State) -> dict[str, Any]:
    """A state as an app receives it: `State.as_dict()` with the access token cut."""
    out = dict(state.as_dict())
    out["attributes"] = strip_tokens(state.attributes)
    return out


def live_tokens(hass: HomeAssistant) -> set[str]:
    """Every access token a camera or an image holds now."""
    found: set[str] = set()
    for key in TOKEN_COMPONENTS:
        component = hass.data.get(key)
        for entity in getattr(component, "entities", ()):
            found.update(t for t in getattr(entity, "access_tokens", ()) if t)
    return found


def without_live_tokens(hass: HomeAssistant, value: Any) -> Any:
    """A service response with every live camera or image token taken out of its texts."""
    tokens = sorted(live_tokens(hass), key=len, reverse=True)
    if not tokens:
        return value

    def cut(node: Any) -> Any:
        if isinstance(node, str):
            for token in tokens:
                node = node.replace(token, "")
            return node
        if isinstance(node, Mapping):
            return {cut(k): cut(v) for k, v in node.items()}
        if isinstance(node, list | tuple):
            return [cut(v) for v in node]
        return node

    return cut(value)


def _without_token(address: str) -> str:
    head, hashed, fragment = address.partition("#")
    path, asked, query = head.partition("?")
    if not asked:
        return address
    kept = [
        part
        for part in query.split("&")
        if part and _decoded(part.partition("=")[0]) != "token"
    ]
    out = path
    if kept:
        out += "?" + "&".join(kept)
    if hashed:
        out += "#" + fragment
    return out


def _decoded(name: str) -> str:
    """A query name as the server reads it, each `%XX` a byte, so `%74oken` is `token` too."""
    raw = name.encode()
    out = bytearray()
    i = 0
    while i < len(raw):
        pair = raw[i + 1 : i + 3]
        if raw[i] == ord("%") and len(pair) == 2 and all(b in HEX for b in pair):
            out.append(int(pair, 16))
            i += 3
        else:
            out.append(raw[i])
            i += 1
    return out.decode("utf-8", "replace")
