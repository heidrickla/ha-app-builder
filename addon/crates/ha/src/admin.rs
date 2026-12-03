//! Admin identity (architecture section 2) and the chunked page upload (section 4).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::time::Instant;
use uuid::Uuid;

use crate::api::HomeAssistant;
use crate::client::b64;
use crate::error::{Error, Result};
use crate::types::{AppRecord, HaUser, PublishRequest, Upload};

/// Decoded size of one upload chunk, the integration's limit.
pub const UPLOAD_CHUNK_BYTES: usize = 1_048_576;
/// The largest page the integration accepts.
pub const MAX_PAGE_BYTES: usize = 16 * 1024 * 1024;

const ADMIN_GROUP: &str = "system-admin";
const USER_CACHE: Duration = Duration::from_secs(30);

/// Decides whether the person behind an ingress request is an admin.
pub struct AdminResolver {
    ha: Arc<dyn HomeAssistant>,
    ttl: Duration,
    cache: Mutex<Option<(Instant, Vec<HaUser>)>>,
}

impl AdminResolver {
    pub fn new(ha: Arc<dyn HomeAssistant>) -> Self {
        Self::with_ttl(ha, USER_CACHE)
    }

    pub fn with_ttl(ha: Arc<dyn HomeAssistant>, ttl: Duration) -> Self {
        Self {
            ha,
            ttl,
            cache: Mutex::new(None),
        }
    }

    /// The user list decides: owners, and active users in `system-admin`; an unknown or
    /// inactive id is refused. `groups_header` is `X-Remote-User-Groups` when it was
    /// sent. A client can set that header itself, so it may only narrow: a header
    /// without `system-admin` refuses, and one with it grants nothing.
    pub async fn is_admin(&self, user_id: &str, groups_header: Option<&str>) -> Result<bool> {
        if let Some(groups) = groups_header
            && !groups.split(',').any(|g| g.trim() == ADMIN_GROUP)
        {
            return Ok(false);
        }
        let users = self.users().await?;
        Ok(users
            .iter()
            .find(|u| u.id == user_id)
            .is_some_and(|u| u.is_active && u.is_admin()))
    }

    /// Drops the cached user list, so the next question is answered from Home Assistant.
    pub fn invalidate(&self) {
        if let Ok(mut cache) = self.cache.lock() {
            *cache = None;
        }
    }

    async fn users(&self) -> Result<Vec<HaUser>> {
        let fresh = self
            .cache
            .lock()
            .map_err(|_| Error::Protocol("user cache poisoned".into()))?
            .as_ref()
            .filter(|(at, _)| at.elapsed() < self.ttl)
            .map(|(_, users)| users.clone());
        if let Some(users) = fresh {
            return Ok(users);
        }
        let users = self.ha.users().await?;
        *self
            .cache
            .lock()
            .map_err(|_| Error::Protocol("user cache poisoned".into()))? =
            Some((Instant::now(), users.clone()));
        Ok(users)
    }
}

/// The users an app can be shared with: active and not system-generated.
#[must_use]
pub fn selectable_users(users: &[HaUser]) -> Vec<HaUser> {
    users
        .iter()
        .filter(|u| u.is_active && !u.system_generated)
        .cloned()
        .collect()
}

/// Sends `page` in chunks of at most 1 MiB and returns what `publish` needs to name it.
pub async fn upload_page(ha: &dyn HomeAssistant, page: &[u8]) -> Result<Upload> {
    if page.len() > MAX_PAGE_BYTES {
        return Err(Error::PageTooLarge {
            size: page.len(),
            limit: MAX_PAGE_BYTES,
        });
    }
    let upload_id = Uuid::new_v4().to_string();
    let chunks: Vec<&[u8]> = if page.is_empty() {
        vec![page]
    } else {
        page.chunks(UPLOAD_CHUNK_BYTES).collect()
    };
    let last_index = chunks.len() - 1;
    let mut received = 0;
    for (seq, chunk) in chunks.iter().enumerate() {
        let seq = u32::try_from(seq).map_err(|_| Error::Protocol("too many chunks".into()))?;
        received = ha
            .admin_upload_chunk(&upload_id, seq, &b64(chunk), seq as usize == last_index)
            .await?;
    }
    if received != page.len() as u64 {
        return Err(Error::Protocol(format!(
            "the server received {received} of {} bytes",
            page.len()
        )));
    }
    Ok(Upload {
        upload_id,
        sha256: hex(&Sha256::digest(page)),
        size: page.len() as u64,
    })
}

/// Uploads the page, then publishes it with `request`.
pub async fn publish_page(
    ha: &dyn HomeAssistant,
    request: &PublishRequest,
    page: &[u8],
) -> Result<AppRecord> {
    let upload = upload_page(ha, page).await?;
    ha.admin_publish(request, &upload).await
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
}
