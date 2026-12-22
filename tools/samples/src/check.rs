//! The rules of `samples/SCHEMA.md` that types alone cannot hold: real services, least access,
//! sensitive grants, and a preview that only does what its manifest allows.

use crate::catalogue::Catalogue;
use crate::expr;
use crate::model::{
    Action, Card, CategoryFile, Check, Grant, Op, Outcome, Preview, Sample, Widget,
};
use manifest_rules::{
    Access, MOBILE_APP, access_errors, grant_errors, markup_ok, requires_errors, service_fields,
    target_ok,
};
use serde_json::{Map, Value};
use std::collections::BTreeSet;

mod widgets;

/// Category ids in library order.
pub const CATEGORIES: &[&str] = &[
    "lighting",
    "climate",
    "energy",
    "security",
    "presence",
    "appliances",
    "media",
    "garden",
    "pets",
    "family",
    "vehicles",
    "network",
    "maintenance",
    "dashboards",
    "tools",
    "limits",
];

const FILTERS: &[&str] = &["mmss", "hm", "fixed0", "fixed1", "fixed2", "pct", "onoff"];
const RESERVED: &[&str] = &["input", "item"];
const WEATHER: &[&str] = &[
    "clear-night",
    "cloudy",
    "exceptional",
    "fog",
    "hail",
    "lightning",
    "lightning-rainy",
    "partlycloudy",
    "pouring",
    "rainy",
    "snowy",
    "snowy-rainy",
    "sunny",
    "windy",
    "windy-variant",
];

pub struct Ctx<'a> {
    pub cat: &'a Catalogue,
    pub icons: &'a BTreeSet<String>,
}

