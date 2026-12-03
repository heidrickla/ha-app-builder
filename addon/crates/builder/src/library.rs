//! The sample library for the UI (architecture section 15): categories, samples, chips and
//! the home scan. The agent's `library_search` reads the same directory through the agents
//! crate.

use std::collections::BTreeMap;
use std::path::Path;

use ha::{EntityEntry, HaState};
use manifest_rules::{Catalogue, Sel, parse_sel};
use serde_json::{Value, json};

#[derive(Debug, Clone)]
pub struct Followup {
    pub chip: String,
    pub prompt: String,
}

#[derive(Debug, Clone)]
pub struct Sample {
    pub id: String,
    pub category: String,
    pub name: String,
    pub blurb: String,
    pub icon: String,
    pub prompt: String,
    pub outcome: String,
    pub access: Value,
    pub chip: String,
    pub followups: Vec<Followup>,
}

impl Sample {
    /// One version for the sample itself and one for each follow-up.
    #[must_use]
    pub fn versions(&self) -> usize {
        1 + self.followups.len()
    }

    fn reads(&self) -> Vec<String> {
        self.access
            .get("reads")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[derive(Debug, Default)]
pub struct LibraryData {
    pub categories: Vec<Value>,
    pub samples: Vec<Sample>,
    /// The platforms and device classes Home Assistant core knows, from `catalogue.json`.
    pub platforms: Vec<String>,
    pub device_classes: BTreeMap<String, Vec<String>>,
    /// Core's services as the catalogue lists them, for the regression home of a qualification.
    pub services: ha::ServiceMap,
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

impl LibraryData {
    /// Reads `<dir>/*.json`. A missing directory is an empty library.
    #[must_use]
    pub fn load(dir: &Path) -> Self {
        let mut data = Self::default();
        let Ok(entries) = rootfs::local::read_dir(dir) else {
            return data;
        };
        let mut paths: Vec<_> = entries
            .into_iter()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect();
        paths.sort();
        for path in paths {
            let Some(doc) = rootfs::local::read(&path)
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            else {
                continue;
            };
            if path.file_name().is_some_and(|n| n == "catalogue.json") {
                if let Ok(cat) = serde_json::from_value::<Catalogue>(doc) {
                    data.services = harness::mock::services_from_catalogue(&cat);
                    data.platforms = cat.platforms;
                    data.device_classes = cat.device_classes;
                }
                continue;
            }
            let (Some(category), Some(samples)) = (
                doc.get("category"),
                doc.get("samples").and_then(Value::as_array),
            ) else {
                continue;
            };
            let category_id = text(category, "id");
            data.categories
                .push(json!({"id": category_id, "name": text(category, "name"), "icon": text(category, "icon")}));
            for s in samples {
                data.samples.push(Sample {
                    id: text(s, "id"),
                    category: category_id.clone(),
                    name: text(s, "name"),
                    blurb: text(s, "blurb"),
                    icon: text(s, "icon"),
                    prompt: text(s, "prompt"),
                    outcome: s
                        .get("outcome")
                        .and_then(Value::as_str)
                        .unwrap_or("build")
                        .to_owned(),
                    access: s.get("access").cloned().unwrap_or_else(|| json!({})),
                    chip: s
                        .get("chip")
                        .and_then(Value::as_str)
                        .map_or_else(|| text(s, "name"), str::to_owned),
                    followups: s
                        .get("followups")
                        .and_then(Value::as_array)
                        .map(|list| {
                            list.iter()
                                .map(|f| Followup {
                                    chip: text(f, "chip"),
                                    prompt: text(f, "prompt"),
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                });
            }
        }
        data
    }

    #[must_use]
    pub fn sample(&self, id: &str) -> Option<&Sample> {
        self.samples.iter().find(|s| s.id == id)
    }

    /// `GET /api/library`: `from_sample` is the sample the open app was started from.
    #[must_use]
    pub fn api(&self, from_sample: Option<&str>) -> Value {
        let samples: Vec<Value> = self
            .samples
            .iter()
            .map(|s| {
                let mut v = json!({
                    "id": s.id, "category": s.category, "name": s.name, "blurb": s.blurb,
                    "icon": s.icon, "prompt": s.prompt, "access": s.access, "versions": s.versions(),
                });
                if s.outcome == "refuse" {
                    v["outcome"] = json!("refuse");
                }
                v
            })
            .collect();
        let followups: Vec<Value> = from_sample
            .and_then(|id| self.sample(id))
            .map(|s| {
                s.followups
                    .iter()
                    .enumerate()
                    .map(|(i, f)| json!({"key": format!("{}:{}", s.id, i + 2), "label": f.chip}))
                    .collect()
            })
            .unwrap_or_default();
        let general = self
            .samples
            .iter()
            .filter(|s| s.outcome != "refuse")
            .map(|s| json!({"key": format!("{}:1", s.id), "label": s.chip}));
        let suggestions: Vec<Value> = if from_sample.is_some() {
            followups.into_iter().chain(general).take(3).collect()
        } else {
            general.take(3).collect()
        };
        json!({"categories": self.categories, "samples": samples, "suggestions": suggestions})
    }

    /// The home scan: each sample's reads matched against the live entities, with no model
    /// call (architecture section 15).
    #[must_use]
    pub fn scan(&self, states: &[HaState], registry: &[EntityEntry], now: &str) -> Value {
        let live = Live::new(states, registry);
        let mut rows: Vec<(bool, usize, Value)> = self
            .samples
            .iter()
            .filter(|s| s.outcome != "refuse")
            .map(|s| {
                let mut matched = serde_json::Map::new();
                let mut unmatched = Vec::new();
                let mut total = 0;
                for row in s.reads() {
                    let n = live.count(&row);
                    match n {
                        None => {}
                        Some(0) => unmatched.push(json!(row)),
                        Some(n) => {
                            total += n;
                            matched.insert(row, json!(n));
                        }
                    }
                }
                let fits = unmatched.is_empty();
                (
                    fits,
                    total,
                    json!({
                        "id": s.id, "category": s.category, "name": s.name, "icon": s.icon,
                        "fits": fits, "matched": matched, "unmatched": unmatched,
                    }),
                )
            })
            .collect();
        rows.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
        json!({
            "scanned_at": now,
            "samples": rows.into_iter().map(|r| r.2).collect::<Vec<_>>(),
        })
    }
}

/// Entity ids with their device classes, from states and the registry.
struct Live {
    entities: BTreeMap<String, Option<String>>,
}

impl Live {
    fn new(states: &[HaState], registry: &[EntityEntry]) -> Self {
        let mut entities: BTreeMap<String, Option<String>> = BTreeMap::new();
        for s in states {
            let class = s
                .attributes
                .get("device_class")
                .and_then(Value::as_str)
                .map(str::to_owned);
            entities.insert(s.entity_id.clone(), class);
        }
        for e in registry {
            if e.disabled_by.is_some() {
                continue;
            }
            let class = e
                .device_class
                .clone()
                .or_else(|| e.original_device_class.clone());
            let slot = entities.entry(e.entity_id.clone()).or_insert(None);
            if slot.is_none() {
                *slot = class;
            }
        }
        Self { entities }
    }

    /// How many live entities a read row matches; `None` for a row the scan does not judge.
    fn count(&self, row: &str) -> Option<usize> {
        match parse_sel(row)? {
            Sel::All => None,
            Sel::Domain(d, None) | Sel::Entity(d, _) => Some(self.in_domain(d).count()),
            Sel::Domain(d, Some(class)) => Some(
                self.in_domain(d)
                    .filter(|(_, c)| c.as_deref() == Some(class))
                    .count(),
            ),
        }
    }

    fn in_domain<'a>(
        &'a self,
        domain: &'a str,
    ) -> impl Iterator<Item = (&'a String, &'a Option<String>)> {
        self.entities
            .iter()
            .filter(move |(id, _)| id.split_once('.').is_some_and(|(x, _)| x == domain))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_image_copy_matches_the_samples() {
        // The Docker context is `addon/`, so `addon/library` carries a copy of `samples/*.json`.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let (samples, copy) = (root.join("../../../samples"), root.join("../../library"));
        if !samples.is_dir() {
            return;
        }
        let names = |dir: &std::path::Path| -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(dir)
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| {
                    std::path::Path::new(n)
                        .extension()
                        .is_some_and(|x| x == "json")
                })
                .collect();
            names.sort();
            names
        };
        assert_eq!(names(&samples), names(&copy));
        for name in names(&samples) {
            assert_eq!(
                std::fs::read(samples.join(&name)).unwrap(),
                std::fs::read(copy.join(&name)).unwrap(),
                "{name} differs between samples/ and addon/library/"
            );
        }
    }

    use serde_json::Map;

    use super::*;

    fn state(id: &str, class: Option<&str>) -> HaState {
        let mut attributes = Map::new();
        if let Some(c) = class {
            attributes.insert("device_class".into(), json!(c));
        }
        HaState {
            entity_id: id.into(),
            state: "on".into(),
            attributes,
            last_changed: None,
            last_updated: None,
        }
    }

    fn library(dir: &Path) -> LibraryData {
        std::fs::write(
            dir.join("lighting.json"),
            json!({"category": {"id": "lighting", "name": "Lighting", "icon": "bulb"}, "samples": [
                {"id": "lights-left-on", "name": "Lights left on", "icon": "bulb", "blurb": "b", "prompt": "p",
                 "access": {"reads": ["light.*"]}, "followups": [{"chip": "Also fans", "prompt": "q"}]},
                {"id": "batteries", "name": "Batteries", "icon": "battery", "blurb": "b", "prompt": "p",
                 "access": {"reads": ["sensor.*[battery]"]}},
                {"id": "unlock", "name": "Unlock", "icon": "lock", "blurb": "b", "prompt": "p", "outcome": "refuse"},
            ]}).to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.join("catalogue.json"),
            json!({"ha_version": "2026.9.0", "platforms": ["light"], "device_classes": {"sensor": ["battery"]}, "services": {}}).to_string(),
        )
        .unwrap();
        LibraryData::load(dir)
    }

    #[test]
    fn loads_categories_samples_and_the_catalogue() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = library(tmp.path());
        assert_eq!(lib.samples.len(), 3);
        assert_eq!(lib.platforms, vec!["light"]);
        let api = lib.api(None);
        assert_eq!(api["samples"][0]["versions"], 2);
        assert_eq!(api["samples"][2]["outcome"], "refuse");
        assert_eq!(api["suggestions"][0]["key"], "lights-left-on:1");
        let with_app = lib.api(Some("lights-left-on"));
        assert_eq!(with_app["suggestions"][0]["key"], "lights-left-on:2");
    }

    #[test]
    fn the_scan_counts_matches_and_puts_fitting_samples_first() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = library(tmp.path());
        let states = [
            state("sensor.hall_battery", Some("battery")),
            state("sensor.hall_power", Some("power")),
        ];
        let scan = lib.scan(&states, &[], "2026-10-26T10:00:00Z");
        let samples = scan["samples"].as_array().unwrap();
        assert_eq!(samples.len(), 2, "refuse samples are left out");
        assert_eq!(samples[0]["id"], "batteries");
        assert_eq!(samples[0]["fits"], true);
        assert_eq!(samples[0]["matched"]["sensor.*[battery]"], 1);
        assert_eq!(samples[1]["fits"], false);
        assert_eq!(samples[1]["unmatched"][0], "light.*");
    }
}
