//! The services catalogue types: every service Home Assistant core describes, the entity
//! platforms and the device classes. The sample tool builds it from an installed package; the
//! builder fills the same shape from a live `get_services` snapshot.

use crate::call::names_agent;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalogue {
    pub ha_version: String,
    pub platforms: Vec<String>,
    pub device_classes: BTreeMap<String, Vec<String>>,
    pub services: BTreeMap<String, Service>,
}

#[derive(Debug, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub fields: Vec<String>,
    /// Field name to the type of its selector. A field with no entry names no selector.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub selectors: BTreeMap<String, String>,
    /// Field name to the configuration of a selector that names an agent ([`catalogue_spec`]),
    /// which the agent check reads; no other field keeps more than its type.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub specs: BTreeMap<String, Value>,
    /// Absent: the service takes no target. Empty: any entity. Otherwise the entity domains it targets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Vec<String>>,
    /// Present when the service answers with a response, as Home Assistant describes it; absent
    /// when it answers none or the source does not say (a `services.yaml` does not).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<ServiceResponse>,
}

/// Home Assistant's `response` of a service description: the service answers with a response,
/// and `optional` tells whether a caller may leave it out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceResponse {
    pub optional: bool,
}

/// What the catalogue keeps of one field's spec beyond the selector type: the selector whole
/// when it names an agent ([`names_agent`]), so the agent check reads the same selectors on the
/// catalogue as on a live description. The integration's `rules.catalogue_spec` does the same.
#[must_use]
pub fn catalogue_spec(spec: &Value) -> Option<Value> {
    let selector = spec.get("selector")?;
    names_agent(selector).then(|| json!({"selector": selector}))
}

impl Service {
    /// The service from the specs of its fields as Home Assistant describes them (sections
    /// flattened): every catalogue is built through this, so every one keeps what
    /// [`catalogue_spec`] keeps.
    #[must_use]
    pub fn from_specs(
        specs: impl IntoIterator<Item = (String, Value)>,
        target: Option<Vec<String>>,
    ) -> Self {
        let mut service = Self {
            target,
            ..Self::default()
        };
        for (name, spec) in specs {
            if let Some(kind) = spec
                .get("selector")
                .and_then(Value::as_object)
                .and_then(|o| o.keys().next())
            {
                service.selectors.insert(name.clone(), kind.clone());
            }
            if let Some(kept) = catalogue_spec(&spec) {
                service.specs.insert(name.clone(), kept);
            }
            service.fields.push(name);
        }
        service.fields.sort();
        service.fields.dedup();
        service
    }

    /// The service as Home Assistant describes it to a client: `fields` with their selectors,
    /// `target` when the service takes one and `response` when it answers one. [`crate::call_plan`] reads this shape, so the
    /// catalogue and a live `get_services` answer reach the same decisions.
    #[must_use]
    pub fn description(&self) -> Value {
        let fields: Map<String, Value> = self
            .fields
            .iter()
            .map(|f| {
                let spec = self.specs.get(f).cloned().unwrap_or_else(|| {
                    self.selectors
                        .get(f)
                        .map_or_else(|| json!({}), |kind| json!({"selector": {kind: {}}}))
                });
                (f.clone(), spec)
            })
            .collect();
        let mut out = Map::new();
        out.insert("fields".into(), Value::Object(fields));
        if let Some(domains) = &self.target {
            out.insert(
                "target".into(),
                if domains.is_empty() {
                    json!({})
                } else {
                    json!({"entity": [{"domain": domains}]})
                },
            );
        }
        if let Some(response) = self.response {
            out.insert("response".into(), json!({"optional": response.optional}));
        }
        Value::Object(out)
    }
}

/// Helper domains an app can create, remove and call; Home Assistant does not list them as platforms.
pub const HELPER_DOMAINS: &[&str] = &[
    "counter",
    "input_boolean",
    "input_button",
    "input_datetime",
    "input_number",
    "input_select",
    "input_text",
    "schedule",
    "timer",
];

/// Domains whose entities an app may read besides the platforms and helpers.
pub const OTHER_ENTITY_DOMAINS: &[&str] = &[
    "automation",
    "group",
    "person",
    "scene",
    "script",
    "sun",
    "zone",
];

/// Integrations that ship with every Home Assistant install and need no `requires`.
pub const CORE_SERVICE_DOMAINS: &[&str] = &[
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
];

impl Catalogue {
    /// Reads the catalogue from its JSON text; the caller reads the file.
    ///
    /// # Errors
    /// Returns the reason when the text does not parse.
    pub fn load(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|e| e.to_string())
    }

    #[must_use]
    pub fn is_entity_domain(&self, domain: &str) -> bool {
        self.platforms.iter().any(|p| p == domain)
            || HELPER_DOMAINS.contains(&domain)
            || OTHER_ENTITY_DOMAINS.contains(&domain)
    }

    #[must_use]
    pub fn is_core_domain(&self, domain: &str) -> bool {
        self.is_entity_domain(domain) || CORE_SERVICE_DOMAINS.contains(&domain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selector_that_names_an_agent_keeps_its_configuration_as_the_integration_does() {
        let named = json!({"selector": {"entity": {"filter": {"domain": "conversation"}}}});
        assert_eq!(catalogue_spec(&named), Some(named.clone()));
        let plain = json!({"selector": {"entity": {"domain": "light"}}});
        assert_eq!(catalogue_spec(&plain), None);
    }
}
