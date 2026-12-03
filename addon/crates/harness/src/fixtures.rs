//! `tests/acceptance.json` (architecture section 8) as typed data, and the regression home
//! generated from a sample's access object.

use std::collections::BTreeMap;

use manifest_rules::Access;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// The default harness clock.
pub const DEFAULT_NOW: &str = "2026-01-01T12:00:00Z";

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Acceptance {
    pub schema: u32,
    #[serde(default)]
    pub fixtures: Fixtures,
    #[serde(default)]
    pub tests: Vec<Test>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Fixtures {
    #[serde(default)]
    pub states: Vec<StateFixture>,
    #[serde(default)]
    pub areas: Vec<AreaFixture>,
    #[serde(default)]
    pub entity_areas: BTreeMap<String, String>,
    #[serde(default)]
    pub user: UserFixture,
    #[serde(default)]
    pub stores: StoresFixture,
    #[serde(default)]
    pub fetch: Vec<FetchFixture>,
    #[serde(default)]
    pub registry: BTreeMap<String, RegistryFixture>,
    #[serde(default)]
    pub floors: Vec<FloorFixture>,
    #[serde(default)]
    pub labels: Vec<LabelFixture>,
    #[serde(default)]
    pub history: BTreeMap<String, Vec<HistoryPoint>>,
    #[serde(default)]
    pub responses: BTreeMap<String, Map<String, Value>>,
    #[serde(default)]
    pub now: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StateFixture {
    pub entity_id: String,
    pub state: String,
    #[serde(default)]
    pub attributes: Map<String, Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AreaFixture {
    pub area_id: String,
    pub name: String,
    #[serde(default)]
    pub floor_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FloorFixture {
    pub floor_id: String,
    pub name: String,
    #[serde(default)]
    pub level: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LabelFixture {
    pub label_id: String,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UserFixture {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub is_admin: bool,
}

impl Default for UserFixture {
    fn default() -> Self {
        Self {
            id: "test-user".into(),
            name: "Alex".into(),
            is_admin: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(deny_unknown_fields)]
pub struct StoresFixture {
    #[serde(default)]
    pub user: Map<String, Value>,
    #[serde(default)]
    pub shared: Map<String, Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FetchFixture {
    #[serde(default = "get")]
    pub method: String,
    pub url: String,
    pub status: u16,
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub body: String,
}

fn get() -> String {
    "GET".into()
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(deny_unknown_fields, default)]
pub struct RegistryFixture {
    pub name: Option<String>,
    pub original_name: Option<String>,
    pub device_name: Option<String>,
    pub labels: Vec<String>,
    pub device_class: Option<String>,
    pub entity_category: Option<String>,
    pub hidden: bool,
    /// The registry device the entity belongs to; entities that share it are siblings.
    pub device_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryPoint {
    pub t: String,
    #[serde(default)]
    pub v: Option<Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Test {
    pub name: String,
    #[serde(default)]
    pub checks: Vec<usize>,
    #[serde(default = "phone")]
    pub viewports: Vec<Viewport>,
    #[serde(default)]
    pub steps: Vec<Step>,
    #[serde(default)]
    pub expect: Expect,
}

fn phone() -> Vec<Viewport> {
    vec![Viewport::Phone]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Viewport {
    Phone,
    Desktop,
}

impl Viewport {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Phone => "phone",
            Self::Desktop => "desktop",
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    #[serde(default)]
    pub calls: Vec<ExpectCall>,
    #[serde(default)]
    pub forbid: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectCall {
    pub service: String,
    #[serde(default)]
    pub target: StringOrList,
    #[serde(default)]
    pub data: Map<String, Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(untagged)]
pub enum StringOrList {
    #[default]
    None,
    One(String),
    Many(Vec<String>),
}

impl StringOrList {
    #[must_use]
    pub fn to_vec(&self) -> Vec<String> {
        match self {
            Self::None => Vec::new(),
            Self::One(s) => vec![s.clone()],
            Self::Many(v) => v.clone(),
        }
    }
}

/// One way to find an element.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum Locator {
    Text { text: String },
    Role { role: String, name: String },
    Css { css: String },
}

impl Locator {
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Text { text } => format!("text \"{text}\""),
            Self::Role { role, name } => format!("{role} \"{name}\""),
            Self::Css { css } => format!("css {css}"),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawStep {
    click: Option<Locator>,
    fill: Option<Locator>,
    select: Option<Locator>,
    value: Option<String>,
    state: Option<StateFixture>,
    advance: Option<u64>,
    wait_text: Option<String>,
    expect_text: Option<String>,
    expect_no_text: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(try_from = "RawStep", into = "RawStep")]
pub enum Step {
    Click(Locator),
    Fill(Locator, String),
    Select(Locator, String),
    State(StateFixture),
    Advance(u64),
    WaitText(String),
    ExpectText(String),
    ExpectNoText(String),
}

impl TryFrom<RawStep> for Step {
    type Error = String;

    fn try_from(r: RawStep) -> Result<Self, String> {
        let actions = [
            r.click.is_some(),
            r.fill.is_some(),
            r.select.is_some(),
            r.state.is_some(),
            r.advance.is_some(),
            r.wait_text.is_some(),
            r.expect_text.is_some(),
            r.expect_no_text.is_some(),
        ];
        if actions.iter().filter(|a| **a).count() != 1 {
            return Err("a step has exactly one of click, fill, select, state, advance, wait_text, expect_text, expect_no_text".into());
        }
        let needs_value = r.fill.is_some() || r.select.is_some();
        if needs_value != r.value.is_some() {
            return Err("`value` goes with fill and select, and with nothing else".into());
        }
        Ok(if let Some(l) = r.click {
            Self::Click(l)
        } else if let Some(l) = r.fill {
            Self::Fill(l, r.value.unwrap_or_default())
        } else if let Some(l) = r.select {
            Self::Select(l, r.value.unwrap_or_default())
        } else if let Some(s) = r.state {
            Self::State(s)
        } else if let Some(ms) = r.advance {
            Self::Advance(ms)
        } else if let Some(t) = r.wait_text {
            Self::WaitText(t)
        } else if let Some(t) = r.expect_text {
            Self::ExpectText(t)
        } else {
            Self::ExpectNoText(r.expect_no_text.unwrap_or_default())
        })
    }
}

impl From<Step> for RawStep {
    fn from(s: Step) -> Self {
        let mut raw = Self {
            click: None,
            fill: None,
            select: None,
            value: None,
            state: None,
            advance: None,
            wait_text: None,
            expect_text: None,
            expect_no_text: None,
        };
        match s {
            Step::Click(l) => raw.click = Some(l),
            Step::Fill(l, v) => {
                raw.fill = Some(l);
                raw.value = Some(v);
            }
            Step::Select(l, v) => {
                raw.select = Some(l);
                raw.value = Some(v);
            }
            Step::State(st) => raw.state = Some(st),
            Step::Advance(ms) => raw.advance = Some(ms),
            Step::WaitText(t) => raw.wait_text = Some(t),
            Step::ExpectText(t) => raw.expect_text = Some(t),
            Step::ExpectNoText(t) => raw.expect_no_text = Some(t),
        }
        raw
    }
}

impl Acceptance {
    /// # Errors
    /// Returns the parse error with its position.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let a: Self = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if a.schema != 1 {
            return Err(format!("schema {} is not 1", a.schema));
        }
        Ok(a)
    }
}

/// Fixture attributes by domain for a generated entity.
fn generated(domain: &str, entity_id: &str, index: usize, class: Option<&str>) -> StateFixture {
    let object = entity_id.split_once('.').map_or(entity_id, |(_, o)| o);
    let mut attributes = Map::new();
    attributes.insert("friendly_name".into(), json!(title_case(object)));
    if let Some(c) = class {
        attributes.insert("device_class".into(), json!(c));
    }
    let on = !index.is_multiple_of(3);
    let state = match domain {
        "light" | "switch" | "fan" | "input_boolean" | "siren" | "humidifier" => {
            if domain == "light" && on {
                attributes.insert("brightness".into(), json!(180));
            }
            if on { "on" } else { "off" }.to_string()
        }
        "binary_sensor" | "automation" => if on { "on" } else { "off" }.to_string(),
        "sensor" => {
            attributes.insert("state_class".into(), json!("measurement"));
            let unit = match class {
                Some("battery" | "humidity") => "%",
                Some("temperature") => "\u{b0}C",
                Some("energy") => "kWh",
                _ => "W",
            };
            attributes.insert("unit_of_measurement".into(), json!(unit));
            #[allow(clippy::cast_precision_loss)]
            let value = 10.0 + (index % 40) as f64 * 1.5;
            format!("{value}")
        }
        "number" | "input_number" => {
            attributes.insert("min".into(), json!(0));
            attributes.insert("max".into(), json!(100));
            attributes.insert("step".into(), json!(1));
            "40".into()
        }
        "climate" => {
            attributes.insert("current_temperature".into(), json!(20.5));
            attributes.insert("temperature".into(), json!(21));
            attributes.insert("hvac_modes".into(), json!(["off", "heat"]));
            attributes.insert("min_temp".into(), json!(7));
            attributes.insert("max_temp".into(), json!(30));
            attributes.insert("target_temp_step".into(), json!(0.5));
            "heat".into()
        }
        "cover" => if on { "open" } else { "closed" }.to_string(),
        "lock" => if on { "locked" } else { "unlocked" }.to_string(),
        "person" | "device_tracker" => "home".into(),
        "media_player" => {
            attributes.insert("media_title".into(), json!("Title"));
            "playing".into()
        }
        "weather" => {
            attributes.insert("temperature".into(), json!(18));
            attributes.insert("temperature_unit".into(), json!("\u{b0}C"));
            "sunny".into()
        }
        "timer" | "camera" => "idle".into(),
        "input_select" | "select" => {
            attributes.insert("options".into(), json!(["one", "two"]));
            "one".into()
        }
        "counter" => "3".into(),
        "alarm_control_panel" => "disarmed".into(),
        "sun" => "above_horizon".into(),
        _ => "on".into(),
    };
    StateFixture {
        entity_id: entity_id.to_string(),
        state,
        attributes,
    }
}

fn title_case(object: &str) -> String {
    let spaced = object.replace('_', " ");
    let mut chars = spaced.chars();
    chars.next().map_or_else(String::new, |c| {
        c.to_uppercase().collect::<String>() + chars.as_str()
    })
}

impl Fixtures {
    /// The regression home (architecture section 8): each read or owned entity id becomes an
    /// entity, each `domain.*` read adds three entities of that domain and each
    /// `domain.*[class]` read adds two with that device class.
    #[must_use]
    pub fn regression(access: &Access) -> Self {
        let mut states: BTreeMap<String, StateFixture> = BTreeMap::new();
        let put = |states: &mut BTreeMap<String, StateFixture>,
                   domain: &str,
                   id: String,
                   class: Option<&str>| {
            let index = states.len();
            states
                .entry(id.clone())
                .or_insert_with(|| generated(domain, &id, index, class));
        };
        for entry in access.reads.iter().chain(&access.owns) {
            match manifest_rules::parse_sel(entry) {
                Some(manifest_rules::Sel::Entity(d, _)) => put(&mut states, d, entry.clone(), None),
                Some(manifest_rules::Sel::Domain(d, class)) => {
                    let count = if class.is_some() { 2 } else { 3 };
                    for i in 1..=count {
                        let id = match class {
                            Some(c) => format!("{d}.{c}_{i}"),
                            None => format!("{d}.{d}_{i}"),
                        };
                        put(&mut states, d, id, class);
                    }
                }
                _ => {}
            }
        }
        Self {
            states: states.into_values().collect(),
            ..Self::default()
        }
    }

    /// The same home with every entity unavailable.
    #[must_use]
    pub fn unavailable(&self) -> Self {
        let mut f = self.clone();
        for s in &mut f.states {
            s.state = "unavailable".into();
        }
        f
    }

    /// The same states with nothing else: no areas, registry rows, history or responses, and
    /// every list-valued attribute empty.
    #[must_use]
    pub fn emptied(&self) -> Self {
        let mut f = self.clone();
        f.areas.clear();
        f.entity_areas.clear();
        f.registry.clear();
        f.floors.clear();
        f.labels.clear();
        f.history.clear();
        f.responses.clear();
        for s in &mut f.states {
            for v in s.attributes.values_mut() {
                if v.is_array() {
                    *v = Value::Array(Vec::new());
                }
            }
        }
        f
    }

    /// The same home with an 80-character name on every entity.
    #[must_use]
    pub fn long_names(&self) -> Self {
        let name: String = "Wide name 12345 "
            .repeat(5)
            .chars()
            .take(79)
            .chain(Some('x'))
            .collect();
        let mut f = self.clone();
        for s in &mut f.states {
            s.attributes
                .insert("friendly_name".into(), Value::String(name.clone()));
            let reg = f.registry.entry(s.entity_id.clone()).or_default();
            reg.name = Some(name.clone());
            reg.original_name = Some(name.clone());
            reg.device_name = Some(name.clone());
        }
        f
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every attribute of the regression home, in every catalogue domain and device class,
    /// reaches the builder as it is: the home holds no access token for the HA broker to cut,
    /// so a regression run builds against the very states the builder sees.
    #[test]
    fn every_attribute_of_the_regression_home_reaches_the_builder() {
        let catalogue: Value =
            serde_json::from_str(include_str!("../../../library/catalogue.json")).unwrap();
        let mut reads: Vec<String> = catalogue["platforms"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| format!("{}.*", p.as_str().unwrap()))
            .collect();
        for (domain, classes) in catalogue["device_classes"].as_object().unwrap() {
            for class in classes.as_array().unwrap() {
                reads.push(format!("{domain}.*[{}]", class.as_str().unwrap()));
            }
        }
        for extra in [
            "input_boolean",
            "input_number",
            "input_select",
            "timer",
            "counter",
        ] {
            reads.push(format!("{extra}.*"));
        }
        let access: Access = serde_json::from_value(json!({"reads": reads})).unwrap();
        let home = Fixtures::regression(&access);
        assert!(home.states.len() > 100, "{}", home.states.len());
        for state in &home.states {
            let mut seen = state.attributes.clone();
            ha::strip_tokens(&mut seen);
            assert_eq!(seen, state.attributes, "{}", state.entity_id);
        }
    }
}
