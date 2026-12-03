//! The sample format of `samples/SCHEMA.md`. Unknown fields are errors, so a typo in a sample
//! fails the check instead of silently drawing nothing.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

pub use manifest_rules::{Access, Grant};

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CategoryFile {
    pub category: Category,
    pub samples: Vec<Sample>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Category {
    pub id: String,
    pub name: String,
    pub icon: String,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Build,
    Refuse,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Sample {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub blurb: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chip: Option<String>,
    pub outcome: Outcome,
    pub prompt: String,
    pub reply: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<Access>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<Grant>,
    pub checks: Vec<Check>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<Preview>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub followups: Vec<Followup>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub when: String,
    pub then: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forbid: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Followup {
    pub chip: String,
    pub prompt: String,
    pub reply: String,
    pub access: Access,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<Grant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<Vec<Check>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<Preview>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Preview {
    #[serde(default)]
    pub state: Map<String, Value>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tick: BTreeMap<String, f64>,
    pub cards: Vec<Card>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show: Option<Value>,
    pub widgets: Vec<Widget>,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Tone {
    Info,
    Warn,
    Error,
    Ok,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Action {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<OneOrMany>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Map<String, Value>>,
    #[serde(rename = "do", default, skip_serializing_if = "Vec::is_empty")]
    pub ops: Vec<Op>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toast: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(untagged)]
pub enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    pub fn items(&self) -> Vec<&str> {
        match self {
            Self::One(s) => vec![s.as_str()],
            Self::Many(v) => v.iter().map(String::as_str).collect(),
        }
    }
}

/// One state change. Exactly one of `set`, `toggle`, `add` and `clear_done` is given.
#[derive(Debug, Deserialize, Serialize, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct Op {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toggle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub add: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clear_done: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    Primary,
    Plain,
    Danger,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Sort {
    Asc,
    Desc,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChartKind {
    Bars,
    Line,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ClockFormat {
    Time,
    Datetime,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    Text,
    Number,
    Date,
    Time,
    Select,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Row {
    pub icon: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toggle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<Action>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show: Option<Value>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ButtonItem {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub action: Action,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<Style>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show: Option<Value>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StatItem {
    pub label: String,
    pub value: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show: Option<Value>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BarItem {
    pub label: String,
    pub value: Value,
    pub max: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show: Option<Value>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChoiceOption {
    pub value: Value,
    pub label: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChecklistAdd {
    pub placeholder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<Action>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChecklistClear {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<Action>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgendaItem {
    pub time: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show: Option<Value>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FormField {
    pub label: String,
    pub bind: String,
    pub kind: FieldKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Submit {
    pub label: String,
    pub action: Action,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ComputeInput {
    pub label: String,
    pub bind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<f64>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ComputeOutput {
    pub label: String,
    pub expr: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digits: Option<u8>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TallyItem {
    pub label: String,
    pub bind: String,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Pos {
    Center,
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FlowNode {
    pub id: String,
    pub icon: String,
    pub label: String,
    pub value: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    pub pos: Pos,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FlowLink {
    pub from: String,
    pub to: String,
    pub value: Value,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RingItem {
    pub label: String,
    pub value: Value,
    pub max: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show: Option<Value>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Room {
    pub name: String,
    pub x: u8,
    pub y: u8,
    pub w: u8,
    pub h: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<Action>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ForecastDay {
    pub day: String,
    pub condition: String,
    pub hi: f64,
    pub lo: f64,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ZoneItem {
    pub name: String,
    pub icon: String,
    pub people: Vec<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FlowDevice {
    pub icon: String,
    pub label: String,
    pub value: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SankeyNode {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SankeyLink {
    pub from: String,
    pub to: String,
    pub value: Value,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RoomToggle {
    pub icon: String,
    pub label: String,
    pub bind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<Action>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RoomCard {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub humidity: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lights: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doors: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presence: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub toggles: Vec<RoomToggle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<Action>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show: Option<Value>,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CalView {
    Day,
    Week,
    List,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CalendarSource {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CalendarEvent {
    pub title: String,
    pub calendar: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub all_day: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show: Option<Value>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HourlyItem {
    pub time: String,
    pub condition: String,
    pub temp: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rain: Option<f64>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Presets {
    pub bind: String,
    pub options: Vec<ChoiceOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<Action>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TileFeature {
    Trend {
        values: Vec<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
    },
    Bar {
        value: Value,
        max: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tone: Option<String>,
    },
    Modes {
        bind: String,
        options: Vec<ChoiceOption>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<Action>,
    },
    Slider {
        bind: String,
        min: f64,
        max: f64,
        step: f64,
        unit: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<Action>,
    },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChartSeries {
    pub label: String,
    pub values: Vec<f64>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChartRef {
    pub value: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChartBand {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<f64>,
    pub tone: Tone,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChartCompare {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub values: Vec<f64>,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChartGroup {
    Day,
    Week,
    Month,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Agg {
    Sum,
    Avg,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TimerStyle {
    Plain,
    Bar,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::large_enum_variant)] // parsed once per sample, never in bulk
pub enum Widget {
    Thermostat {
        label: String,
        current: Value,
        bind: String,
        min: f64,
        max: f64,
        step: f64,
        unit: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hvac: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sub: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        presets: Option<Presets>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<Action>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Flow {
        nodes: Vec<FlowNode>,
        links: Vec<FlowLink>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        threshold: Option<f64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        devices: Vec<FlowDevice>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Heatmap {
        rows: Vec<String>,
        columns: Vec<String>,
        values: Vec<Vec<f64>>,
        unit: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Rings {
        items: Vec<RingItem>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Floorplan {
        rooms: Vec<Room>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        select: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Weather {
        condition: String,
        temp: Value,
        unit: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sub: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        forecast: Vec<ForecastDay>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        hourly: Vec<HourlyItem>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ranges: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sunrise: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sunset: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Zones {
        items: Vec<ZoneItem>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Media {
        title: String,
        artist: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sub: Option<String>,
        bind: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        position: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        play: Option<Action>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pause: Option<Action>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next: Option<Action>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prev: Option<Action>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Sankey {
        nodes: Vec<SankeyNode>,
        links: Vec<SankeyLink>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        other: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Room {
        items: Vec<RoomCard>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Schedule {
        bind: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sunrise: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sunset: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<Action>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Calendar {
        calendars: Vec<CalendarSource>,
        events: Vec<CalendarEvent>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<CalView>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        now: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Sun {
        sunrise: String,
        sunset: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dawn: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dusk: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        noon: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        now: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Tile {
        icon: String,
        name: String,
        state: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tone: Option<Tone>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        feature: Option<TileFeature>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<Action>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Rows {
        items: Vec<Row>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        empty: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Buttons {
        items: Vec<ButtonItem>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Stats {
        items: Vec<StatItem>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Bars {
        items: Vec<BarItem>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sort: Option<Sort>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        warn_below: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_below: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        empty: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Chart {
        kind: ChartKind,
        labels: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        values: Vec<f64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        series: Vec<ChartSeries>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stack: Option<bool>,
        unit: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        now: Option<usize>,
        #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
        reference: Option<ChartRef>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        bands: Vec<ChartBand>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        compare: Option<ChartCompare>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group: Option<ChartGroup>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agg: Option<Agg>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Gauge {
        label: String,
        value: Value,
        min: f64,
        max: f64,
        unit: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Stepper {
        label: String,
        bind: String,
        step: f64,
        min: f64,
        max: f64,
        unit: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<Action>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Slider {
        label: String,
        bind: String,
        min: f64,
        max: f64,
        step: f64,
        unit: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<Action>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Choice {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        bind: String,
        options: Vec<ChoiceOption>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<Action>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Checklist {
        bind: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        add: Option<ChecklistAdd>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        clear: Option<ChecklistClear>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        toggle_action: Option<Action>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Agenda {
        items: Vec<AgendaItem>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Notice {
        tone: Tone,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Clock {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        format: Option<ClockFormat>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Timer {
        label: String,
        bind: String,
        seconds: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style: Option<TimerStyle>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<Action>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cancel: Option<Action>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Camera {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sub: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Form {
        fields: Vec<FormField>,
        submit: Submit,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Table {
        columns: Vec<String>,
        rows: Vec<Vec<Value>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Compute {
        inputs: Vec<ComputeInput>,
        outputs: Vec<ComputeOutput>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Calculator {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Countdown {
        bind: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        add: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Stopwatch {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Dice {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sides: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        count: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Picker {
        label: String,
        options: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Notes {
        bind: String,
        placeholder: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
    Tally {
        items: Vec<TallyItem>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<Action>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        show: Option<Value>,
    },
}
