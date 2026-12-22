//! Rules for the graphic widgets added to `samples/SCHEMA.md` after the first set: a widget that
//! draws data must be able to draw it, so a bad link, time or series is an error here and not a
//! blank frame in the demo.

use super::{Kind, Walk, is_date};
use crate::model::{
    CalendarEvent, CalendarSource, ChartBand, ChartCompare, ChartGroup, ChartKind, ChartRef,
    ChartSeries, FlowDevice, Presets, RoomCard, SankeyLink, SankeyNode, TileFeature,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub const DAYS: &[&str] = &["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
pub const CAL_COLORS: &[&str] = &[
    "blue", "orange", "aqua", "yellow", "magenta", "green", "violet", "red", "grey",
];
const HVAC: &[&str] = &["heating", "cooling", "idle", "off", "drying", "fan"];
const BAR_TONES: &[&str] = &["auto", "info", "warn", "error", "ok"];
const MAX_SANKEY_NODES: usize = 8;
const MAX_SANKEY_COLUMNS: usize = 4;

/// Minutes after midnight for `HH:MM`.
pub fn minutes(s: &str) -> Option<u32> {
    let (h, m) = s.split_once(':')?;
    let ok = h.len() == 2 && m.len() == 2 && h.bytes().chain(m.bytes()).all(|b| b.is_ascii_digit());
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (ok && h < 24 && m < 60).then_some(h * 60 + m)
}

/// A schedule time: `HH:MM`, or `sunrise` / `sunset` with an offset of up to three hours.
pub fn schedule_time_ok(s: &str) -> bool {
    if minutes(s).is_some() {
        return true;
    }
    let Some(rest) = s
        .strip_prefix("sunrise")
        .or_else(|| s.strip_prefix("sunset"))
    else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    let (sign, digits) = rest.split_at(1);
    (sign == "+" || sign == "-")
        && !digits.is_empty()
        && digits.len() <= 3
        && digits.bytes().all(|b| b.is_ascii_digit())
        && digits.parse::<u32>().is_ok_and(|n| n <= 180)
}

/// Why a value is not a valid schedule, or `None` when it is one.
pub fn schedule_problem(v: &Value) -> Option<String> {
    let Some(slots) = v.as_array() else {
        return Some("an array of { days, from, to, on }".into());
    };
    if slots.is_empty() || slots.len() > 6 {
        return Some("a schedule holds 1 to 6 slots".into());
    }
    for (i, slot) in slots.iter().enumerate() {
        let Some(o) = slot.as_object() else {
            return Some(format!("slot {i} is not an object"));
        };
        if let Some(extra) = o
            .keys()
            .find(|k| !["days", "from", "to", "on", "name"].contains(&k.as_str()))
        {
            return Some(format!("slot {i} has an unknown field `{extra}`"));
        }
        let days: Vec<&str> = o
            .get("days")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let unique: BTreeSet<&&str> = days.iter().collect();
        let listed = o.get("days").and_then(Value::as_array).map_or(0, Vec::len);
        if days.is_empty()
            || days.len() != listed
            || unique.len() != days.len()
            || days.iter().any(|d| !DAYS.contains(d))
        {
            return Some(format!(
                "slot {i} needs `days`: a list of {} without repeats",
                DAYS.join(", ")
            ));
        }
        let time = |k: &str| o.get(k).and_then(Value::as_str);
        let (Some(from), Some(to)) = (time("from"), time("to")) else {
            return Some(format!("slot {i} needs `from` and `to` as text"));
        };
        if !schedule_time_ok(from) || !schedule_time_ok(to) {
            return Some(format!(
                "slot {i}: times are HH:MM, sunrise or sunset with an offset such as sunrise+30"
            ));
        }
        if from == to {
            return Some(format!("slot {i} starts and ends at the same time"));
        }
        if !o.get("on").is_some_and(Value::is_boolean) {
            return Some(format!("slot {i} needs `on` as a boolean"));
        }
        if o.get("name").is_some_and(|n| !n.is_string()) {
            return Some(format!("slot {i}: `name` is text"));
        }
    }
    None
}

/// Year, month and day of a real calendar date written `YYYY-MM-DD`.
pub fn date_parts(s: &str) -> Option<(i32, u32, u32)> {
    if !is_date(s) {
        return None;
    }
    let (y, m, d): (i32, u32, u32) = (
        s[..4].parse().ok()?,
        s[5..7].parse().ok()?,
        s[8..].parse().ok()?,
    );
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let dim = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => 28 + u32::from(leap),
        _ => return None,
    };
    (1..=dim).contains(&d).then_some((y, m, d))
}

impl Walk<'_, '_> {
    /// A number shown as a count or reading: a literal, `$key` or `=expr`, never negative text.
    fn reading(&mut self, v: Option<&Value>) {
        if let Some(v) = v {
            if v.as_f64().is_some_and(|n| n < 0.0) {
                self.err("a count or reading is not negative");
            }
            self.value(v, true);
        }
    }

    pub(super) fn sankey(
        &mut self,
        nodes: &[SankeyNode],
        links: &[SankeyLink],
        unit: Option<&String>,
        other: Option<&String>,
    ) {
        self.opt_text(unit);
        if nodes.len() < 2 || nodes.len() > MAX_SANKEY_NODES {
            self.err(format!(
                "a sankey holds 2 to {MAX_SANKEY_NODES} nodes; the automatic other node is extra"
            ));
        }
        if other.is_some_and(|o| o.chars().count() > 20) {
            self.err("the sankey `other` label is at most 20 characters");
        }
        let mut ids = BTreeSet::new();
        for n in nodes {
            if n.id.is_empty() || !ids.insert(n.id.as_str()) {
                self.err(format!("sankey node `{}` is empty or appears twice", n.id));
            }
            self.text(&n.label);
        }
        if links.is_empty() || links.len() > 24 {
            self.err("a sankey holds 1 to 24 links");
        }
        let mut touched = BTreeSet::new();
        let mut edges: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for l in links {
            for end in [&l.from, &l.to] {
                if !ids.contains(end.as_str()) {
                    self.err(format!("sankey link names unknown node `{end}`"));
                }
            }
            if l.from == l.to {
                self.err(format!("sankey link from `{}` to itself", l.from));
            }
            touched.insert(l.from.as_str());
            touched.insert(l.to.as_str());
            edges.entry(&l.from).or_default().push(&l.to);
            self.reading(Some(&l.value));
        }
        for n in nodes {
            if !touched.contains(n.id.as_str()) {
                self.err(format!("sankey node `{}` has no link", n.id));
            }
        }
        match columns(nodes, &edges) {
            None => self.err("sankey links form a loop; a flow only goes forward"),
            Some(c) if c > MAX_SANKEY_COLUMNS => self.err(format!(
                "a sankey has at most {MAX_SANKEY_COLUMNS} columns, this one has {c}"
            )),
            Some(_) => {}
        }
    }

    pub(super) fn flow_devices(
        &mut self,
        devices: &[FlowDevice],
        threshold: Option<f64>,
        nodes: &[crate::model::FlowNode],
    ) {
        use crate::model::Pos;
        if devices.len() > 4 {
            self.err("a flow draws up to 4 device circles");
        }
        if !devices.is_empty()
            && nodes
                .iter()
                .any(|n| matches!(n.pos, Pos::Bottom | Pos::BottomLeft | Pos::BottomRight))
        {
            self.err("device circles use the bottom row, so no flow node sits there");
        }
        if threshold.is_some_and(|t| t <= 0.0) {
            self.err("the flow threshold must be above 0");
        }
        for d in devices {
            self.icon(&d.icon);
            self.text(&d.label);
            self.value(&d.value, false);
            self.opt_text(d.unit.as_ref());
        }
    }

    pub(super) fn rooms(&mut self, items: &[RoomCard], unit: Option<&String>) {
        self.opt_text(unit);
        if items.is_empty() || items.len() > 8 {
            self.err("a room widget holds 1 to 8 rooms");
        }
        for r in items {
            self.text(&r.name);
            if let Some(i) = &r.icon {
                self.icon(i);
            }
            self.reading(r.temp.as_ref());
            self.reading(r.humidity.as_ref());
            if r.humidity
                .as_ref()
                .and_then(Value::as_f64)
                .is_some_and(|h| h > 100.0)
            {
                self.err("humidity is a percentage up to 100");
            }
            self.reading(r.lights.as_ref());
            self.reading(r.doors.as_ref());
            self.cond(r.presence.as_ref());
            if r.toggles.len() > 2 {
                self.err(format!("room `{}` has more than 2 quick toggles", r.name));
            }
            for t in &r.toggles {
                self.icon(&t.icon);
                self.text(&t.label);
                self.bind(&t.bind, Kind::Bool);
                self.opt_action(t.action.as_ref(), &[]);
            }
            self.opt_action(r.action.as_ref(), &[]);
            self.cond(r.show.as_ref());
        }
    }

    pub(super) fn schedule(&mut self, sunrise: Option<&String>, sunset: Option<&String>) {
        let (rise, set) = (
            sunrise.map(|s| (s, minutes(s))),
            sunset.map(|s| (s, minutes(s))),
        );
        for (name, t) in [("sunrise", rise), ("sunset", set)] {
            if t.is_some_and(|(_, m)| m.is_none()) {
                self.err(format!("schedule {name} is HH:MM"));
            }
        }
        if let (Some((_, Some(a))), Some((_, Some(b)))) = (rise, set)
            && a >= b
        {
            self.err("schedule sunrise is before sunset");
        }
    }

    pub(super) fn calendar(
        &mut self,
        calendars: &[CalendarSource],
        events: &[CalendarEvent],
        now: Option<&String>,
    ) {
        if calendars.is_empty() || calendars.len() > 8 {
            self.err("a calendar widget holds 1 to 8 calendars");
        }
        let mut ids = BTreeSet::new();
        for c in calendars {
            if c.id.is_empty() || !ids.insert(c.id.as_str()) {
                self.err(format!("calendar `{}` is empty or appears twice", c.id));
            }
            self.text(&c.label);
            if let Some(i) = &c.icon {
                self.icon(i);
            }
            if let Some(col) = &c.color
                && !CAL_COLORS.contains(&col.as_str())
            {
                self.err(format!(
                    "calendar colour `{col}` is not one of {}",
                    CAL_COLORS.join(", ")
                ));
            }
        }
        if now.is_some_and(|n| minutes(n).is_none()) {
            self.err("calendar `now` is HH:MM");
        }
        self.nonempty(events.len());
        for e in events {
            self.text(&e.title);
            self.opt_text(e.sub.as_ref());
            self.cond(e.show.as_ref());
            if !ids.contains(e.calendar.as_str()) {
                self.err(format!(
                    "event `{}` names unknown calendar `{}`",
                    e.title, e.calendar
                ));
            }
            if e.day.is_some_and(|d| d > 45) {
                self.err(format!("event `{}` is more than 45 days away", e.title));
            }
            let (start, end) = (
                e.start.as_deref().map(minutes),
                e.end.as_deref().map(minutes),
            );
            if e.all_day == Some(true) {
                if e.start.is_some() {
                    self.err(format!("all-day event `{}` has no start time", e.title));
                }
                if matches!(end, Some(None)) {
                    self.err(format!("event `{}`: end is HH:MM", e.title));
                }
            } else {
                match (start, end) {
                    (None, _) => self.err(format!("timed event `{}` needs a start", e.title)),
                    (Some(None), _) | (_, Some(None)) => {
                        self.err(format!("event `{}`: times are HH:MM", e.title));
                    }
                    (Some(Some(s)), Some(Some(en))) if en <= s => {
                        self.err(format!("event `{}` ends before it starts", e.title));
                    }
                    _ => {}
                }
            }
        }
    }

    #[allow(clippy::many_single_char_names)]
    pub(super) fn sun(&mut self, times: [(&str, Option<&String>); 5], now: Option<&String>) {
        // Order: dawn, sunrise, noon, sunset, dusk.
        let mut last: Option<(&str, u32)> = None;
        for (name, t) in times {
            let Some(t) = t else { continue };
            let Some(m) = minutes(t) else {
                self.err(format!("sun {name} is HH:MM"));
                continue;
            };
            if let Some((prev, pm)) = last
                && m <= pm
            {
                self.err(format!("sun {name} must be after {prev}"));
            }
            last = Some((name, m));
        }
        if now.is_some_and(|n| minutes(n).is_none()) {
            self.err("sun `now` is HH:MM");
        }
    }

    pub(super) fn weather_extras(
        &mut self,
        hourly: &[crate::model::HourlyItem],
        ranges: Option<bool>,
        forecast_days: usize,
        sunrise: Option<&String>,
        sunset: Option<&String>,
    ) {
        if !hourly.is_empty() && !(2..=24).contains(&hourly.len()) {
            self.err("an hourly strip holds 2 to 24 hours");
        }
        for h in hourly {
            self.text(&h.time);
            self.condition(&h.condition);
            if h.rain.is_some_and(|r| !(0.0..=100.0).contains(&r)) {
                self.err("hourly rain is a chance from 0 to 100");
            }
        }
        if ranges == Some(true) && forecast_days < 2 {
            self.err("temperature range bars need a forecast of 2 or more days");
        }
        let (a, b) = (sunrise.map(|s| minutes(s)), sunset.map(|s| minutes(s)));
        if matches!(a, Some(None)) || matches!(b, Some(None)) {
            self.err("weather sunrise and sunset are HH:MM");
        }
        if let (Some(Some(a)), Some(Some(b))) = (a, b)
            && a >= b
        {
            self.err("weather sunrise is before sunset");
        }
        if (sunrise.is_some() || sunset.is_some()) && hourly.is_empty() {
            self.err("weather sunrise and sunset only shade the hourly strip, which is missing");
        }
    }

    pub(super) fn tile_feature(&mut self, f: &TileFeature) {
        match f {
            TileFeature::Trend { values, unit } => {
                if !(4..=48).contains(&values.len()) {
                    self.err("a trend holds 4 to 48 points");
                }
                self.opt_text(unit.as_ref());
            }
            TileFeature::Bar {
                value, max, tone, ..
            } => {
                self.value(value, true);
                if *max <= 0.0 {
                    self.err("bar max must be above 0");
                }
                if tone
                    .as_ref()
                    .is_some_and(|t| !BAR_TONES.contains(&t.as_str()))
                {
                    self.err("unknown tile bar tone");
                }
            }
            TileFeature::Modes {
                bind,
                options,
                action,
            } => {
                self.chips(bind, options);
                self.opt_action(action.as_ref(), &[]);
            }
            TileFeature::Slider {
                bind,
                min,
                max,
                step,
                action,
                ..
            } => {
                self.bind(bind, Kind::Number);
                self.range(*min, *max);
                if *step <= 0.0 {
                    self.err("step must be above 0");
                }
                self.opt_action(action.as_ref(), &[]);
            }
        }
    }

    /// Chips bound to a state key: at least two options and the current value among them.
    pub(super) fn chips(&mut self, bind: &str, options: &[crate::model::ChoiceOption]) {
        self.bind(bind, Kind::Any);
        if options.len() < 2 {
            self.err("chips need at least 2 options");
        }
        if let Some(cur) = self.state.get(bind)
            && !options.iter().any(|o| &o.value == cur)
        {
            self.err(format!("state `{bind}` is not one of the chips' values"));
        }
    }

    pub(super) fn thermostat_extras(
        &mut self,
        hvac: Option<&String>,
        sub: Option<&String>,
        presets: Option<&Presets>,
    ) {
        if let Some(h) = hvac {
            match h.strip_prefix('$') {
                Some(k) => self.key(k, Kind::Text),
                None if HVAC.contains(&h.as_str()) => {}
                None => self.err(format!(
                    "hvac `{h}` is not `$key` or one of {}",
                    HVAC.join(", ")
                )),
            }
        }
        self.opt_text(sub);
        if let Some(p) = presets {
            self.chips(&p.bind, &p.options);
            self.opt_action(p.action.as_ref(), &[]);
        }
    }

    pub(super) fn bars_extras(
        &mut self,
        has_auto: bool,
        warn_below: Option<f64>,
        error_below: Option<f64>,
        limit: Option<u8>,
        empty: Option<&String>,
    ) {
        if (warn_below.is_some() || error_below.is_some()) && !has_auto {
            self.err("warn_below and error_below only apply to bars with tone auto");
        }
        if let (Some(w), Some(e)) = (warn_below, error_below)
            && e >= w
        {
            self.err("error_below must be under warn_below");
        }
        self.list_extras(limit, empty);
    }

    pub(super) fn list_extras(&mut self, limit: Option<u8>, empty: Option<&String>) {
        if limit.is_some_and(|l| !(2..=20).contains(&l)) {
            self.err("a list limit is 2 to 20");
        }
        self.opt_text(empty);
    }

    pub(super) fn floor_select(&mut self, select: &str, rooms: &[crate::model::Room]) {
        self.bind(select, Kind::Names);
        if rooms.iter().any(|r| r.action.is_some()) {
            self.err(
                "a floorplan with `select` takes taps as selection, so its rooms have no action",
            );
        }
        if let Some(Value::Array(picked)) = self.state.get(select) {
            let names: BTreeSet<&str> = rooms.iter().map(|r| r.name.as_str()).collect();
            for p in picked.iter().filter_map(Value::as_str) {
                if !names.contains(p) {
                    self.err(format!("selected room `{p}` is not on the floorplan"));
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn chart_rules(
        &mut self,
        kind: ChartKind,
        labels: &[String],
        values: &[f64],
        series: &[ChartSeries],
        stack: Option<bool>,
        reference: Option<&ChartRef>,
        bands: &[ChartBand],
        compare: Option<&ChartCompare>,
        group: Option<ChartGroup>,
        agg_set: bool,
    ) {
        let n = labels.len();
        if labels.len() < 2 {
            self.err("a chart needs at least 2 labels and one value per label");
        }
        if values.is_empty() == series.is_empty() {
            self.err("a chart takes either `values` or `series`, not both and not neither");
        } else if !series.is_empty() {
            if !(2..=6).contains(&series.len()) {
                self.err("a chart with `series` holds 2 to 6 of them; one series uses `values`");
            }
            for s in series {
                self.text(&s.label);
                if s.values.len() != n {
                    self.err(format!("series `{}` needs one value per label", s.label));
                }
            }
        } else if values.len() != n {
            self.err("a chart needs at least 2 labels and one value per label");
        }
        if stack == Some(true) && (series.is_empty() || kind != ChartKind::Bars) {
            self.err("`stack` is for bar charts with `series`");
        }
        if let Some(r) = reference {
            self.opt_text(r.label.as_ref());
        }
        if bands.len() > 4 {
            self.err("a chart takes up to 4 bands");
        }
        for (i, b) in bands.iter().enumerate() {
            if b.from.is_none() && b.to.is_none() {
                self.err("a band needs `from`, `to` or both");
            }
            if let (Some(f), Some(t)) = (b.from, b.to)
                && f >= t
            {
                self.err("a band's `from` is below its `to`");
            }
            let (lo, hi) = (b.from.unwrap_or(f64::MIN), b.to.unwrap_or(f64::MAX));
            for o in &bands[i + 1..] {
                let (olo, ohi) = (o.from.unwrap_or(f64::MIN), o.to.unwrap_or(f64::MAX));
                if lo < ohi && olo < hi {
                    self.err("chart bands overlap");
                }
            }
        }
        if !bands.is_empty() && !series.is_empty() {
            self.err("bands colour one series; a chart with `series` has none");
        }
        if let Some(c) = compare {
            self.opt_text(c.label.as_ref());
            if !series.is_empty() {
                self.err("`compare` overlays one series; a chart with `series` has none");
            }
            if c.values.len() != n {
                self.err("compare needs one value per label");
            }
        }
        if agg_set && group.is_none() {
            self.err("`agg` only applies with `group`");
        }
        if group.is_some() {
            let dates: Vec<Option<(i32, u32, u32)>> =
                labels.iter().map(|l| date_parts(l)).collect();
            if dates.iter().any(Option::is_none) {
                self.err("grouping needs labels that are dates written YYYY-MM-DD");
            } else if dates.windows(2).any(|w| w[0] >= w[1]) {
                self.err("grouped labels run oldest to newest, one per day");
            }
        }
    }
}

/// The number of columns a sankey needs, or `None` when its links loop.
fn columns(nodes: &[SankeyNode], edges: &BTreeMap<&str, Vec<&str>>) -> Option<usize> {
    let mut depth: BTreeMap<&str, usize> = nodes.iter().map(|n| (n.id.as_str(), 0)).collect();
    // Bellman-Ford style longest path; more rounds than nodes means a loop.
    for round in 0..=nodes.len() {
        let mut changed = false;
        for (from, tos) in edges {
            let d = depth.get(from).copied().unwrap_or(0);
            for to in tos {
                if let Some(t) = depth.get_mut(to)
                    && *t < d + 1
                {
                    *t = d + 1;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
        if round == nodes.len() {
            return None;
        }
    }
    Some(depth.values().max().map_or(0, |m| m + 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::tests::{assert_error, errors};
    use serde_json::json;

    /// A preview whose one card holds `widget`, on top of the base sample's state.
    fn with(widget: &Value, state: &Value) -> Value {
        json!({ "preview": { "state": state, "cards": [ { "widgets": [ widget ] } ] } })
    }

    fn bad0(widget: &Value, needle: &str) {
        bad(widget, &json!({}), needle);
    }

    fn clean(widget: &Value, state: &Value) {
        assert_eq!(errors(&with(widget, state)), Vec::<String>::new());
    }

    fn bad(widget: &Value, state: &Value, needle: &str) {
        assert_error(with(widget, state), needle);
    }

    fn sankey(nodes: &[&str], links: &[(&str, &str, f64)]) -> Value {
        json!({ "type": "sankey",
            "nodes": nodes.iter().map(|n| json!({ "id": n, "label": n })).collect::<Vec<_>>(),
            "links": links.iter().map(|(a, b, v)| json!({ "from": a, "to": b, "value": v })).collect::<Vec<_>>() })
    }

    #[test]
    fn times_and_dates_parse() {
        assert_eq!(minutes("06:30"), Some(390));
        for bad in ["6:30", "24:00", "12:60", "12-30", "ab:cd", ""] {
            assert_eq!(minutes(bad), None, "{bad}");
        }
        for ok in ["07:00", "sunrise", "sunset+30", "sunrise-45", "sunrise+180"] {
            assert!(schedule_time_ok(ok), "{ok}");
        }
        for bad in [
            "sunrise+181",
            "sunrise+",
            "sunrise 30",
            "dawn",
            "sunset*5",
            "sunset+-5",
        ] {
            assert!(!schedule_time_ok(bad), "{bad}");
        }
        assert_eq!(date_parts("2028-02-29"), Some((2028, 2, 29)));
        assert_eq!(date_parts("2027-02-29"), None);
        assert_eq!(date_parts("2026-13-01"), None);
    }

    #[test]
    fn a_sankey_draws_forward_links_between_known_nodes() {
        clean(
            &sankey(
                &["grid", "home", "oven"],
                &[("grid", "home", 5.0), ("home", "oven", 2.0)],
            ),
            &json!({}),
        );
        bad0(
            &sankey(&["grid", "home"], &[("grid", "hom", 5.0)]),
            "unknown node `hom`",
        );
        bad0(
            &sankey(
                &["a", "b", "c"],
                &[("a", "b", 1.0), ("b", "c", 1.0), ("c", "a", 1.0)],
            ),
            "form a loop",
        );
        bad0(
            &sankey(&["a", "b", "c"], &[("a", "b", 1.0)]),
            "node `c` has no link",
        );
        bad0(
            &sankey(&["a", "b"], &[("a", "a", 1.0), ("a", "b", 1.0)]),
            "to itself",
        );
        bad0(&sankey(&["a", "b"], &[("a", "b", -1.0)]), "is not negative");
    }

    #[test]
    fn a_sankey_is_bounded_in_nodes_and_columns() {
        let ids: Vec<String> = (0..9).map(|i| format!("n{i}")).collect();
        let names: Vec<&str> = ids.iter().map(String::as_str).collect();
        let links: Vec<(&str, &str, f64)> = names.windows(2).map(|w| (w[0], w[1], 1.0)).collect();
        bad0(&sankey(&names, &links), "holds 2 to 8 nodes");
        bad0(&sankey(&names[..5], &links[..4]), "at most 4 columns");
        clean(&sankey(&names[..4], &links[..3]), &json!({}));
    }

    #[test]
    fn a_flow_draws_at_most_four_devices() {
        let node = |id: &str, pos: &str| json!({ "id": id, "icon": "bolt", "label": id, "value": 1, "pos": pos });
        let dev = json!({ "icon": "plug", "label": "Oven", "value": 1200, "unit": "W" });
        let flow = |devices: usize, threshold: f64| {
            json!({ "type": "flow",
            "nodes": [ node("home", "center"), node("grid", "left") ],
            "links": [ { "from": "grid", "to": "home", "value": 1 } ],
            "devices": vec![dev.clone(); devices], "threshold": threshold })
        };
        clean(&flow(4, 1000.0), &json!({}));
        bad(&flow(5, 1000.0), &json!({}), "up to 4 device circles");
        bad(&flow(1, 0.0), &json!({}), "threshold must be above 0");
        let mut low = flow(1, 1000.0);
        low["nodes"]
            .as_array_mut()
            .unwrap()
            .push(node("battery", "bottom"));
        bad(&low, &json!({}), "no flow node sits there");
    }

    fn room(extra: &Value) -> Value {
        let mut r = json!({ "name": "Kitchen", "icon": "fork", "temp": 21.4, "humidity": 48, "lights": "$n",
            "presence": "$here", "toggles": [ { "icon": "bulb", "label": "Light", "bind": "here" } ] });
        for (k, v) in extra.as_object().unwrap() {
            r[k] = v.clone();
        }
        json!({ "type": "room", "items": [ r ] })
    }

    #[test]
    fn a_room_card_holds_readings_and_two_toggles() {
        let st = json!({ "n": 2, "here": true });
        clean(&room(&json!({})), &st);
        let three = json!({ "toggles": [
            { "icon": "bulb", "label": "A", "bind": "here" }, { "icon": "bulb", "label": "B", "bind": "here" },
            { "icon": "bulb", "label": "C", "bind": "here" } ] });
        bad(&room(&three), &st, "more than 2 quick toggles");
        bad(&room(&json!({ "humidity": 140 })), &st, "up to 100");
        bad(&room(&json!({ "lights": -1 })), &st, "is not negative");
        bad(
            &room(&json!({ "toggles": [ { "icon": "bulb", "label": "A", "bind": "n" } ] })),
            &st,
            "state `n` must be a boolean",
        );
    }

    fn schedule(slot: &Value) -> (Value, Value) {
        (
            json!({ "type": "schedule", "bind": "sched" }),
            json!({ "sched": [ slot ] }),
        )
    }

    #[test]
    fn a_schedule_slot_has_days_times_and_a_switch() {
        let ok = json!({ "days": ["mon", "tue"], "from": "06:30", "to": "sunrise+30", "on": true });
        let (w, st) = schedule(&ok);
        clean(&w, &st);
        let slot = |k: &str, v: Value| {
            let mut s = ok.clone();
            s[k] = v;
            s
        };
        for (slot, needle) in [
            (slot("days", json!(["mon", "mon"])), "without repeats"),
            (slot("days", json!(["monday"])), "without repeats"),
            (slot("from", json!("7:00")), "times are HH:MM"),
            (slot("to", json!("sunset+240")), "times are HH:MM"),
            (slot("to", json!("06:30")), "same time"),
            (slot("on", json!("yes")), "`on` as a boolean"),
            (slot("extra", json!(1)), "unknown field `extra`"),
        ] {
            let (w, st) = schedule(&slot);
            bad(&w, &st, needle);
        }
        bad(&w, &json!({ "sched": [] }), "holds 1 to 6 slots");
        bad(
            &json!({ "type": "schedule", "bind": "sched", "sunrise": "07:00", "sunset": "06:00" }),
            &st,
            "sunrise is before sunset",
        );
    }

    fn calendar(event: &Value) -> Value {
        json!({ "type": "calendar", "now": "08:10",
            "calendars": [ { "id": "family", "label": "Family" }, { "id": "bins", "label": "Bins", "color": "grey", "icon": "trash" } ],
            "events": [ event ] })
    }

    #[test]
    fn calendar_events_name_a_calendar_and_real_times() {
        let st = json!({});
        let ok = json!({ "title": "School run", "calendar": "family", "start": "08:00", "end": "08:45" });
        clean(&calendar(&ok), &st);
        clean(
            &calendar(
                &json!({ "title": "Bins", "calendar": "bins", "all_day": true, "end": "09:00", "day": 2 }),
            ),
            &st,
        );
        let ev = |k: &str, v: Value| {
            let mut e = ok.clone();
            e[k] = v;
            e
        };
        for (e, needle) in [
            (ev("calendar", json!("work")), "unknown calendar `work`"),
            (ev("end", json!("07:00")), "ends before it starts"),
            (ev("start", json!("8am")), "times are HH:MM"),
            (ev("day", json!(46)), "more than 45 days away"),
            (ev("all_day", json!(true)), "has no start time"),
        ] {
            bad(&calendar(&e), &st, needle);
        }
        bad(
            &calendar(&json!({ "title": "x", "calendar": "family" })),
            &st,
            "needs a start",
        );
        let mut w = calendar(&ok);
        w["calendars"][0]["color"] = json!("pink");
        bad(&w, &st, "colour `pink`");
        w["calendars"][0]["color"] = json!("blue");
        w["calendars"][1]["id"] = json!("family");
        bad(&w, &st, "appears twice");
    }

    #[test]
    fn the_sun_runs_dawn_to_dusk_in_order() {
        let sun = |dawn: &str, rise: &str, set: &str| json!({ "type": "sun", "dawn": dawn, "sunrise": rise, "sunset": set, "dusk": "21:00", "now": "12:00" });
        clean(&sun("05:50", "06:30", "19:45"), &json!({}));
        bad(
            &sun("06:40", "06:30", "19:45"),
            &json!({}),
            "sun sunrise must be after dawn",
        );
        bad(
            &sun("05:50", "06:30", "21:30"),
            &json!({}),
            "sun dusk must be after sunset",
        );
        bad(
            &sun("05:50", "6:30", "19:45"),
            &json!({}),
            "sun sunrise is HH:MM",
        );
    }

    #[test]
    fn weather_extras_need_what_they_draw() {
        let wx = |extra: &Value| {
            let mut w =
                json!({ "type": "weather", "condition": "sunny", "temp": 20, "unit": "°C" });
            for (k, v) in extra.as_object().unwrap() {
                w[k] = v.clone();
            }
            w
        };
        let hourly = json!([ { "time": "14", "condition": "sunny", "temp": 20 }, { "time": "15", "condition": "rainy", "temp": 18, "rain": 60 } ]);
        let fc = json!([ { "day": "Tue", "condition": "sunny", "hi": 21, "lo": 9 }, { "day": "Wed", "condition": "rainy", "hi": 17, "lo": 10 } ]);
        let st = json!({});
        clean(
            &wx(
                &json!({ "hourly": hourly, "forecast": fc, "ranges": true, "sunrise": "06:40", "sunset": "19:10" }),
            ),
            &st,
        );
        bad(
            &wx(&json!({ "ranges": true })),
            &st,
            "need a forecast of 2 or more days",
        );
        bad(
            &wx(&json!({ "sunrise": "06:40" })),
            &st,
            "only shade the hourly strip",
        );
        bad(
            &wx(
                &json!({ "hourly": [ { "time": "14", "condition": "sunny", "temp": 20 }, { "time": "15", "condition": "hot", "temp": 18 } ] }),
            ),
            &st,
            "not a Home Assistant weather condition",
        );
        bad(
            &wx(&json!({ "hourly": [ { "time": "14", "condition": "sunny", "temp": 20 } ] })),
            &st,
            "holds 2 to 24 hours",
        );
    }

    #[test]
    fn tile_features_validate_their_own_fields() {
        let tile = |f: &Value| json!({ "type": "tile", "icon": "bulb", "name": "Lamp", "state": "On", "feature": f });
        let st = json!({ "pct": 40, "mode": "low" });
        clean(
            &tile(&json!({ "kind": "trend", "values": [1, 2, 3, 4, 5] })),
            &st,
        );
        clean(
            &tile(&json!({ "kind": "bar", "value": "$pct", "max": 100 })),
            &st,
        );
        clean(
            &tile(
                &json!({ "kind": "slider", "bind": "pct", "min": 0, "max": 100, "step": 5, "unit": "%" }),
            ),
            &st,
        );
        clean(
            &tile(
                &json!({ "kind": "modes", "bind": "mode", "options": [ { "value": "low", "label": "Low" }, { "value": "high", "label": "High" } ] }),
            ),
            &st,
        );
        bad(
            &tile(&json!({ "kind": "trend", "values": [1, 2] })),
            &st,
            "trend holds 4 to 48 points",
        );
        bad(
            &tile(&json!({ "kind": "bar", "value": "$pct", "max": 0 })),
            &st,
            "bar max must be above 0",
        );
        bad(
            &tile(
                &json!({ "kind": "modes", "bind": "mode", "options": [ { "value": "mid", "label": "Mid" }, { "value": "high", "label": "High" } ] }),
            ),
            &st,
            "not one of the chips' values",
        );
        bad(
            &tile(
                &json!({ "kind": "slider", "bind": "pct", "min": 10, "max": 10, "step": 5, "unit": "%" }),
            ),
            &st,
            "min must be below max",
        );
    }

    #[test]
    fn a_thermostat_names_its_hvac_action_and_presets() {
        let th = |extra: &Value| {
            let mut w = json!({ "type": "thermostat", "label": "Lounge", "current": 19, "bind": "target", "min": 10, "max": 28, "step": 0.5, "unit": "°C" });
            for (k, v) in extra.as_object().unwrap() {
                w[k] = v.clone();
            }
            w
        };
        let st = json!({ "target": 21, "act": "heating", "preset": "home" });
        let presets = json!({ "bind": "preset", "options": [ { "value": "home", "label": "Home" }, { "value": "away", "label": "Away" } ] });
        clean(
            &th(&json!({ "hvac": "$act", "sub": "Humidity 45%", "presets": presets })),
            &st,
        );
        clean(&th(&json!({ "hvac": "cooling" })), &st);
        bad(
            &th(&json!({ "hvac": "warming" })),
            &st,
            "hvac `warming` is not",
        );
        bad(
            &th(&json!({ "hvac": "$target" })),
            &st,
            "state `target` must be a string",
        );
        bad(
            &th(
                &json!({ "presets": { "bind": "preset", "options": [ { "value": "home", "label": "Home" } ] } }),
            ),
            &st,
            "chips need at least 2 options",
        );
    }

    fn chart(extra: &Value) -> Value {
        let mut w = json!({ "type": "chart", "kind": "bars", "unit": "kWh",
            "labels": ["a", "b", "c"], "values": [1, 2, 3] });
        for (k, v) in extra.as_object().unwrap() {
            w[k] = v.clone();
        }
        w
    }

    #[test]
    fn chart_values_and_series_are_exclusive_and_aligned() {
        let st = json!({});
        let two = json!([ { "label": "Day", "values": [1, 2, 3] }, { "label": "Night", "values": [2, 1, 1] } ]);
        clean(
            &chart(&json!({ "ref": { "value": 2, "label": "Target" } })),
            &st,
        );
        let mut s = chart(&json!({ "series": two, "stack": true }));
        s.as_object_mut().unwrap().remove("values");
        clean(&s, &st);
        bad(
            &chart(&json!({ "series": two })),
            &st,
            "either `values` or `series`",
        );
        let mut short = s.clone();
        short["series"][1]["values"] = json!([1, 2]);
        bad(&short, &st, "series `Night` needs one value per label");
        bad(
            &chart(&json!({ "stack": true })),
            &st,
            "`stack` is for bar charts with `series`",
        );
        bad(
            &chart(&json!({ "values": [1, 2] })),
            &st,
            "one value per label",
        );
    }

    #[test]
    fn chart_bands_compare_and_grouping_are_consistent() {
        let st = json!({});
        let b = |f: Option<f64>, t: Option<f64>, tone: &str| json!({ "from": f, "to": t, "tone": tone });
        clean(
            &chart(&json!({ "bands": [ b(None, Some(1.0), "ok"), b(Some(2.5), None, "error") ] })),
            &st,
        );
        bad(
            &chart(&json!({ "bands": [ b(None, Some(2.0), "ok"), b(Some(1.0), None, "error") ] })),
            &st,
            "chart bands overlap",
        );
        bad(
            &chart(&json!({ "bands": [ b(Some(3.0), Some(1.0), "ok") ] })),
            &st,
            "`from` is below its `to`",
        );
        bad(
            &chart(&json!({ "bands": [ json!({ "tone": "ok" }) ] })),
            &st,
            "`from`, `to` or both",
        );
        clean(
            &chart(&json!({ "compare": { "label": "Last week", "values": [2, 2, 2] } })),
            &st,
        );
        bad(
            &chart(&json!({ "compare": { "values": [2, 2] } })),
            &st,
            "compare needs one value per label",
        );
        bad(
            &chart(&json!({ "agg": "avg" })),
            &st,
            "`agg` only applies with `group`",
        );
        bad(
            &chart(&json!({ "group": "week" })),
            &st,
            "labels that are dates",
        );
        let dated = json!({ "labels": ["2026-10-01", "2026-10-02", "2026-10-03"], "group": "week", "agg": "sum" });
        clean(&chart(&dated), &st);
        let mut backwards = dated.clone();
        backwards["labels"] = json!(["2026-10-03", "2026-10-02", "2026-10-01"]);
        bad(&chart(&backwards), &st, "oldest to newest");
    }

    #[test]
    fn a_selecting_floorplan_holds_names_and_no_room_actions() {
        let plan = |action: bool, picked: &Value| {
            let mut room = json!({ "name": "Kitchen", "x": 0, "y": 0, "w": 4, "h": 4 });
            if action {
                room["action"] = json!({ "toast": "x" });
            }
            (
                json!({ "type": "floorplan", "select": "picked", "rooms": [ room, { "name": "Hall", "x": 4, "y": 0, "w": 4, "h": 4 } ] }),
                json!({ "picked": picked }),
            )
        };
        let (w, st) = plan(false, &json!(["Kitchen"]));
        clean(&w, &st);
        let (w, st) = plan(true, &json!(["Kitchen"]));
        bad(&w, &st, "rooms have no action");
        let (w, st) = plan(false, &json!(["Attic"]));
        bad(&w, &st, "selected room `Attic` is not on the floorplan");
        let (w, st) = plan(false, &json!("Kitchen"));
        bad(&w, &st, "must be an array of strings");
    }

    #[test]
    fn lists_limit_and_battery_thresholds_are_consistent() {
        let bars = |extra: &Value| {
            let mut w = json!({ "type": "bars", "items": [ { "label": "A", "value": 10, "max": 100, "tone": "auto", "sub": "2 days ago" } ] });
            for (k, v) in extra.as_object().unwrap() {
                w[k] = v.clone();
            }
            w
        };
        let st = json!({});
        clean(
            &bars(
                &json!({ "error_below": 20, "warn_below": 55, "limit": 8, "empty": "None, all good" }),
            ),
            &st,
        );
        bad(
            &bars(&json!({ "error_below": 60, "warn_below": 55 })),
            &st,
            "error_below must be under warn_below",
        );
        bad(&bars(&json!({ "limit": 1 })), &st, "list limit is 2 to 20");
        let mut plain = bars(&json!({ "warn_below": 55 }));
        plain["items"][0]["tone"] = json!("info");
        bad(&plain, &st, "only apply to bars with tone auto");
    }
}