fn is_ident(s: &str) -> bool {
    let mut c = s.chars();
    c.next()
        .is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
        && c.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn is_kebab(s: &str) -> bool {
    !s.is_empty()
        && s.split('-').all(|p| {
            !p.is_empty()
                && p.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

/// The state keys a text names through `{key}`, `{key|filter}` and `{=expr}`.
fn text_refs(s: &str) -> Result<BTreeSet<String>, String> {
    let mut refs = BTreeSet::new();
    let mut rest = s;
    while let Some(open) = rest.find(['{', '}']) {
        if rest.as_bytes()[open] == b'}' {
            return Err(format!("unmatched `}}` in {s:?}"));
        }
        let after = &rest[open + 1..];
        let close = after
            .find('}')
            .ok_or_else(|| format!("unclosed `{{` in {s:?}"))?;
        let inner = after[..close].trim();
        if inner.contains('{') {
            return Err(format!("nested `{{` in {s:?}"));
        }
        if let Some(e) = inner.strip_prefix('=') {
            // `{=expr|filter}`: a trailing known filter, which `||` never is.
            let e = match e.rsplit_once('|') {
                Some((head, f)) if FILTERS.contains(&f.trim()) && !head.ends_with('|') => head,
                _ => e,
            };
            refs.extend(expr::names(e).map_err(|err| format!("{{={e}}}: {err}"))?);
        } else {
            let (key, filter) = match inner.split_once('|') {
                Some((k, f)) => (k.trim(), Some(f.trim())),
                None => (inner, None),
            };
            if !is_ident(key) {
                return Err(format!("`{{{inner}}}` is not a state key"));
            }
            if let Some(f) = filter
                && !FILTERS.contains(&f)
            {
                return Err(format!("unknown filter `{f}` in {s:?}"));
            }
            refs.insert(key.to_string());
        }
        rest = &after[close + 1..];
    }
    Ok(refs)
}

struct Version<'a> {
    access: &'a Access,
    grant: Option<&'a Grant>,
    requires: &'a [String],
    checks: &'a [Check],
    preview: Option<&'a Preview>,
}

struct Walk<'a, 'c> {
    ctx: &'a Ctx<'c>,
    access: &'a Access,
    state: &'a Map<String, Value>,
    errs: Vec<String>,
    used_calls: BTreeSet<String>,
    path: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Any,
    Bool,
    Number,
    Text,
    Checklist,
    Dates,
    Schedule,
    Names,
}

impl Walk<'_, '_> {
    fn err(&mut self, msg: impl std::fmt::Display) {
        self.errs.push(format!("{}: {msg}", self.path));
    }

    fn key(&mut self, key: &str, kind: Kind) {
        let Some(v) = self.state.get(key) else {
            self.err(format!("state has no key `{key}`"));
            return;
        };
        let mut problem = None;
        let ok = match kind {
            Kind::Any => true,
            Kind::Bool => v.is_boolean(),
            Kind::Number => v.is_number(),
            Kind::Text => v.is_string(),
            Kind::Checklist => v.as_array().is_some_and(|items| {
                items.iter().all(|i| {
                    i.get("text").is_some_and(Value::is_string)
                        && i.get("done").is_some_and(Value::is_boolean)
                        && i.as_object().is_some_and(|o| o.len() == 2)
                })
            }),
            Kind::Dates => v.as_array().is_some_and(|items| {
                items.iter().all(|i| {
                    i.get("name").is_some_and(Value::is_string)
                        && i.get("date").and_then(Value::as_str).is_some_and(is_date)
                        && i.as_object().is_some_and(|o| o.len() == 2)
                })
            }),
            Kind::Names => v
                .as_array()
                .is_some_and(|items| items.iter().all(Value::is_string)),
            Kind::Schedule => {
                problem = widgets::schedule_problem(v);
                problem.is_none()
            }
        };
        if !ok {
            let want = match kind {
                Kind::Any => "",
                Kind::Bool => "a boolean",
                Kind::Number => "a number",
                Kind::Text => "a string",
                Kind::Checklist => "an array of { text, done }",
                Kind::Dates => "an array of { name, date: YYYY-MM-DD }",
                Kind::Names => "an array of strings",
                Kind::Schedule => "a valid schedule",
            };
            self.err(match problem {
                Some(p) => format!("state `{key}` must be {want}: {p}"),
                None => format!("state `{key}` must be {want}"),
            });
        }
    }

    fn text(&mut self, s: &str) {
        match text_refs(s) {
            Ok(refs) => {
                for r in refs {
                    self.key(&r, Kind::Any);
                }
            }
            Err(e) => self.err(e),
        }
    }

    fn opt_text(&mut self, s: Option<&String>) {
        if let Some(s) = s {
            self.text(s);
        }
    }

    fn expr(&mut self, e: &str) {
        match expr::names(e) {
            Ok(names) => {
                for n in names {
                    self.key(&n, Kind::Any);
                }
            }
            Err(err) => self.err(format!("`={e}`: {err}")),
        }
    }

    fn cond(&mut self, c: Option<&Value>) {
        match c {
            None | Some(Value::Bool(_)) => {}
            Some(Value::String(s)) => {
                if let Some(e) = s.strip_prefix('=') {
                    self.expr(e);
                } else if let Some(k) = s.strip_prefix("!$").or_else(|| s.strip_prefix('$')) {
                    self.key(k, Kind::Any);
                } else {
                    self.err(format!(
                        "condition {s:?} must be `$key`, `!$key`, `=expr` or a boolean"
                    ));
                }
            }
            Some(v) => self.err(format!("condition {v} must be a string or a boolean")),
        }
    }

    /// A value that is shown: a literal, `$key`, `=expr` or text with `{...}`.
    fn value(&mut self, v: &Value, numeric: bool) {
        match v {
            Value::Number(_) => {}
            Value::String(s) if s.starts_with('$') => {
                self.key(&s[1..], if numeric { Kind::Number } else { Kind::Any });
            }
            Value::String(s) if s.starts_with('=') => self.expr(&s[1..]),
            Value::String(s) if !numeric => self.text(s),
            Value::Bool(_) if !numeric => {}
            other => self.err(format!(
                "value {other} must be {}",
                if numeric {
                    "a number, `$key` or `=expr`"
                } else {
                    "text, a number, `$key` or `=expr`"
                }
            )),
        }
    }

    fn icon(&mut self, icon: &str) {
        if !self.ctx.icons.contains(icon) {
            self.err(format!("unknown icon `{icon}`"));
        }
    }

    fn bind(&mut self, key: &str, kind: Kind) {
        if key.starts_with('$') {
            self.err(format!("bind `{key}` names the key without `$`"));
            return;
        }
        self.key(key, kind);
    }

    fn data_value(&mut self, v: &Value, reserved: &[&str]) {
        match v {
            Value::String(s) if s.starts_with('$') => {
                let k = &s[1..];
                if RESERVED.contains(&k) {
                    if !reserved.contains(&k) {
                        self.err(format!("`${k}` only means something in a checklist action"));
                    }
                } else {
                    self.key(k, Kind::Any);
                }
            }
            Value::String(s) if s.starts_with('=') => self.expr(&s[1..]),
            Value::String(s) => self.text(s),
            Value::Array(items) => {
                for i in items {
                    self.data_value(i, reserved);
                }
            }
            Value::Object(map) => {
                for i in map.values() {
                    self.data_value(i, reserved);
                }
            }
            _ => {}
        }
    }

    fn action(&mut self, a: &Action, reserved: &[&str]) {
        if let Some(call) = &a.call {
            if !self.access.calls.contains(call) {
                self.err(format!(
                    "action calls `{call}`, which is not in access.calls"
                ));
            }
            self.used_calls.insert(call.clone());
            let targets: Vec<String> = a
                .target
                .as_ref()
                .into_iter()
                .flat_map(|t| t.items())
                .map(str::to_string)
                .collect();
            for t in &targets {
                if let Err(e) = target_ok(self.ctx.cat, self.access, call, t) {
                    self.err(e);
                }
            }
            if let Some(data) = &a.data {
                let fields = service_fields(self.ctx.cat, call);
                for (k, v) in data {
                    if let Some(fields) = &fields
                        && !fields.iter().any(|f| f == k)
                    {
                        self.err(format!("`{call}` has no field `{k}`"));
                    }
                    self.data_value(v, reserved);
                }
            }
        } else if a.target.is_some() || a.data.is_some() {
            self.err("an action with `target` or `data` needs a `call`");
        }
        if a.call.is_none() && a.ops.is_empty() && a.toast.is_none() {
            self.err("an action does nothing: give it a call, ops or a toast");
        }
        for op in &a.ops {
            self.op(op);
        }
        self.opt_text(a.toast.as_ref());
    }

    fn op(&mut self, op: &Op) {
        let verbs = [
            op.set.is_some(),
            op.toggle.is_some(),
            op.add.is_some(),
            op.clear_done.is_some(),
        ];
        if verbs.iter().filter(|v| **v).count() != 1 {
            self.err("an op needs exactly one of set, toggle, add, clear_done");
            return;
        }
        if let Some(k) = &op.set {
            self.key(k, Kind::Any);
            match &op.to {
                None => self.err(format!("set `{k}` needs `to`")),
                Some(Value::String(s)) if s.starts_with('$') => self.key(&s[1..], Kind::Any),
                Some(Value::String(s)) if s.starts_with('=') => self.expr(&s[1..]),
                Some(_) => {}
            }
        } else if op.to.is_some() {
            self.err("`to` belongs to a set op");
        }
        if let Some(k) = &op.toggle {
            self.key(k, Kind::Bool);
        }
        if let Some(k) = &op.add {
            self.key(k, Kind::Number);
            if op.by.is_none() {
                self.err(format!("add `{k}` needs `by`"));
            }
        } else if op.by.is_some() || op.min.is_some() || op.max.is_some() {
            self.err("`by`, `min` and `max` belong to an add op");
        }
        if let Some(k) = &op.clear_done {
            self.key(k, Kind::Checklist);
        }
    }

    fn opt_action(&mut self, a: Option<&Action>, reserved: &[&str]) {
        if let Some(a) = a {
            self.action(a, reserved);
        }
    }

    fn card(&mut self, card: &Card) {
        self.opt_text(card.title.as_ref());
        self.cond(card.show.as_ref());
        if card.widgets.is_empty() {
            self.err("a card has no widgets");
        }
        let base = self.path.clone();
        for (i, w) in card.widgets.iter().enumerate() {
            self.path = format!("{base}.widgets[{i}]");
            self.widget(w);
        }
        self.path = base;
    }

    fn condition(&mut self, c: &str) {
        if let Some(k) = c.strip_prefix('$') {
            self.key(k, Kind::Any);
            if let Some(v) = self.state.get(k).and_then(Value::as_str)
                && !WEATHER.contains(&v)
            {
                self.err(format!("state `{k}` is not a weather condition"));
            }
        } else if !WEATHER.contains(&c) {
            self.err(format!("`{c}` is not a Home Assistant weather condition"));
        }
    }

    fn widget(&mut self, w: &Widget) {
        match w {
            Widget::Thermostat {
                label,
                current,
                bind,
                min,
                max,
                step,
                unit,
                mode,
                hvac,
                sub,
                presets,
                action,
                show,
            } => {
                self.text(label);
                self.value(current, true);
                self.bind(bind, Kind::Number);
                self.range(*min, *max);
                if *step <= 0.0 {
                    self.err("step must be above 0");
                }
                self.text(unit);
                if let Some(m) = mode {
                    self.text(m);
                }
                self.thermostat_extras(hvac.as_ref(), sub.as_ref(), presets.as_ref());
                self.opt_action(action.as_ref(), &[]);
                self.cond(show.as_ref());
            }
            Widget::Flow {
                nodes,
                links,
                unit,
                threshold,
                devices,
                show,
            } => {
                self.cond(show.as_ref());
                self.opt_text(unit.as_ref());
                self.flow_devices(devices, *threshold, nodes);
                let mut ids = BTreeSet::new();
                let mut positions = BTreeSet::new();
                for n in nodes {
                    if !ids.insert(n.id.as_str()) {
                        self.err(format!("flow node `{}` appears twice", n.id));
                    }
                    if !positions.insert(n.pos) {
                        self.err(format!("two flow nodes share {:?}", n.pos));
                    }
                    self.icon(&n.icon);
                    self.text(&n.label);
                    self.value(&n.value, false);
                    self.opt_text(n.unit.as_ref());
                }
                if !positions.contains(&crate::model::Pos::Center) || nodes.len() < 2 {
                    self.err("a flow needs a center node and at least one other");
                }
                for l in links {
                    for end in [&l.from, &l.to] {
                        if !ids.contains(end.as_str()) {
                            self.err(format!("flow link names unknown node `{end}`"));
                        }
                    }
                    self.value(&l.value, true);
                }
            }
            Widget::Heatmap {
                rows,
                columns,
                values,
                unit,
                show,
            } => {
                self.cond(show.as_ref());
                self.text(unit);
                if rows.is_empty()
                    || columns.len() < 2
                    || values.len() != rows.len()
                    || values.iter().any(|r| r.len() != columns.len())
                {
                    self.err(
                        "a heatmap needs one row of values per row label, one value per column",
                    );
                }
            }
            Widget::Rings { items, show } => {
                self.cond(show.as_ref());
                if items.is_empty() || items.len() > 4 {
                    self.err("rings hold 1 to 4 items");
                }
                for r in items {
                    self.text(&r.label);
                    self.value(&r.value, true);
                    if r.max <= 0.0 {
                        self.err("ring max must be above 0");
                    }
                    self.opt_text(r.unit.as_ref());
                    self.opt_text(r.sub.as_ref());
                    self.cond(r.show.as_ref());
                }
            }
            Widget::Floorplan {
                rooms,
                select,
                show,
            } => {
                self.cond(show.as_ref());
                if let Some(key) = select {
                    self.floor_select(key, rooms);
                }
                self.nonempty(rooms.len());
                let mut cells = BTreeSet::new();
                for r in rooms {
                    self.text(&r.name);
                    if r.w == 0 || r.h == 0 || r.x + r.w > 12 || r.y + r.h > 8 {
                        self.err(format!("room `{}` does not fit the 12 by 8 grid", r.name));
                        continue;
                    }
                    for x in r.x..r.x + r.w {
                        for y in r.y..r.y + r.h {
                            if !cells.insert((x, y)) {
                                self.err(format!("room `{}` overlaps another", r.name));
                            }
                        }
                    }
                    self.cond(r.on.as_ref());
                    self.opt_text(r.value.as_ref());
                    self.opt_action(r.action.as_ref(), &[]);
                }
            }
            Widget::Weather {
                condition,
                temp,
                unit,
                sub,
                forecast,
                hourly,
                ranges,
                sunrise,
                sunset,
                show,
            } => {
                self.weather_extras(
                    hourly,
                    *ranges,
                    forecast.len(),
                    sunrise.as_ref(),
                    sunset.as_ref(),
                );
                self.condition(condition);
                self.value(temp, true);
                self.text(unit);
                self.opt_text(sub.as_ref());
                for d in forecast {
                    self.text(&d.day);
                    self.condition(&d.condition);
                    if d.lo > d.hi {
                        self.err("a forecast low is above its high");
                    }
                }
                self.cond(show.as_ref());
            }
            Widget::Zones { items, show } => {
                self.cond(show.as_ref());
                self.nonempty(items.len());
                for z in items {
                    self.text(&z.name);
                    self.icon(&z.icon);
                }
            }
            Widget::Media {
                title,
                artist,
                sub,
                bind,
                duration,
                position,
                play,
                pause,
                next,
                prev,
                show,
            } => {
                self.text(title);
                self.text(artist);
                self.opt_text(sub.as_ref());
                self.bind(bind, Kind::Bool);
                if let Some(p) = position {
                    self.bind(p, Kind::Number);
                    if duration.is_none() {
                        self.err("a media position needs a duration");
                    }
                }
                for a in [play, pause, next, prev] {
                    self.opt_action(a.as_ref(), &[]);
                }
                self.cond(show.as_ref());
            }
            Widget::Tile {
                icon,
                name,
                state,
                on,
                feature,
                action,
                show,
                ..
            } => {
                self.icon(icon);
                self.text(name);
                self.text(state);
                if let Some(f) = feature {
                    self.tile_feature(f);
                }
                self.cond(on.as_ref());
                self.opt_action(action.as_ref(), &[]);
                self.cond(show.as_ref());
            }
            Widget::Rows {
                items,
                limit,
                empty,
                show,
            } => {
                self.cond(show.as_ref());
                self.list_extras(*limit, empty.as_ref());
                self.nonempty(items.len());
                for r in items {
                    self.icon(&r.icon);
                    self.text(&r.name);
                    self.opt_text(r.sub.as_ref());
                    self.opt_text(r.state.as_ref());
                    if let Some(t) = &r.toggle {
                        match t.strip_prefix('$') {
                            Some(k) => self.key(k, Kind::Bool),
                            None => self.err(format!("toggle {t:?} must be `$key`")),
                        }
                    }
                    self.opt_action(r.action.as_ref(), &[]);
                    self.cond(r.show.as_ref());
                }
            }
            Widget::Buttons { items, show } => {
                self.cond(show.as_ref());
                self.nonempty(items.len());
                for b in items {
                    self.text(&b.label);
                    if let Some(i) = &b.icon {
                        self.icon(i);
                    }
                    self.action(&b.action, &[]);
                    self.cond(b.show.as_ref());
                }
            }
            Widget::Stats { items, show } => {
                self.cond(show.as_ref());
                self.nonempty(items.len());
                for s in items {
                    self.text(&s.label);
                    self.value(&s.value, false);
                    self.opt_text(s.unit.as_ref());
                    self.cond(s.show.as_ref());
                }
            }
            Widget::Bars {
                items,
                warn_below,
                error_below,
                limit,
                empty,
                show,
                ..
            } => {
                self.cond(show.as_ref());
                self.bars_extras(
                    items.iter().any(|b| b.tone.as_deref() == Some("auto")),
                    *warn_below,
                    *error_below,
                    *limit,
                    empty.as_ref(),
                );
                self.nonempty(items.len());
                for b in items {
                    self.text(&b.label);
                    self.opt_text(b.sub.as_ref());
                    self.value(&b.value, true);
                    if b.max <= 0.0 {
                        self.err("bar max must be above 0");
                    }
                    if let Some(t) = &b.tone
                        && !["auto", "info", "warn", "error", "ok"].contains(&t.as_str())
                    {
                        self.err(format!("unknown bar tone `{t}`"));
                    }
                    self.cond(b.show.as_ref());
                }
            }
            Widget::Chart {
                kind,
                labels,
                values,
                series,
                stack,
                now,
                reference,
                bands,
                compare,
                group,
                agg,
                show,
                ..
            } => {
                self.cond(show.as_ref());
                self.chart_rules(
                    *kind,
                    labels,
                    values,
                    series,
                    *stack,
                    reference.as_ref(),
                    bands,
                    compare.as_ref(),
                    *group,
                    agg.is_some(),
                );
                if now.is_some_and(|n| n >= labels.len()) {
                    self.err("chart `now` is past the last value");
                }
            }
            Widget::Gauge {
                label,
                value,
                min,
                max,
                show,
                ..
            } => {
                self.text(label);
                self.value(value, true);
                self.range(*min, *max);
                self.cond(show.as_ref());
            }
            Widget::Stepper {
                label,
                bind,
                step,
                min,
                max,
                action,
                show,
                ..
            }
            | Widget::Slider {
                label,
                bind,
                step,
                min,
                max,
                action,
                show,
                ..
            } => {
                self.text(label);
                self.bind(bind, Kind::Number);
                self.range(*min, *max);
                if *step <= 0.0 {
                    self.err("step must be above 0");
                }
                self.opt_action(action.as_ref(), &[]);
                self.cond(show.as_ref());
            }
            Widget::Choice {
                label,
                bind,
                options,
                action,
                show,
            } => {
                self.opt_text(label.as_ref());
                self.bind(bind, Kind::Any);
                if options.len() < 2 {
                    self.err("a choice needs at least 2 options");
                }
                if let Some(cur) = self.state.get(bind)
                    && !options.iter().any(|o| &o.value == cur)
                {
                    self.err(format!("state `{bind}` is not one of the choice's values"));
                }
                self.opt_action(action.as_ref(), &[]);
                self.cond(show.as_ref());
            }
            Widget::Checklist {
                bind,
                add,
                clear,
                toggle_action,
                show,
            } => {
                self.bind(bind, Kind::Checklist);
                if let Some(a) = add {
                    self.text(&a.placeholder);
                    self.opt_action(a.action.as_ref(), &["input"]);
                }
                if let Some(c) = clear {
                    self.text(&c.label);
                    self.opt_action(c.action.as_ref(), &[]);
                }
                self.opt_action(toggle_action.as_ref(), &["item"]);
                self.cond(show.as_ref());
            }
            Widget::Agenda { items, show } => {
                self.cond(show.as_ref());
                self.nonempty(items.len());
                for i in items {
                    self.text(&i.time);
                    self.text(&i.title);
                    self.opt_text(i.sub.as_ref());
                    if let Some(ic) = &i.icon {
                        self.icon(ic);
                    }
                    self.cond(i.show.as_ref());
                }
            }
            Widget::Text { text, show } | Widget::Notice { text, show, .. } => {
                self.text(text);
                self.cond(show.as_ref());
            }
            Widget::Clock { show, .. }
            | Widget::Calculator { show }
            | Widget::Stopwatch { show } => self.cond(show.as_ref()),
            Widget::Timer {
                label,
                bind,
                seconds,
                start,
                cancel,
                show,
                ..
            } => {
                self.text(label);
                self.bind(bind, Kind::Number);
                if *seconds == 0 {
                    self.err("a timer needs seconds above 0");
                }
                self.opt_action(start.as_ref(), &[]);
                self.opt_action(cancel.as_ref(), &[]);
                self.cond(show.as_ref());
            }
            Widget::Sankey {
                nodes,
                links,
                unit,
                other,
                show,
            } => {
                self.cond(show.as_ref());
                self.sankey(nodes, links, unit.as_ref(), other.as_ref());
            }
            Widget::Room { items, unit, show } => {
                self.cond(show.as_ref());
                self.rooms(items, unit.as_ref());
            }
            Widget::Schedule {
                bind,
                sunrise,
                sunset,
                action,
                show,
            } => {
                self.bind(bind, Kind::Schedule);
                self.schedule(sunrise.as_ref(), sunset.as_ref());
                self.opt_action(action.as_ref(), &[]);
                self.cond(show.as_ref());
            }
            Widget::Calendar {
                calendars,
                events,
                now,
                show,
                ..
            } => {
                self.cond(show.as_ref());
                self.calendar(calendars, events, now.as_ref());
            }
            Widget::Sun {
                sunrise,
                sunset,
                dawn,
                dusk,
                noon,
                now,
                show,
            } => {
                self.cond(show.as_ref());
                self.sun(
                    [
                        ("dawn", dawn.as_ref()),
                        ("sunrise", Some(sunrise)),
                        ("noon", noon.as_ref()),
                        ("sunset", Some(sunset)),
                        ("dusk", dusk.as_ref()),
                    ],
                    now.as_ref(),
                );
            }
            Widget::Camera { name, sub, show } => {
                self.text(name);
                self.opt_text(sub.as_ref());
                self.cond(show.as_ref());
                if !self.access.reads.iter().any(|r| r.starts_with("camera.")) {
                    self.err("a camera widget needs a camera read");
                }
            }
            Widget::Form {
                fields,
                submit,
                show,
            } => {
                self.nonempty(fields.len());
                for f in fields {
                    self.text(&f.label);
                    self.bind(&f.bind, Kind::Any);
                    let select = f.kind == crate::model::FieldKind::Select;
                    if select != f.options.as_ref().is_some_and(|o| o.len() >= 2) {
                        self.err(
                            "a select field needs 2 or more options, and only a select has options",
                        );
                    }
                }
                self.text(&submit.label);
                self.action(&submit.action, &[]);
                self.cond(show.as_ref());
            }
            Widget::Table {
                columns,
                rows,
                show,
            } => {
                self.nonempty(rows.len());
                for c in columns {
                    self.text(c);
                }
                for r in rows {
                    if r.len() != columns.len() {
                        self.err("every table row needs one cell per column");
                    }
                    for cell in r {
                        self.value(cell, false);
                    }
                }
                self.cond(show.as_ref());
            }
            Widget::Compute {
                inputs,
                outputs,
                show,
            } => {
                self.nonempty(inputs.len());
                self.nonempty(outputs.len());
                for i in inputs {
                    self.text(&i.label);
                    self.bind(&i.bind, Kind::Number);
                }
                for o in outputs {
                    self.text(&o.label);
                    self.expr(&o.expr);
                }
                self.cond(show.as_ref());
            }
            Widget::Countdown { bind, show, .. } => {
                self.bind(bind, Kind::Dates);
                self.cond(show.as_ref());
            }
            Widget::Dice {
                sides, count, show, ..
            } => {
                if sides.is_some_and(|s| s < 2) || count.is_some_and(|c| c == 0 || c > 6) {
                    self.err("dice need 2 or more sides and 1 to 6 dice");
                }
                self.cond(show.as_ref());
            }
            Widget::Picker {
                label,
                options,
                show,
            } => {
                self.text(label);
                if options.len() < 2 {
                    self.err("a picker needs at least 2 options");
                }
                self.cond(show.as_ref());
            }
            Widget::Notes {
                bind,
                placeholder,
                show,
            } => {
                self.bind(bind, Kind::Text);
                self.text(placeholder);
                self.cond(show.as_ref());
            }
            Widget::Tally {
                items,
                action,
                show,
            } => {
                self.nonempty(items.len());
                for i in items {
                    self.text(&i.label);
                    self.bind(&i.bind, Kind::Number);
                }
                self.opt_action(action.as_ref(), &[]);
                self.cond(show.as_ref());
            }
        }
    }

    fn nonempty(&mut self, n: usize) {
        if n == 0 {
            self.err("a widget with no items");
        }
    }

    fn range(&mut self, min: f64, max: f64) {
        if min >= max {
            self.err("min must be below max");
        }
    }
}

fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

#[allow(clippy::many_single_char_names)] // one short name per record in a long, flat rule list
fn check_version(ctx: &Ctx, v: &Version, label: &str, errs: &mut Vec<String>) {
    let cat = ctx.cat;
    let a = v.access;
    let mut e = |m: String| errs.push(format!("{label}: {m}"));

    for m in access_errors(cat, a, v.requires) {
        e(m);
    }
    for m in grant_errors(a, v.grant) {
        e(m);
    }
    for m in requires_errors(cat, v.requires) {
        e(m);
    }

    if v.checks.len() < 3 {
        e(format!(
            "{} checks; a build needs at least 3",
            v.checks.len()
        ));
    }
    let mut check_calls = BTreeSet::new();
    for ch in v.checks {
        if let Some(c) = &ch.call {
            if !a.calls.contains(c) {
                e(format!("check calls `{c}`, which is not in access.calls"));
            }
            check_calls.insert(c.clone());
            if let Some(t) = &ch.target
                && let Err(m) = target_ok(cat, a, c, t)
            {
                e(format!("check: {m}"));
            }
        } else if ch.target.is_some() {
            e("a check with `target` needs a `call`".into());
        }
        if let Some(f) = &ch.forbid {
            if a.calls.contains(f) {
                e(format!("check forbids `{f}`, which access.calls allows"));
            }
            if !f.starts_with(MOBILE_APP) && !cat.services.contains_key(f) {
                e(format!("check forbids `{f}`, which is not a service"));
            }
        }
    }
    if !a.calls.is_empty() && check_calls.is_empty() {
        e("an app with calls needs at least one check with `call`".into());
    }

    let Some(p) = v.preview else {
        e("a build needs a preview".into());
        return;
    };
    let mut w = Walk {
        ctx,
        access: a,
        state: &p.state,
        errs: Vec::new(),
        used_calls: BTreeSet::new(),
        path: format!("{label}: preview"),
    };
    for k in p.state.keys() {
        if !is_ident(k) || RESERVED.contains(&k.as_str()) {
            w.err(format!(
                "state key `{k}` must be a plain identifier other than input or item"
            ));
        }
    }
    for k in p.tick.keys() {
        w.key(k, Kind::Number);
    }
    if p.cards.is_empty() {
        w.err("a preview needs at least one card");
    }
    for (i, card) in p.cards.iter().enumerate() {
        w.path = format!("{label}: preview.cards[{i}]");
        w.card(card);
    }
    errs.append(&mut w.errs);
    for c in &a.calls {
        if !w.used_calls.contains(c) && !check_calls.contains(c) {
            errs.push(format!(
                "{label}: `{c}` is allowed but no preview action or check calls it"
            ));
        }
    }
}

fn check_sample(ctx: &Ctx, s: &Sample, errs: &mut Vec<String>) {
    let id = &s.id;
    let mut e = |m: String| errs.push(format!("{id}: {m}"));
    if !is_kebab(id) {
        e("id must be kebab-case".into());
    }
    if s.name.is_empty() || s.name.chars().count() > 32 {
        e("name is 1 to 32 characters".into());
    }
    if s.blurb.chars().count() > 100 || !s.blurb.ends_with('.') {
        e("blurb is one sentence of at most 100 characters".into());
    }
    if s.chip.as_ref().is_some_and(|c| c.chars().count() > 48) {
        e("chip is at most 48 characters".into());
    }
    if !ctx.icons.contains(&s.icon) {
        e(format!("unknown icon `{}`", s.icon));
    }
    if s.prompt.trim().is_empty() {
        e("prompt is empty".into());
    }
    if !markup_ok(&s.reply) {
        e("reply carries markup other than <code>".into());
    }
    match s.outcome {
        Outcome::Refuse => {
            if s.access.is_some()
                || s.preview.is_some()
                || s.grant.is_some()
                || !s.followups.is_empty()
                || !s.requires.is_empty()
            {
                e("a refusal has no access, preview, grant, requires or followups".into());
            }
            if s.checks.len() < 2 {
                e("a refusal needs at least 2 checks".into());
            }
            if s.checks
                .iter()
                .any(|c| c.call.is_some() || c.target.is_some())
            {
                e("a refusal's checks make no calls".into());
            }
        }
        Outcome::Build => {
            let Some(access) = &s.access else {
                e("a build needs access".into());
                return;
            };
            check_version(
                ctx,
                &Version {
                    access,
                    grant: s.grant.as_ref(),
                    requires: &s.requires,
                    checks: &s.checks,
                    preview: s.preview.as_ref(),
                },
                &format!("{id} v1"),
                errs,
            );
            for (i, f) in s.followups.iter().enumerate() {
                let label = format!("{id} v{}", i + 2);
                if f.chip.trim().is_empty() || f.prompt.trim().is_empty() {
                    errs.push(format!("{label}: a follow-up needs a chip and a prompt"));
                }
                if !markup_ok(&f.reply) {
                    errs.push(format!("{label}: reply carries markup other than <code>"));
                }
                check_version(
                    ctx,
                    &Version {
                        access: &f.access,
                        grant: f.grant.as_ref(),
                        requires: &s.requires,
                        checks: f.checks.as_deref().unwrap_or(&s.checks),
                        preview: f.preview.as_ref().or(s.preview.as_ref()),
                    },
                    &label,
                    errs,
                );
            }
        }
    }
}

/// Checks one category file; `file_stem` is its name without `.json`.
pub fn check_file(ctx: &Ctx, file_stem: &str, f: &CategoryFile) -> Vec<String> {
    let mut errs = Vec::new();
    if f.category.id != file_stem {
        errs.push(format!(
            "category id `{}` does not match the file name",
            f.category.id
        ));
    }
    if !CATEGORIES.contains(&f.category.id.as_str()) {
        errs.push(format!("unknown category `{}`", f.category.id));
    }
    if !ctx.icons.contains(&f.category.icon) {
        errs.push(format!("unknown category icon `{}`", f.category.icon));
    }
    if f.samples.is_empty() {
        errs.push("no samples".into());
    }
    for s in &f.samples {
        check_sample(ctx, s, &mut errs);
    }
    errs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogue::Service;
    use manifest_rules::{Sel, parse_sel};
    use std::collections::BTreeMap;

    fn catalogue() -> Catalogue {
        let svc = |fields: &[&str], target: Option<&[&str]>| Service {
            fields: fields.iter().map(|s| (*s).to_string()).collect(),
            selectors: fields
                .iter()
                .map(|f| {
                    let kind = match *f {
                        "code" | "usercode" | "message" | "title" => "text",
                        "backup" => "boolean",
                        "xy_color" | "pattern" => "object",
                        _ => "number",
                    };
                    ((*f).to_string(), kind.to_string())
                })
                .collect(),
            target: target.map(|t| t.iter().map(|s| (*s).to_string()).collect()),
            ..Service::default()
        };
        let mut services = BTreeMap::new();
        services.insert(
            "light.turn_off".into(),
            svc(&["transition"], Some(&["light"])),
        );
        services.insert(
            "light.turn_on".into(),
            svc(
                &["brightness_pct", "pattern", "transition", "xy_color"],
                Some(&["light"]),
            ),
        );
        services.insert("lock.lock".into(), svc(&["code"], Some(&["lock"])));
        services.insert("cover.open_cover".into(), svc(&[], Some(&["cover"])));
        services.insert(
            "zwave_js.set_lock_usercode".into(),
            svc(&["code_slot", "usercode"], Some(&["lock"])),
        );
        services.insert("update.install".into(), svc(&["backup"], Some(&["update"])));
        services.insert(
            "persistent_notification.create".into(),
            svc(&["message", "title"], None),
        );
        Catalogue {
            ha_version: "2026.9.2".into(),
            platforms: ["light", "lock", "cover", "sensor", "camera", "update"]
                .map(String::from)
                .to_vec(),
            device_classes: BTreeMap::from([
                ("sensor".into(), vec!["battery".into()]),
                ("cover".into(), vec!["blind".into(), "garage".into()]),
            ]),
            services,
        }
    }

    fn icons() -> BTreeSet<String> {
        ["bulb", "lock", "bolt", "fork", "plug", "trash"]
            .map(String::from)
            .into_iter()
            .collect()
    }

    fn sample(extra: &serde_json::Value) -> Sample {
        let mut base = serde_json::json!({
            "id": "lights-left-on", "name": "Lights left on", "icon": "bulb",
            "blurb": "Every light that is on, with a tap to turn it off.",
            "outcome": "build", "prompt": "Show lights that are on", "reply": "Reads <code>light.*</code>.",
            "access": { "reads": ["light.*"], "calls": ["light.turn_off"] },
            "checks": [
                { "when": "Kitchen is on", "then": "it is listed" },
                { "when": "tap Kitchen", "then": "it turns off", "call": "light.turn_off", "target": "light.kitchen" },
                { "when": "any time", "then": "it never turns a light on", "forbid": "light.turn_on" }
            ],
            "preview": {
                "state": { "kitchen": true },
                "cards": [ { "title": "{=kitchen} on", "widgets": [ { "type": "rows", "items": [
                    { "icon": "bulb", "name": "Kitchen", "toggle": "$kitchen", "show": "$kitchen",
                      "action": { "call": "light.turn_off", "target": "light.kitchen", "do": [ { "set": "kitchen", "to": false } ] } }
                ] } ] } ]
            }
        });
        merge(&mut base, extra);
        serde_json::from_value(base).expect("sample parses")
    }

    fn merge(a: &mut serde_json::Value, b: &serde_json::Value) {
        if let (Some(a), Some(b)) = (a.as_object_mut(), b.as_object()) {
            for (k, v) in b {
                if v.is_object() && a.get(k).is_some_and(serde_json::Value::is_object) {
                    merge(a.get_mut(k).unwrap(), v);
                } else {
                    a.insert(k.clone(), v.clone());
                }
            }
        }
    }

    pub(super) fn errors(extra: &serde_json::Value) -> Vec<String> {
        let cat = catalogue();
        let icons = icons();
        let ctx = Ctx {
            cat: &cat,
            icons: &icons,
        };
        let mut errs = Vec::new();
        check_sample(&ctx, &sample(extra), &mut errs);
        errs
    }

    #[allow(clippy::needless_pass_by_value)] // call sites pass json! literals
    pub(super) fn assert_error(extra: serde_json::Value, needle: &str) {
        let errs = errors(&extra);
        assert!(
            errs.iter().any(|e| e.contains(needle)),
            "expected an error containing {needle:?}, got {errs:#?}"
        );
    }

    #[test]
    fn the_base_sample_is_clean() {
        assert_eq!(errors(&serde_json::json!({})), Vec::<String>::new());
    }

    #[test]
    fn unknown_service_is_refused() {
        assert_error(
            serde_json::json!({ "access": { "calls": ["light.turn_off", "lock.set_usercode"] } }),
            "`lock.set_usercode` is not a service",
        );
    }

    #[test]
    fn integration_services_need_requires() {
        assert_error(
            serde_json::json!({ "access": { "reads": ["light.*", "lock.front_door"], "calls": ["light.turn_off", "zwave_js.set_lock_usercode"] } }),
            "add it to `requires`",
        );
    }

    #[test]
    fn a_call_needs_an_entity_it_can_target() {
        assert_error(
            serde_json::json!({ "access": { "reads": ["sensor.*[battery]"] } }),
            "the app reads or owns none",
        );
    }

    #[test]
    fn device_classes_are_real() {
        assert_error(
            serde_json::json!({ "access": { "reads": ["light.*", "sensor.*[batery]"] } }),
            "not a sensor device class",
        );
    }

    #[test]
    fn owns_only_helpers_and_automations() {
        assert_error(
            serde_json::json!({ "access": { "owns": ["light.extra"] } }),
            "an app owns automations, scripts and helpers only",
        );
    }

    #[test]
    fn lock_calls_are_sensitive_and_need_a_grant() {
        let errs = errors(&serde_json::json!({ "access": {
            "reads": ["light.*", "lock.front_door"], "calls": ["light.turn_off", "lock.lock"] } }));
        assert!(
            errs.iter()
                .any(|e| e.contains("`lock.front_door` is sensitive")),
            "{errs:#?}"
        );
        let errs = errors(&serde_json::json!({ "access": {
            "reads": ["light.*", "lock.front_door"], "calls": ["light.turn_off", "lock.lock"],
            "sensitive": ["lock.front_door"] } }));
        assert!(
            errs.iter().any(|e| e.contains("needs a `grant`")),
            "{errs:#?}"
        );
    }

    fn turn_on_with(data: &serde_json::Value, sensitive: &[&str]) -> Vec<String> {
        errors(&serde_json::json!({
            "access": { "calls": ["light.turn_off", "light.turn_on"], "sensitive": sensitive },
            "checks": [
                { "when": "a", "then": "b", "call": "light.turn_off", "target": "light.kitchen" },
                { "when": "a", "then": "b" },
                { "when": "a", "then": "b" } ],
            "preview": {
                "state": { "kitchen": true },
                "cards": [ { "title": "{=kitchen} on", "widgets": [ { "type": "rows", "items": [
                    { "icon": "bulb", "name": "Kitchen", "toggle": "$kitchen", "show": "$kitchen",
                      "action": { "call": "light.turn_on", "target": "light.kitchen", "data": data,
                                  "do": [ { "set": "kitchen", "to": true } ] } },
                    { "icon": "bulb", "name": "Off", "toggle": "$kitchen",
                      "action": { "call": "light.turn_off", "target": "light.kitchen" } }
                ] } ] } ]
            }
        }))
    }

    /// A call's data passes as written, whatever its fields hold; a field the service does not
    /// describe is the one finding.
    #[test]
    fn a_calls_data_passes_whatever_its_fields_hold() {
        for data in [
            serde_json::json!({ "brightness_pct": 40 }),
            serde_json::json!({ "xy_color": [0.3, 0.3] }),
            serde_json::json!({ "xy_color": { "any": ["shape"] } }),
            serde_json::json!({ "pattern": { "steps": 3 } }),
        ] {
            assert_eq!(turn_on_with(&data, &[]), Vec::<String>::new(), "{data}");
        }
        let undescribed = turn_on_with(&serde_json::json!({ "bogus": { "steps": 3 } }), &[]);
        assert_eq!(undescribed.len(), 1, "{undescribed:#?}");
        assert!(
            undescribed[0].contains("`light.turn_on` has no field `bogus`"),
            "{undescribed:#?}"
        );
    }

    /// Teaching or deleting a remote's codes is a sensitive call: its grant names the service.
    #[test]
    fn a_remotes_learn_and_delete_calls_need_a_grant() {
        for call in ["remote.learn_command", "remote.delete_command"] {
            assert_error(
                serde_json::json!({ "access": { "reads": ["light.*", "remote.*"],
                    "calls": ["light.turn_off", call] } }),
                &format!("`{call}` is sensitive"),
            );
        }
    }

    #[test]
    fn a_service_without_a_target_needs_a_grant() {
        assert_error(
            serde_json::json!({ "access": { "calls": ["light.turn_off", "persistent_notification.create"] } }),
            "`persistent_notification.create` is sensitive",
        );
    }

    #[test]
    fn reading_a_lock_without_calls_is_not_sensitive() {
        assert_error(
            serde_json::json!({ "access": { "reads": ["light.*", "lock.front_door"], "sensitive": ["lock.front_door"] } }),
            "nothing here makes it sensitive",
        );
    }

    #[test]
    fn garage_covers_and_all_covers_are_sensitive_blinds_are_not() {
        let with = |read: &str| {
            errors(&serde_json::json!({ "access": {
                "reads": ["light.*", read], "calls": ["light.turn_off", "cover.open_cover"] },
                "checks": [
                    { "when": "a", "then": "b", "call": "light.turn_off" },
                    { "when": "a", "then": "b", "call": "cover.open_cover" },
                    { "when": "a", "then": "b" } ] }))
        };
        for read in ["cover.*", "cover.*[garage]", "cover.garage_door"] {
            assert!(
                with(read).iter().any(|e| e.contains("is sensitive")),
                "{read}"
            );
        }
        assert!(
            !with("cover.*[blind]")
                .iter()
                .any(|e| e.contains("sensitive"))
        );
    }

    #[test]
    fn camera_reads_and_system_calls_are_sensitive() {
        assert_error(
            serde_json::json!({ "access": { "reads": ["light.*", "camera.porch"] } }),
            "`camera.porch` is sensitive",
        );
        assert_error(
            serde_json::json!({ "access": { "reads": ["light.*", "update.*"], "calls": ["light.turn_off", "update.install"] } }),
            "`update.install` is sensitive",
        );
    }

    #[test]
    fn internet_needs_a_bare_host_and_a_grant() {
        assert_error(
            serde_json::json!({ "access": { "internet": ["https://api.example.com/x"] } }),
            "not a bare host name",
        );
        assert_error(
            serde_json::json!({ "access": { "internet": ["api.example.com"] } }),
            "needs a `grant`",
        );
    }

    #[test]
    fn a_grant_without_a_reason_is_refused() {
        assert_error(
            serde_json::json!({ "grant": { "text": "x", "err": "y" } }),
            "only for sensitive access",
        );
    }

    #[test]
    fn preview_actions_stay_inside_the_manifest() {
        assert_error(
            serde_json::json!({ "preview": { "cards": [ { "widgets": [ { "type": "buttons", "items": [
                { "label": "On", "action": { "call": "light.turn_on", "target": "light.kitchen" } } ] } ] } ] } }),
            "action calls `light.turn_on`, which is not in access.calls",
        );
        assert_error(
            serde_json::json!({ "preview": { "cards": [ { "widgets": [ { "type": "buttons", "items": [
                { "label": "Off", "action": { "call": "light.turn_off", "target": "light.attic" } } ] } ] } ] },
                "access": { "reads": ["light.kitchen"] },
                "checks": [ { "when": "a", "then": "b", "call": "light.turn_off" }, { "when": "a", "then": "b" }, { "when": "a", "then": "b" } ] }),
            "`light.attic` is neither read nor owned",
        );
    }

    #[test]
    fn service_fields_are_real() {
        assert_error(
            serde_json::json!({ "preview": { "cards": [ { "widgets": [ { "type": "buttons", "items": [
                { "label": "Off", "action": { "call": "light.turn_off", "target": "light.kitchen", "data": { "brightness": 3 } } } ] } ] } ] } }),
            "`light.turn_off` has no field `brightness`",
        );
    }

    #[test]
    fn every_call_is_exercised() {
        assert_error(
            serde_json::json!({ "access": { "calls": ["light.turn_off", "light.turn_on"] },
                "checks": [ { "when": "a", "then": "b", "call": "light.turn_off" }, { "when": "a", "then": "b" }, { "when": "a", "then": "b" } ] }),
            "`light.turn_on` is allowed but no preview action or check calls it",
        );
    }

    #[test]
    fn forbid_contradicting_calls_is_refused() {
        assert_error(
            serde_json::json!({ "access": { "calls": ["light.turn_off", "light.turn_on"] } }),
            "check forbids `light.turn_on`, which access.calls allows",
        );
    }

    #[test]
    fn state_references_must_exist_and_fit() {
        assert_error(
            serde_json::json!({ "preview": { "cards": [ { "title": "{kitchn}", "widgets": [ { "type": "text", "text": "x" } ] } ] } }),
            "state has no key `kitchn`",
        );
        assert_error(
            serde_json::json!({ "preview": { "state": { "kitchen": 3 } } }),
            "state `kitchen` must be a boolean",
        );
        assert_error(
            serde_json::json!({ "preview": { "cards": [ { "title": "{=kitchen +}", "widgets": [ { "type": "text", "text": "x" } ] } ] } }),
            "unexpected end",
        );
    }

    #[test]
    fn unknown_widget_fields_fail_to_parse() {
        let bad = serde_json::json!({ "type": "tile", "icon": "bulb", "name": "x", "state": "y", "colour": "red" });
        assert!(serde_json::from_value::<Widget>(bad).is_err());
    }

    #[test]
    fn refusals_carry_no_build() {
        let errs = errors(&serde_json::json!({ "outcome": "refuse",
            "checks": [ { "when": "asked", "then": "it declines" }, { "when": "asked", "then": "nothing is built" } ] }));
        assert!(
            errs.iter().any(|e| e.contains("a refusal has no access")),
            "{errs:#?}"
        );
    }

    #[test]
    fn selectors_parse() {
        assert_eq!(parse_sel("*"), Some(Sel::All));
        assert_eq!(parse_sel("light.*"), Some(Sel::Domain("light", None)));
        assert_eq!(
            parse_sel("sensor.*[battery]"),
            Some(Sel::Domain("sensor", Some("battery")))
        );
        assert_eq!(
            parse_sel("light.kitchen"),
            Some(Sel::Entity("light", "kitchen"))
        );
        for bad in ["light", "Light.x", "light.*[]", "light.a-b", ".x"] {
            assert_eq!(parse_sel(bad), None, "{bad}");
        }
    }

    #[test]
    fn text_refs_read_keys_filters_and_expressions() {
        let r = text_refs("{left|mmss} left, {=a + b} on, {name}").unwrap();
        assert_eq!(
            r.into_iter().collect::<Vec<_>>(),
            ["a", "b", "left", "name"]
        );
        let r = text_refs("{=x * y|fixed2} {=p || q}").unwrap();
        assert_eq!(r.into_iter().collect::<Vec<_>>(), ["p", "q", "x", "y"]);
        assert!(text_refs("{=x|nope}").is_err());
        assert!(text_refs("{left|weird}").is_err());
        assert!(text_refs("{open").is_err());
        assert!(text_refs("close}").is_err());
    }
}
