//! The Home Assistant client of the App Builder add-on.
//!
//! `HomeAssistant` is the trait the builder codes against. `HaClient` implements it over REST
//! and the websocket in Supervisor or Container mode, in the HA broker; `broker::Client`
//! implements it in the builder by asking the broker for typed operations. `owned` runs the owned-entity
//! lifecycle, `admin` the admin decision and the page upload, `snapshot` turns Home
//! Assistant's registries into what the checks read.
#![deny(clippy::disallowed_methods)]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod admin;
mod api;
pub mod broker;
mod client;
mod endpoint;
mod error;
mod owned;
mod rest;
mod snapshot;
mod supervisor;
#[cfg(feature = "testing")]
pub mod testing;
mod tokens;
mod types;
mod ws;

pub use admin::{
    AdminResolver, MAX_PAGE_BYTES, UPLOAD_CHUNK_BYTES, publish_page, selectable_users, upload_page,
};
pub use api::{ConfigKind, HomeAssistant};
pub use client::HaClient;
pub use endpoint::{Endpoint, Mode, Secret};
pub use error::{Error, Result};
pub use owned::{
    Applied, Created, OwnedDef, OwnedOptions, PublishJob, Published, ReadBack, ReadBackChange,
    apply, create_owned, delete_owned, prune, publish_version, read_back, unpublish_app,
    update_owned,
};
pub use snapshot::{
    ResponseSupport, Snapshot, SnapshotEntity, SnapshotService, TargetSpec, snapshot,
};
pub use supervisor::Supervisor;
pub use tokens::strip_tokens;
pub use types::*;
pub use ws::{ConnState, Subscription, WsClient, WsOptions};
