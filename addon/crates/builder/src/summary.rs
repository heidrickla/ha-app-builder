//! The one-sentence summary of a version's permissions (architecture section 15, trust
//! panel), composed from the manifest and the live entity counts, with empty parts left out.

use std::collections::BTreeMap;

use ha::Snapshot;
use manifest_rules::{Sel, domain_of, parse_sel};
use serde_json::{Value, json};

use crate::util::count_noun;

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|l| {
            l.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// `{<read row>: n}`: the live entities each read row matches. A row that names one entity
/// counts it when it exists.
#[must_use]
pub fn counts(reads: &[String], live: Option<&Snapshot>) -> BTreeMap<String, usize> {
    reads
        .iter()
        .filter(|row| row.as_str() != "*")
        .map(|row| {
            let n = live.map_or(0, |live| match parse_sel(row) {
                Some(Sel::Domain(domain, class)) => live
                    .entities
                    .values()
                    .filter(|e| {
                        !e.disabled
                            && e.domain == domain
                            && class.is_none_or(|c| e.device_class.as_deref() == Some(c))
                    })
                    .count(),
                Some(Sel::Entity(..)) => usize::from(live.entities.contains_key(row.as_str())),
                _ => 0,
            });
            (row.clone(), n)
        })
        .collect()
}

fn list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [a, b] => format!("{a} and {b}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
    }
}

fn reads_part(reads: &[String], counts: &BTreeMap<String, usize>) -> Option<String> {
    if reads.is_empty() {
        return None;
    }
    if reads.iter().any(|r| r == "*") {
        return Some("reads every entity".into());
    }
    let mut per_domain: BTreeMap<String, usize> = BTreeMap::new();
    for row in reads {
        let n = counts.get(row).copied().filter(|n| *n > 0).unwrap_or(1);
        *per_domain.entry(domain_of(row).to_owned()).or_default() += n;
    }
    let parts: Vec<String> = per_domain.iter().map(|(d, n)| count_noun(*n, d)).collect();
    Some(format!("reads {}", list(&parts)))
}

fn calls_part(calls: &[String]) -> Vec<String> {
    let mut services: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for call in calls {
        if let Some((domain, service)) = call.split_once('.') {
            services.entry(domain).or_default().push(service);
        }
    }
    let mut parts = Vec::new();
    for (domain, names) in &services {
        let switch = names.contains(&"turn_on") && names.contains(&"turn_off");
        if switch {
            parts.push(format!("turns {}s on and off", domain.replace('_', " ")));
        }
        for name in names
            .iter()
            .filter(|n| !(switch && matches!(**n, "turn_on" | "turn_off")))
        {
            parts.push(format!("calls {domain}.{name}"));
        }
    }
    parts
}

fn owns_part(owns: &[String]) -> Option<String> {
    if owns.is_empty() {
        return None;
    }
    let mut per_domain: BTreeMap<&str, usize> = BTreeMap::new();
    for id in owns {
        *per_domain.entry(domain_of(id)).or_default() += 1;
    }
    let parts: Vec<String> = per_domain.iter().map(|(d, n)| count_noun(*n, d)).collect();
    Some(format!("creates {}", list(&parts)))
}

fn stores_part(stores: &Value) -> Option<String> {
    let parts: Vec<String> = stores
        .as_array()?
        .iter()
        .map(|s| {
            let what = s["what"].as_str().unwrap_or("data");
            if s["scope"] == "shared" {
                format!("keeps {what} for everyone")
            } else {
                format!("keeps {what} for each person")
            }
        })
        .collect();
    (!parts.is_empty()).then(|| list(&parts))
}

/// "Reads 12 lights and 3 sensors, turns lights on and off, and fetches from api.example.org."
#[must_use]
pub fn sentence(access: &Value, counts: &BTreeMap<String, usize>) -> String {
    let internet = strings(&access["internet"]);
    let sensitive = strings(&access["sensitive"]);
    let parts: Vec<String> = [
        reads_part(&strings(&access["reads"]), counts)
            .into_iter()
            .collect::<Vec<_>>(),
        calls_part(&strings(&access["calls"])),
        owns_part(&strings(&access["owns"])).into_iter().collect(),
        stores_part(&access["stores"]).into_iter().collect(),
        (!internet.is_empty())
            .then(|| format!("fetches from {}", list(&internet)))
            .into_iter()
            .collect(),
        (!sensitive.is_empty())
            .then(|| format!("uses {}", list(&sensitive)))
            .into_iter()
            .collect(),
    ]
    .into_iter()
    .flatten()
    .collect();
    if parts.is_empty() {
        return "This app reads nothing and calls nothing.".into();
    }
    let text = list(&parts);
    let mut chars = text.chars();
    let first = chars
        .next()
        .map(|c| c.to_uppercase().collect::<String>())
        .unwrap_or_default();
    format!("{first}{}.", chars.as_str())
}

/// Rows the built manifest adds beyond the confirmed plan: `[{row, item}]`.
#[must_use]
pub fn added_since_plan(plan_access: &Value, built_access: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    for row in ["reads", "calls", "owns", "stores", "internet", "sensitive"] {
        let planned = plan_access[row].as_array().cloned().unwrap_or_default();
        for item in built_access[row].as_array().into_iter().flatten() {
            if !planned.contains(item) {
                let text = match item {
                    Value::String(s) => s.clone(),
                    other => format!(
                        "{} ({})",
                        other["what"].as_str().unwrap_or("data"),
                        other["scope"].as_str().unwrap_or("user")
                    ),
                };
                out.push(json!({"row": row, "item": text}));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sentence_names_what_the_app_does() {
        let access = json!({
            "reads": ["light.*", "sensor.washer_power"], "calls": ["light.turn_on", "light.turn_off", "timer.start"],
            "owns": ["timer.ab_x_t"], "stores": [{"what": "a list", "scope": "user"}],
            "internet": ["api.open-meteo.com"], "sensitive": [],
        });
        let mut c = BTreeMap::new();
        c.insert("light.*".to_owned(), 12);
        let text = sentence(&access, &c);
        assert_eq!(
            text,
            "Reads 12 lights and 1 sensor, turns lights on and off, calls timer.start, creates 1 timer, keeps a list for each person, and fetches from api.open-meteo.com."
        );
        assert_eq!(
            sentence(&json!({}), &BTreeMap::new()),
            "This app reads nothing and calls nothing."
        );
    }

    #[test]
    fn rows_beyond_the_plan_are_listed() {
        let plan = json!({"reads": ["light.*"], "calls": []});
        let built = json!({"reads": ["light.*", "weather.home"], "calls": ["light.turn_on"]});
        let added = added_since_plan(&plan, &built);
        assert_eq!(added.len(), 2);
        assert_eq!(added[0]["item"], "weather.home");
    }
}
