//! The ownership namespace of a build (architecture section 13, ownership): which other apps
//! its owned ids must stay clear of, and whether it has a stored base at all.

use std::collections::BTreeMap;

use store::Store;

use crate::error::ApiResult;
use crate::plan::PlanScope;
use crate::state::blocking;

/// Chosen once per build. A person's build shares the store's namespace with every other
/// personal app; a sample build (qualification, regression) runs in a namespace of its own
/// that holds no other app, so nothing a person made can change a sample's plan, checks or
/// verdict, and a sample never reads a person's versions.
#[derive(Clone)]
pub enum Ownership {
    Personal(Store),
    Sample,
}

impl Ownership {
    /// For every other app of the namespace, the entity ids it owns.
    ///
    /// # Errors
    /// The store cannot be read.
    pub async fn others(&self, app_id: &str) -> ApiResult<BTreeMap<String, Vec<String>>> {
        match self {
            Self::Personal(store) => {
                let (store, id) = (store.clone(), app_id.to_owned());
                blocking(move || store.other_apps_owned(&id)).await
            }
            Self::Sample => Ok(BTreeMap::new()),
        }
    }

    /// The app a plan is for with the entity ids every other app of the namespace owns.
    ///
    /// # Errors
    /// The store cannot be read.
    pub async fn plan_scope(&self, app_id: &str) -> ApiResult<PlanScope> {
        Ok(PlanScope {
            app_id: app_id.to_owned(),
            others: self.others(app_id).await?,
        })
    }

    /// The store a build reads its base version and owned entities from: none for a sample.
    #[must_use]
    pub fn base_store(&self) -> Option<&Store> {
        match self {
            Self::Personal(store) => Some(store),
            Self::Sample => None,
        }
    }
}
