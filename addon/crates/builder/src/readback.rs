//! The read-back of architecture section 9: before a build of an app with owned entities,
//! each one is read from Home Assistant and compared with the baseline. Changes are committed
//! on `main` so the agent starts from what the person left in Home Assistant.

use agents::OwnedEntry;
use serde_json::{Value, json};
use store::Rev;

use crate::error::ApiResult;
use crate::state::{Core, blocking};

#[derive(Debug, Default)]
pub struct ReadbackOutcome {
    /// Entity ids whose config changed, that were renamed or that are gone from Home Assistant.
    pub changed: Vec<String>,
    pub owned: Vec<OwnedEntry>,
}

fn owned_path(entity_id: &str) -> String {
    format!("owned/{entity_id}.json")
}

/// Rewrites an owned id in the `owns` and other rows of an `app.json`.
fn rename_in_manifest(app_json: &mut Value, old: &str, new: &str) {
    if let Some(rows) = app_json.get_mut("access").and_then(Value::as_object_mut) {
        for list in rows.values_mut().filter_map(Value::as_array_mut) {
            for item in list.iter_mut() {
                if item.as_str() == Some(old) {
                    *item = json!(new);
                }
            }
        }
    }
}

/// # Errors
/// Home Assistant or the repository cannot be read.
pub async fn read_back_owned(core: &Core, app_id: &str) -> ApiResult<ReadbackOutcome> {
    let mut state = core.load_state(app_id).await?;
    let mut outcome = ReadbackOutcome::default();
    if state.owned.is_empty() {
        return Ok(outcome);
    }
    let store = core.store.clone();
    let id = app_id.to_owned();
    let mut bundle = blocking(move || store.app(&id)?.bundle_at(&Rev::Main)).await?;
    let mut records = Vec::new();
    let mut missing = Vec::new();
    let mut dirty = false;
    for record in state.owned.clone() {
        let read =
            ha::read_back(&*core.ha, &record, state.baselines.get(&record.entity_id)).await?;
        let mut record = record;
        if read.change.missing {
            outcome.changed.push(record.entity_id.clone());
            missing.push(record.entity_id.clone());
            records.push(record);
            continue;
        }
        let old_id = record.entity_id.clone();
        if let Some(new_id) = read.change.renamed_to.clone() {
            record.entity_id.clone_from(&new_id);
            if let Some(bytes) = bundle.get("app.json")
                && let Ok(mut doc) = serde_json::from_slice::<Value>(bytes)
            {
                rename_in_manifest(&mut doc, &old_id, &new_id);
                bundle.insert("app.json", serde_json::to_vec_pretty(&doc)?)?;
            }
            dirty = true;
        }
        if let Some(config) = read.config {
            if read.change.config_changed || read.change.renamed_to.is_some() {
                bundle.remove(&owned_path(&old_id));
                let file = json!({"entity_id": record.entity_id, "config": config});
                bundle.insert(
                    owned_path(&record.entity_id),
                    serde_json::to_vec_pretty(&file)?,
                )?;
                state.baselines.remove(&old_id);
                state
                    .baselines
                    .insert(record.entity_id.clone(), config.clone());
                outcome.changed.push(record.entity_id.clone());
                dirty = true;
            }
            outcome.owned.push(OwnedEntry {
                entity_id: record.entity_id.clone(),
                kind: record.kind.clone(),
                config,
            });
        }
        records.push(record);
    }
    if missing != state.missing_owned {
        dirty = true;
    }
    state.owned = records;
    state.missing_owned = missing;
    if dirty {
        let store = core.store.clone();
        let id = app_id.to_owned();
        blocking(move || {
            store
                .app(&id)?
                .commit_readback(&bundle, "Owned entities read back from Home Assistant")
                .map(|_| ())
        })
        .await?;
        core.save_state(app_id, &state).await?;
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rename_reaches_every_manifest_row() {
        let mut doc =
            json!({"access": {"owns": ["timer.ab_x_t"], "calls": ["timer.start"], "reads": []}});
        rename_in_manifest(&mut doc, "timer.ab_x_t", "timer.ab_x_u");
        assert_eq!(doc["access"]["owns"][0], "timer.ab_x_u");
        assert_eq!(doc["access"]["calls"][0], "timer.start");
    }
}
