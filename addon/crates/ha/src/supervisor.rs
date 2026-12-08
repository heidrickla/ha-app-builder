//! The two Supervisor calls the builder makes at start: find its own slug and announce the
//! integration through discovery (architecture section 3).

use std::time::Duration;

use serde_json::json;

use crate::endpoint::Endpoint;
use crate::error::{Error, Result};
use crate::rest::Rest;

pub struct Supervisor {
    rest: Rest,
}

impl Supervisor {
    /// Needs an endpoint in Supervisor mode.
    pub fn new(endpoint: &Endpoint) -> Result<Self> {
        let base = endpoint.supervisor_base.as_deref().ok_or_else(|| {
            Error::Config("the Supervisor API exists only in Supervisor mode".into())
        })?;
        Ok(Self {
            rest: Rest::new(
                base,
                &endpoint.token,
                endpoint.socket.clone(),
                Duration::from_secs(30),
            )?,
        })
    }

    /// `GET /addons/self/info`, the add-on's own slug.
    pub async fn slug(&self) -> Result<String> {
        let reply = self.rest.get("/addons/self/info").await?;
        reply["data"]["slug"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| Error::Protocol("add-on info has no slug".into()))
    }

    /// `POST /discovery` for the `app_builder` service; Supervisor deduplicates repeats.
    pub async fn announce(&self, slug: &str) -> Result<()> {
        let body = json!({"service": "app_builder", "config": {"builder_url": format!("/{slug}")}});
        self.rest.post("/discovery", &body).await.map(|_| ())
    }

    /// Reads the slug, then announces.
    pub async fn register(&self) -> Result<String> {
        let slug = self.slug().await?;
        self.announce(&slug).await?;
        Ok(slug)
    }
}
