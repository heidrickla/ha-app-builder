use ha::Grant;
use serde::Serialize;
use serde_json::Value;

/// The manifest rows, in the order the trust panel shows them.
const ROWS: [&str; 6] = ["reads", "calls", "owns", "stores", "internet", "sensitive"];

/// Entries added to and removed from one manifest row.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RowDiff {
    pub row: &'static str,
    pub added: Vec<Value>,
    pub removed: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ManifestDiff {
    /// All six rows, in order, with empty lists where nothing changed.
    pub rows: Vec<RowDiff>,
    /// Candidate `sensitive` entries and `internet` hosts with no grant in the live record.
    pub fresh_grants: Vec<String>,
}

impl ManifestDiff {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows
            .iter()
            .all(|r| r.added.is_empty() && r.removed.is_empty())
    }
}

/// Compares two `app.json` documents row by row. `live` is `None` for the first version,
/// and `live_grants` are the grants stored with the live record.
#[must_use]
pub fn diff_manifests(
    live: Option<&Value>,
    candidate: &Value,
    live_grants: &[Grant],
) -> ManifestDiff {
    let rows = ROWS
        .iter()
        .map(|&row| {
            let old = row_entries(live, row);
            let new = row_entries(Some(candidate), row);
            RowDiff {
                row,
                added: new.iter().filter(|e| !old.contains(e)).cloned().collect(),
                removed: old.iter().filter(|e| !new.contains(e)).cloned().collect(),
            }
        })
        .collect();
    let granted = |item: &str| live_grants.iter().any(|g| g.item == item);
    let fresh_grants = ["sensitive", "internet"]
        .iter()
        .flat_map(|row| row_entries(Some(candidate), row))
        .filter_map(|entry| entry.as_str().map(str::to_owned))
        .filter(|item| !granted(item))
        .collect();
    ManifestDiff { rows, fresh_grants }
}

fn row_entries(app_json: Option<&Value>, row: &str) -> Vec<Value> {
    app_json
        .and_then(|doc| doc.pointer(&format!("/access/{row}")))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn grant(item: &str) -> Grant {
        Grant {
            item: item.into(),
            by: "u1".into(),
            at: "2026-10-26T10:00:00Z".into(),
            users: None,
        }
    }

    fn app(access: &Value) -> Value {
        json!({"schema": 1, "id": "x", "access": access})
    }

    #[test]
    fn rows_report_added_and_removed() {
        let live = app(
            &json!({"reads": ["light.kitchen"], "calls": ["light.turn_on"], "stores": [{"what": "a", "scope": "user"}]}),
        );
        let next = app(
            &json!({"reads": ["light.kitchen", "sensor.*"], "calls": [], "stores": [{"what": "a", "scope": "shared"}]}),
        );
        let diff = diff_manifests(Some(&live), &next, &[]);
        assert_eq!(diff.rows.len(), 6);
        assert_eq!(diff.rows[0].added, vec![json!("sensor.*")]);
        assert_eq!(diff.rows[1].removed, vec![json!("light.turn_on")]);
        assert_eq!(
            diff.rows[3].added,
            vec![json!({"what": "a", "scope": "shared"})]
        );
        assert_eq!(
            diff.rows[3].removed,
            vec![json!({"what": "a", "scope": "user"})]
        );
        assert!(!diff.is_empty());
    }

    #[test]
    fn unchanged_manifest_is_empty() {
        let doc = app(&json!({"reads": ["a.b"]}));
        assert!(diff_manifests(Some(&doc), &doc, &[]).is_empty());
    }

    #[test]
    fn new_sensitive_and_internet_need_a_fresh_grant() {
        let live = app(&json!({"sensitive": ["cover.garage"], "internet": ["api.example.com"]}));
        let next = app(&json!({
            "sensitive": ["cover.garage", "camera.porch"],
            "internet": ["api.example.com", "other.example.org"],
        }));
        let grants = [grant("cover.garage"), grant("api.example.com")];
        let diff = diff_manifests(Some(&live), &next, &grants);
        assert_eq!(diff.fresh_grants, vec!["camera.porch", "other.example.org"]);
    }

    #[test]
    fn first_version_needs_every_grant() {
        let next = app(&json!({"sensitive": ["lock.front"], "internet": ["h.example.com"]}));
        let diff = diff_manifests(None, &next, &[]);
        assert_eq!(diff.fresh_grants, vec!["lock.front", "h.example.com"]);
        assert_eq!(diff.rows[4].added, vec![json!("h.example.com")]);
    }
}
