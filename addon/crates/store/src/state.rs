use std::collections::BTreeMap;

use ha::{Access, Grant, OwnedRecord};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `state.json` of one app: what is live and who may use it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppState {
    /// The published version, `None` while nothing is published.
    pub live_version: Option<u32>,
    pub grants: Vec<Grant>,
    pub access: Access,
    /// User ids, used when `access` is `users`.
    pub users: Vec<String>,
    pub owned: Vec<OwnedRecord>,
    /// Entity id to the config last read back from Home Assistant.
    pub baselines: BTreeMap<String, Value>,
    /// Owned entity ids that were not found at the last read-back; the next publish creates them again.
    pub missing_owned: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_take_defaults() {
        let state: AppState = serde_json::from_str(r#"{"live_version": 2}"#).unwrap();
        assert_eq!(state.live_version, Some(2));
        assert_eq!(state.access, Access::Admins);
        assert!(state.owned.is_empty());
    }
}
