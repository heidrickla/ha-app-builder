//! A read-only picture of Home Assistant for the checks and the agent's tools: service
//! descriptions, and every entity with its domain, device class, area, floor and labels.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use crate::api::HomeAssistant;
use crate::error::Result;
use crate::types::{
    AreaEntry, DeviceEntry, EntityEntry, FloorEntry, HaConfig, HaState, LabelEntry, ServiceMap,
};

#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub config: HaConfig,
    /// Keyed `domain.service`.
    pub services: BTreeMap<String, SnapshotService>,
    /// Keyed by entity id: every entity with a state or a registry entry.
    pub entities: BTreeMap<String, SnapshotEntity>,
    pub areas: Vec<AreaEntry>,
    pub floors: Vec<FloorEntry>,
    pub labels: Vec<LabelEntry>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SnapshotService {
    pub domain: String,
    pub service: String,
    pub name: Option<String>,
    pub description: Option<String>,
    /// Every field, with fields inside sections flattened.
    pub fields: BTreeMap<String, SnapshotField>,
    /// `None` when the service takes no target.
    pub target: Option<TargetSpec>,
    pub response: ResponseSupport,
}

#[derive(Debug, Clone, Serialize)]
pub struct SnapshotField {
    pub required: bool,
    pub selector: Value,
    /// The field's description as Home Assistant words it, which tells a file name from a label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TargetSpec {
    /// Entity domains the target accepts; empty when any entity is accepted.
    pub entity_domains: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponseSupport {
    None,
    Optional,
    Only,
}

#[derive(Debug, Clone, Serialize)]
pub struct SnapshotEntity {
    pub entity_id: String,
    pub domain: String,
    /// The clean name of architecture section 5.
    pub name: Option<String>,
    pub friendly_name: Option<String>,
    pub state: Option<String>,
    pub device_class: Option<String>,
    pub area_id: Option<String>,
    pub area: Option<String>,
    pub floor_id: Option<String>,
    pub floor: Option<String>,
    /// Label ids.
    pub labels: Vec<String>,
    pub in_registry: bool,
    pub hidden: bool,
    pub disabled: bool,
    pub entity_category: Option<String>,
    /// The registry device the entity belongs to.
    pub device_id: Option<String>,
    /// The entities a group lists in its `entity_id` attribute.
    pub members: Vec<String>,
}

/// Reads everything the snapshot needs from Home Assistant.
pub async fn snapshot(ha: &dyn HomeAssistant) -> Result<Snapshot> {
    let (config, services, states, entities, devices, areas, floors, labels) = tokio::try_join!(
        ha.config(),
        ha.services(),
        ha.states(),
        ha.entity_registry(),
        ha.device_registry(),
        ha.area_registry(),
        ha.floor_registry(),
        ha.label_registry(),
    )?;
    Ok(Snapshot::build(
        config, &services, &states, &entities, &devices, areas, floors, labels,
    ))
}

impl Snapshot {
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn build(
        config: HaConfig,
        services: &ServiceMap,
        states: &[HaState],
        entity_entries: &[EntityEntry],
        devices: &[DeviceEntry],
        areas: Vec<AreaEntry>,
        floors: Vec<FloorEntry>,
        labels: Vec<LabelEntry>,
    ) -> Self {
        let device_by_id: BTreeMap<&str, &DeviceEntry> =
            devices.iter().map(|d| (d.id.as_str(), d)).collect();
        let area_by_id: BTreeMap<&str, &AreaEntry> =
            areas.iter().map(|a| (a.area_id.as_str(), a)).collect();
        let floor_by_id: BTreeMap<&str, &FloorEntry> =
            floors.iter().map(|f| (f.floor_id.as_str(), f)).collect();
        let entry_by_id: BTreeMap<&str, &EntityEntry> = entity_entries
            .iter()
            .map(|e| (e.entity_id.as_str(), e))
            .collect();
        let state_by_id: BTreeMap<&str, &HaState> =
            states.iter().map(|s| (s.entity_id.as_str(), s)).collect();

        let mut ids: Vec<&str> = entry_by_id
            .keys()
            .chain(state_by_id.keys())
            .copied()
            .collect();
        ids.sort_unstable();
        ids.dedup();

        let entities = ids
            .into_iter()
            .map(|id| {
                let entry = entry_by_id.get(id).copied();
                let state = state_by_id.get(id).copied();
                let device = entry
                    .and_then(|e| e.device_id.as_deref())
                    .and_then(|d| device_by_id.get(d).copied());
                let area_id = entry
                    .and_then(|e| e.area_id.clone())
                    .or_else(|| device.and_then(|d| d.area_id.clone()));
                let area = area_id.as_deref().and_then(|a| area_by_id.get(a).copied());
                let floor = area
                    .and_then(|a| a.floor_id.as_deref())
                    .and_then(|f| floor_by_id.get(f).copied());
                let friendly = state
                    .and_then(|s| s.attributes.get("friendly_name"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let device_class = entry
                    .and_then(|e| {
                        e.device_class
                            .clone()
                            .or_else(|| e.original_device_class.clone())
                    })
                    .or_else(|| {
                        state
                            .and_then(|s| s.attributes.get("device_class"))
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    });
                let entity = SnapshotEntity {
                    entity_id: id.to_owned(),
                    domain: id.split_once('.').map_or(id, |(d, _)| d).to_owned(),
                    name: clean_name(
                        entry,
                        device,
                        area.map(|a| a.name.as_str()),
                        friendly.as_deref(),
                    ),
                    friendly_name: friendly,
                    state: state.map(|s| s.state.clone()),
                    device_class,
                    area_id,
                    area: area.map(|a| a.name.clone()),
                    floor_id: area.and_then(|a| a.floor_id.clone()),
                    floor: floor.map(|f| f.name.clone()),
                    labels: entry.map(|e| e.labels.clone()).unwrap_or_default(),
                    in_registry: entry.is_some(),
                    hidden: entry.is_some_and(|e| e.hidden_by.is_some()),
                    disabled: entry.is_some_and(|e| e.disabled_by.is_some()),
                    entity_category: entry.and_then(|e| e.entity_category.clone()),
                    device_id: entry.and_then(|e| e.device_id.clone()),
                    members: state
                        .and_then(|s| s.attributes.get("entity_id"))
                        .and_then(Value::as_array)
                        .map(|l| {
                            l.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default(),
                };
                (id.to_owned(), entity)
            })
            .collect();

        let services = services
            .iter()
            .flat_map(|(domain, by_name)| {
                by_name.iter().map(move |(service, desc)| {
                    let item = SnapshotService {
                        domain: domain.clone(),
                        service: service.clone(),
                        name: desc.name.clone(),
                        description: desc.description.clone(),
                        fields: flatten_fields(&desc.fields),
                        target: desc.target.as_ref().map(target_spec),
                        response: response_support(desc.response.as_ref()),
                    };
                    (format!("{domain}.{service}"), item)
                })
            })
            .collect();

        Self {
            config,
            services,
            entities,
            areas,
            floors,
            labels,
        }
    }
}

fn flatten_fields(fields: &serde_json::Map<String, Value>) -> BTreeMap<String, SnapshotField> {
    let mut out = BTreeMap::new();
    for (name, field) in fields {
        // A section groups fields: {"collapsed": true, "fields": {...}}.
        if let Some(inner) = field.get("fields").and_then(Value::as_object) {
            out.extend(flatten_fields(inner));
        } else {
            out.insert(
                name.clone(),
                SnapshotField {
                    required: field
                        .get("required")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    selector: field.get("selector").cloned().unwrap_or(Value::Null),
                    description: field
                        .get("description")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                },
            );
        }
    }
    out
}

fn target_spec(target: &Value) -> TargetSpec {
    let mut domains = Vec::new();
    let mut restricted = true;
    match target.get("entity") {
        Some(Value::Array(filters)) => {
            for filter in filters {
                match filter.get("domain") {
                    Some(Value::String(d)) => domains.push(d.clone()),
                    Some(Value::Array(list)) => {
                        domains.extend(list.iter().filter_map(Value::as_str).map(str::to_owned));
                    }
                    // A filter with no domain accepts every domain.
                    _ => restricted = false,
                }
            }
        }
        _ => restricted = false,
    }
    domains.sort();
    domains.dedup();
    TargetSpec {
        entity_domains: if restricted { domains } else { Vec::new() },
    }
}

fn response_support(response: Option<&Value>) -> ResponseSupport {
    match response
        .and_then(|r| r.get("optional"))
        .and_then(Value::as_bool)
    {
        Some(true) => ResponseSupport::Optional,
        Some(false) => ResponseSupport::Only,
        None => ResponseSupport::None,
    }
}

/// The frontend's rule for a name that reads well beside its device and area: drop the
/// device name, then the area name, when the name starts with it followed by a space.
fn clean_name(
    entry: Option<&EntityEntry>,
    device: Option<&DeviceEntry>,
    area_name: Option<&str>,
    friendly: Option<&str>,
) -> Option<String> {
    let own = entry
        .and_then(|e| {
            non_empty(e.name.as_deref()).or_else(|| non_empty(e.original_name.as_deref()))
        })
        .map(str::to_owned);
    let base = match device {
        Some(device) => {
            let device_name = non_empty(device.name_by_user.as_deref())
                .or_else(|| non_empty(device.name.as_deref()));
            match (own, device_name) {
                (Some(own), Some(dn)) if own.eq_ignore_ascii_case(dn) => Some(dn.to_owned()),
                (Some(own), Some(dn)) => Some(strip_prefix(&own, dn).unwrap_or(own)),
                (Some(own), None) => Some(own),
                (None, dn) => dn.map(str::to_owned),
            }
        }
        None => own.or_else(|| friendly.map(str::to_owned)),
    }?;
    Some(
        area_name
            .and_then(|a| strip_prefix(&base, a))
            .unwrap_or(base),
    )
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|v| !v.is_empty())
}

/// `Some(rest)` when `name` starts with `prefix` and a space, `rest` capitalised.
fn strip_prefix(name: &str, prefix: &str) -> Option<String> {
    let head = name.get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let rest = name[prefix.len()..].strip_prefix(' ')?.trim_start();
    let mut chars = rest.chars();
    let first = chars.next()?;
    Some(first.to_uppercase().chain(chars).collect())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn entry(
        entity_id: &str,
        name: Option<&str>,
        original: Option<&str>,
        device: Option<&str>,
    ) -> EntityEntry {
        EntityEntry {
            entity_id: entity_id.into(),
            platform: "demo".into(),
            name: name.map(Into::into),
            original_name: original.map(Into::into),
            device_id: device.map(Into::into),
            ..EntityEntry::default()
        }
    }

    fn device(id: &str, name: &str, area: Option<&str>) -> DeviceEntry {
        DeviceEntry {
            id: id.into(),
            name: Some(name.into()),
            area_id: area.map(Into::into),
            ..DeviceEntry::default()
        }
    }

    #[test]
    fn device_and_area_prefixes_are_dropped() {
        let dev = device("d1", "Kitchen Lamp", None);
        let e = entry("light.a", None, Some("Kitchen Lamp Brightness"), Some("d1"));
        assert_eq!(
            clean_name(Some(&e), Some(&dev), None, None).as_deref(),
            Some("Brightness")
        );
        let e = entry("light.a", None, Some("Kitchen Lamp"), Some("d1"));
        assert_eq!(
            clean_name(Some(&e), Some(&dev), None, None).as_deref(),
            Some("Kitchen Lamp")
        );
        let e = entry("light.a", None, None, Some("d1"));
        assert_eq!(
            clean_name(Some(&e), Some(&dev), None, None).as_deref(),
            Some("Kitchen Lamp")
        );
        // Hallway is not a prefix of Hallways.
        let e = entry("light.b", Some("Hallways"), None, None);
        assert_eq!(
            clean_name(Some(&e), None, Some("Hallway"), None).as_deref(),
            Some("Hallways")
        );
        // The area is dropped from the front when something remains.
        let e = entry("light.c", Some("Kitchen ceiling"), None, None);
        assert_eq!(
            clean_name(Some(&e), None, Some("Kitchen"), None).as_deref(),
            Some("Ceiling")
        );
        let e = entry("light.d", Some("Kitchen"), None, None);
        assert_eq!(
            clean_name(Some(&e), None, Some("Kitchen"), None).as_deref(),
            Some("Kitchen")
        );
        // Without a registry entry the friendly name is the name.
        assert_eq!(
            clean_name(None, None, None, Some("Porch light")).as_deref(),
            Some("Porch light")
        );
    }

    #[test]
    fn entities_carry_area_floor_labels_and_class() {
        let state = |id: &str, attrs: Value| HaState {
            entity_id: id.into(),
            state: "on".into(),
            attributes: attrs.as_object().unwrap().clone(),
            last_changed: None,
            last_updated: None,
        };
        let mut lamp = entry("light.kitchen", None, Some("Lamp"), Some("d1"));
        lamp.labels = vec!["cozy".into()];
        let mut door = entry("binary_sensor.door", None, None, None);
        door.original_device_class = Some("door".into());
        door.area_id = Some("hall".into());
        let areas = vec![
            AreaEntry {
                area_id: "kitchen".into(),
                name: "Kitchen".into(),
                floor_id: Some("ground".into()),
                labels: vec![],
            },
            AreaEntry {
                area_id: "hall".into(),
                name: "Hall".into(),
                floor_id: None,
                labels: vec![],
            },
        ];
        let floors = vec![FloorEntry {
            floor_id: "ground".into(),
            name: "Ground floor".into(),
            level: Some(0),
        }];
        let snap = Snapshot::build(
            HaConfig::default(),
            &ServiceMap::new(),
            &[
                state("light.kitchen", json!({"friendly_name": "Kitchen Lamp"})),
                state("sensor.temp", json!({"device_class": "temperature"})),
            ],
            &[lamp, door],
            &[device("d1", "Lamp", Some("kitchen"))],
            areas,
            floors,
            vec![],
        );
        let lamp = &snap.entities["light.kitchen"];
        assert_eq!(
            (
                lamp.domain.as_str(),
                lamp.area.as_deref(),
                lamp.floor.as_deref()
            ),
            ("light", Some("Kitchen"), Some("Ground floor"))
        );
        assert_eq!(lamp.labels, ["cozy"]);
        assert_eq!(lamp.state.as_deref(), Some("on"));
        let door = &snap.entities["binary_sensor.door"];
        assert_eq!(door.device_class.as_deref(), Some("door"));
        assert_eq!(door.floor, None);
        assert_eq!(door.state, None, "registry-only entity has no state");
        assert_eq!(
            snap.entities["sensor.temp"].device_class.as_deref(),
            Some("temperature")
        );
        assert!(!snap.entities["sensor.temp"].in_registry);
    }

    #[test]
    fn services_flatten_sections_and_read_targets_and_responses() {
        let services: ServiceMap = serde_json::from_value(json!({
            "light": {"turn_on": {
                "name": "Turn on", "description": "d",
                "fields": {
                    "brightness": {"required": false, "selector": {"number": {}}},
                    "advanced": {"collapsed": true, "fields": {"transition": {"required": true, "selector": {"number": {}}}}},
                },
                "target": {"entity": [{"domain": ["light"]}, {"domain": "switch"}]},
            }},
            "weather": {"get_forecasts": {
                "fields": {}, "target": {"entity": [{"domain": ["weather"]}]}, "response": {"optional": false},
            }},
            "script": {"turn_on": {"fields": {}, "target": {}, "response": {"optional": true}}},
            "notify": {"send": {"fields": {}}},
        }))
        .unwrap();
        let snap = Snapshot::build(
            HaConfig::default(),
            &services,
            &[],
            &[],
            &[],
            vec![],
            vec![],
            vec![],
        );
        let turn_on = &snap.services["light.turn_on"];
        assert_eq!(
            turn_on.target,
            Some(TargetSpec {
                entity_domains: vec!["light".into(), "switch".into()]
            })
        );
        assert!(turn_on.fields["transition"].required);
        assert!(!turn_on.fields["brightness"].required);
        assert_eq!(
            snap.services["weather.get_forecasts"].response,
            ResponseSupport::Only
        );
        assert_eq!(
            snap.services["script.turn_on"].response,
            ResponseSupport::Optional
        );
        assert_eq!(
            snap.services["script.turn_on"].target,
            Some(TargetSpec {
                entity_domains: vec![]
            })
        );
        assert_eq!(snap.services["notify.send"].target, None);
        assert_eq!(snap.services["notify.send"].response, ResponseSupport::None);
    }
}
