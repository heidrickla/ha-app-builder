"""The judge the add-on's HA broker asks before an operation runs for an app.

It is the integration's own judge, with no second copy: a read is judged by `read_refusal`,
a call by `check_call`, and an owned automation or script by the run-entry gate's verdict
(`owned.verdict`) over the app's whole audience. A helper an app owns acts on nothing, so
its configuration is not judged. A change to an item the app does not own (`foreign`: an
overwrite, a removal or a rename of it) needs an admin grant on every entity it names, and
what the item does now and would do after is judged as the app's own.

An operation that would be refused comes back with what a grant would cover: the items to
add to the manifest's reads and calls, and the sensitive items to list and grant. They are
what the refusing checks found (`rules.Needs`), with areas, devices, labels, floors, groups
and templates already resolved by those checks, and the operation is judged again with them
granted: what that finds joins them, until it runs. A sensitive item is granted for the app's
whole audience: one whose grants name only some of those users is granted again for all of
them, and the answer names the audience (`needs.users`) each grant must cover. When no grant
would let it run, the answer has no needs, only the problems.
"""

from __future__ import annotations

import copy
from collections.abc import Mapping
from typing import TYPE_CHECKING, Any, Final

from homeassistant.core import HomeAssistant
from homeassistant.util import dt as dt_util

from . import owned, rules
from .enforce import check_call, granted_items, read_needs, read_refusal
from .errors import AppError

if TYPE_CHECKING:
    from .manager import AppManager

ROWS: Final = ("reads", "calls", "sensitive")
# The most times an operation is judged again with what was found granted.
MAX_ROUNDS: Final = 4


def _record(msg: Mapping[str, Any]) -> dict[str, Any]:
    """The app as the operation would run for it: its manifest, grants and audience."""
    manifest = copy.deepcopy(dict(msg["manifest"]))
    access = manifest.get("access")
    manifest["access"] = dict(access) if isinstance(access, Mapping) else {}
    return {
        "app_id": msg["app_id"],
        "manifest": manifest,
        "grants": [dict(g) for g in msg["grants"]],
        "access": msg["access"],
        "users": list(msg["users"]),
        "owned": [dict(o) for o in msg.get("owned", [])],
    }


def _with(
    record: Mapping[str, Any], needs: rules.Needs, by: str, users: frozenset[str]
) -> dict[str, Any]:
    """`record` with `needs` added to its rows, and each sensitive one granted by `by` for
    `users`: an item with no grant gets one for everyone, and one whose grants cover only
    some of `users` has them replaced by one for their users and all of `users`."""
    out = copy.deepcopy(dict(record))
    access = out["manifest"]["access"]
    for row, items in needs.rows().items():
        listed = list(access.get(row, []))
        listed += [i for i in items if i not in listed]
        access[row] = listed
    covered = granted_items(out, users)
    at = dt_util.utcnow().isoformat()
    for item in sorted(needs.sensitive - covered):
        scoped = [g for g in out["grants"] if g["item"] == item]
        grant: dict[str, Any] = {"item": item, "by": by, "at": at}
        if scoped:
            named = set(users).union(*(g.get("users") or [] for g in scoped))
            grant["users"] = sorted(named)
            out["grants"] = [g for g in out["grants"] if g["item"] != item]
        out["grants"].append(grant)
    return out


def _answer(needs: rules.Needs, users: frozenset[str]) -> dict[str, Any]:
    """The needs as the answer carries them: with the audience the grants must cover when
    there is a sensitive item to grant."""
    out: dict[str, Any] = needs.rows()
    if needs.sensitive:
        out["users"] = sorted(users)
    return out


async def _problems(
    hass: HomeAssistant,
    manager: AppManager,
    record: Mapping[str, Any],
    effect: Mapping[str, Any],
) -> tuple[list[str], rules.Needs | None]:
    """Why the effect may not run for the app's audience, and what a grant would cover (None
    when a problem is one no grant clears)."""
    users = await owned.audience(hass, record, manager.may_open)
    kind = effect["kind"]
    if kind == "read":
        entity_id = effect["entity_id"]
        refusal = read_refusal(hass, record, entity_id, users)
        if refusal is None:
            return [], rules.Needs()
        return [refusal[1]], read_needs(hass, record, entity_id, users)
    if kind == "call":
        domain, _, service = effect["service"].partition(".")
        try:
            await check_call(
                hass,
                record,
                domain,
                service,
                dict(effect.get("data", {})),
                dict(effect.get("target", {})),
                [],
                users=users,
            )
        except AppError as err:
            return [err.message], err.needs
        return [], rules.Needs()
    if kind == "foreign":
        return await _foreign(hass, manager, record, effect, users)
    # An owned entity: an automation or a script is judged as the gate judges its run.
    domain = effect["domain"]
    if domain not in ("automation", "script"):
        return [], rules.Needs()
    config = dict(effect["config"])
    entity_id = effect["entity_id"]
    unique_id = str(config.get("id") or entity_id.partition(".")[2])
    analysis = await owned.analyze_config(hass, domain, unique_id, entity_id, config)
    found = await owned.verdict(hass, record, analysis, users)
    return found.problems, found.needs


async def _foreign(
    hass: HomeAssistant,
    manager: AppManager,
    record: Mapping[str, Any],
    effect: Mapping[str, Any],
    users: frozenset[str],
) -> tuple[list[str], rules.Needs | None]:
    """A change to an item the app does not own: each entity it names needs an admin grant,
    and the item's configuration now and after the change is judged as the app's own."""
    access = record["manifest"]["access"]
    granted = granted_items(record, users)
    named = {effect["entity_id"], *filter(None, [effect.get("new_entity_id")])}
    ungranted = {
        item
        for item in named
        if not (item in access.get("sensitive", []) and item in granted)
    }
    problems = [
        f"`{item}` is not the app's: changing it needs an admin grant on `{item}`"
        for item in sorted(ungranted)
    ]
    needs: rules.Needs | None = rules.Needs(sensitive=ungranted)
    for key in ("current", "config"):
        config = effect.get(key)
        if isinstance(config, Mapping):
            found, more = await _problems(
                hass,
                manager,
                record,
                {
                    "kind": "owned",
                    "domain": effect["domain"],
                    "entity_id": effect["entity_id"],
                    "config": config,
                },
            )
            problems += found
            if found:
                needs = None if needs is None or more is None else _joined(needs, more)
    return problems, needs


def _joined(a: rules.Needs, b: rules.Needs) -> rules.Needs:
    out = rules.Needs(set(a.reads), set(a.calls), set(a.sensitive))
    out.merge(b)
    return out


async def async_judge(
    hass: HomeAssistant, manager: AppManager, msg: Mapping[str, Any], by: str
) -> dict[str, Any]:
    """The answer to `app_builder/admin/judge`: whether the effect may run, and if not, what
    a grant would cover. The needs are granted and the effect judged again, so needs come
    back only when granting exactly them lets the effect run."""
    record = _record(msg)
    effect = msg["effect"]
    users = await owned.audience(hass, record, manager.may_open)
    problems, needs = await _problems(hass, manager, record, effect)
    none = rules.Needs().rows()
    if not problems:
        return {"allowed": True, "needs": none, "problems": []}
    judged = {"allowed": False, "needs": none, "problems": problems}
    total = rules.Needs()
    for _ in range(MAX_ROUNDS):
        if needs is None or total.covers(needs):
            return judged
        total.merge(needs)
        trial = _with(record, total, by, users)
        again, needs = await _problems(hass, manager, trial, effect)
        if not again:
            return {
                "allowed": False,
                "needs": _answer(total, users),
                "problems": problems,
            }
    return judged
