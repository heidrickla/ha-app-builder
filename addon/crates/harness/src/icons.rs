//! The icon set and the default icons for the domains an app reads or owns (the table in
//! `addon/sdk/src/icons.js`, kept equal by a test).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use serde_json::Value;

use crate::assets::ICONS_JSON;

/// `{name: "<svg inner markup>"}`.
///
/// # Panics
/// Never for the file in the repository: a test parses it.
pub fn icon_set() -> &'static BTreeMap<String, String> {
    static SET: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    SET.get_or_init(|| serde_json::from_str(ICONS_JSON).expect("icons.json parses"))
}

/// Icon by device class.
pub const BY_CLASS: &[(&str, &str)] = &[
    ("battery", "battery"),
    ("temperature", "thermo"),
    ("humidity", "drop"),
    ("power", "bolt"),
    ("energy", "bolt"),
    ("voltage", "bolt"),
    ("current", "bolt"),
    ("illuminance", "sun"),
    ("motion", "person"),
    ("occupancy", "person"),
    ("presence", "person"),
    ("door", "door"),
    ("window", "window"),
    ("garage", "garage"),
    ("garage_door", "garage"),
    ("gate", "door"),
    ("lock", "lock"),
    ("smoke", "fire"),
    ("moisture", "drop"),
    ("connectivity", "wifi"),
    ("plug", "plug"),
    ("outlet", "plug"),
    ("pressure", "gauge"),
    ("gas", "fire"),
    ("water", "drop"),
    ("tv", "tv"),
    ("speaker", "speaker"),
    ("receiver", "speaker"),
    ("shutter", "blinds"),
    ("blind", "blinds"),
    ("curtain", "blinds"),
    ("awning", "blinds"),
    ("damper", "air"),
];

/// Icon by domain.
pub const BY_DOMAIN: &[(&str, &str)] = &[
    ("light", "bulb"),
    ("switch", "power"),
    ("fan", "fan"),
    ("cover", "blinds"),
    ("lock", "lock"),
    ("climate", "thermo"),
    ("media_player", "speaker"),
    ("camera", "camera"),
    ("person", "person"),
    ("device_tracker", "phone"),
    ("weather", "cloudsun"),
    ("sun", "sun"),
    ("sensor", "gauge"),
    ("binary_sensor", "dot"),
    ("timer", "timer"),
    ("calendar", "cal"),
    ("todo", "list"),
    ("input_boolean", "power"),
    ("input_number", "sliders"),
    ("number", "sliders"),
    ("input_select", "list"),
    ("select", "list"),
    ("counter", "plus"),
    ("automation", "flag"),
    ("script", "play"),
    ("scene", "star"),
    ("vacuum", "vacuum"),
    ("alarm_control_panel", "shield"),
    ("humidifier", "drop"),
    ("water_heater", "fire"),
    ("valve", "drop"),
    ("siren", "bell"),
    ("button", "power"),
    ("input_button", "power"),
    ("schedule", "clock"),
    ("update", "package"),
    ("zone", "map"),
    ("event", "bell"),
    ("remote", "tv"),
];

/// Domains whose entities carry a device class the default icon follows.
const CLASSED: &[&str] = &[
    "binary_sensor",
    "sensor",
    "cover",
    "switch",
    "media_player",
    "button",
    "number",
    "humidifier",
    "valve",
];

/// The default icons for the domains an access object reads or owns, with `dot`, the fallback.
#[must_use]
pub fn default_icons(access: &Value) -> BTreeSet<String> {
    let mut domains: BTreeSet<String> = BTreeSet::new();
    let mut all = false;
    for key in ["reads", "owns"] {
        for entry in access[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if entry == "*" {
                all = true;
            } else if let Some((domain, _)) = entry.split_once('.') {
                domains.insert(domain.to_string());
            }
        }
    }
    let mut out: BTreeSet<String> = BTreeSet::from(["dot".to_string()]);
    for (domain, icon) in BY_DOMAIN {
        if all || domains.contains(*domain) {
            out.insert((*icon).to_string());
        }
    }
    if all || CLASSED.iter().any(|d| domains.contains(*d)) {
        out.extend(BY_CLASS.iter().map(|(_, icon)| (*icon).to_string()));
    }
    out
}
