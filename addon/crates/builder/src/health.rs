//! Connecting to Home Assistant, and the health check of architecture section 3: at start and
//! every five minutes, each fault that holds is raised through the integration's issue
//! commands, or as a persistent notification when the integration is not set up.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use ha::{HomeAssistant as _, Mode};
use store::Provider;
use tokio_util::sync::CancellationToken;

use crate::error::{Action, INTEGRATION_MISSING};
use crate::providers;
use crate::state::{Core, Fault};

pub const CHECK_EVERY: Duration = Duration::from_mins(5);
const MIN_FREE_BYTES: u64 = 500 * 1024 * 1024;
const RETRY: Duration = Duration::from_secs(10);

/// Has the HA broker connect to Home Assistant once and, in Supervisor mode, announce the
/// discovery.
///
/// # Errors
/// The broker is not configured for Home Assistant or Home Assistant does not accept it.
pub async fn connect_once(core: &Core) -> Result<(), String> {
    let connected = core.ha.connect().await.map_err(|e| e.to_string())?;
    if connected.mode == Mode::Supervisor
        && let Err(e) = core.ha.announce().await
    {
        tracing::warn!("the discovery message could not be sent: {e}");
    }
    Ok(())
}

/// Keeps trying until Home Assistant is reached, then runs the health check forever.
pub async fn run(core: Arc<Core>, stop: CancellationToken) {
    while !core.ha.is_connected() {
        match connect_once(&core).await {
            Ok(()) => {
                *core
                    .connect_error
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = None;
                tracing::info!("connected to Home Assistant");
            }
            Err(e) => {
                tracing::warn!("Home Assistant is not reachable yet: {e}");
                *core
                    .connect_error
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some(e);
                tokio::select! {
                    () = stop.cancelled() => return,
                    () = tokio::time::sleep(RETRY) => {}
                }
            }
        }
    }
    loop {
        check(&core).await;
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(CHECK_EVERY) => {}
        }
    }
}

fn is_unknown_command(error: &ha::Error) -> bool {
    matches!(error, ha::Error::Unsupported(_))
        || matches!(error, ha::Error::Command { code, .. } if code == "unknown_command")
}

/// The faults that hold now.
async fn faults_now(core: &Core, integration_missing: bool) -> Vec<Fault> {
    let mut faults = Vec::new();
    let mut fault = |code: &str, message: String, action: Action, issue: bool| {
        faults.push(Fault {
            code: code.to_owned(),
            message,
            action: Some(action),
            issue_id: issue.then(|| code.to_owned()),
        });
    };
    if integration_missing {
        fault(
            "integration_missing",
            INTEGRATION_MISSING.into(),
            Action::href("Open integrations", "/config/integrations/dashboard"),
            false,
        );
    }
    if let Ok(settings) = core.load_settings().await
        && let Some(provider) = settings.provider
    {
        if provider != Provider::Local && !providers::usable(core, provider).await {
            let name = match provider {
                Provider::Claude | Provider::ClaudeApiKey => "Claude",
                _ => "ChatGPT",
            };
            fault(
                "provider_signed_out",
                format!("{name} is signed out. Sign in again."),
                Action::op("Sign in", "sign_in"),
                true,
            );
        }
        if provider == Provider::Local
            && (core.qualifier.qualified().is_none() || !core.qualifier.reachable().await)
        {
            fault(
                "local_model_unqualified",
                "The local model has not passed the check, or its server stopped answering.".into(),
                Action::op("Choose a provider", "providers"),
                true,
            );
        }
    }
    if let Some(free) = crate::fsx::free_bytes(&core.cfg.data).await
        && free < MIN_FREE_BYTES
    {
        fault(
            "disk_full",
            "The add-on's disk is full. Free space in Settings > System > Storage.".into(),
            Action::href("Open storage", "/config/storage"),
            true,
        );
    }
    if !crate::fsx::has_chromium().await {
        fault(
            "chromium_missing",
            "Chromium is missing from the add-on, so apps cannot be checked. Reinstall the add-on."
                .into(),
            Action::op("Reload", "reload"),
            true,
        );
    }
    faults
}

async fn placeholders(core: &Core, fault_code: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    match fault_code {
        "provider_signed_out" => {
            let name = core
                .load_settings()
                .await
                .ok()
                .and_then(|s| s.provider)
                .map_or("provider", providers::provider_id);
            map.insert("provider".into(), name.into());
        }
        "local_model_unqualified" => {
            let model = core.qualifier.entered().map(|(_, m)| m).unwrap_or_default();
            map.insert("model".into(), model);
        }
        "disk_full" => {
            map.insert("free".into(), "under 500 MiB".into());
        }
        _ => {}
    }
    map
}

/// Asks Home Assistant whether the integration answers, and records the answer.
pub async fn probe_integration(core: &Core) {
    if core.ha.is_connected() {
        match core.ha.admin_list().await {
            Ok(_) => core.set_integration_missing(false),
            Err(e) if is_unknown_command(&e) => core.set_integration_missing(true),
            Err(e) => tracing::warn!("the integration could not be probed: {e}"),
        }
    }
}

/// One pass of the health check.
pub async fn check(core: &Arc<Core>) {
    probe_integration(core).await;
    let missing = core.integration_missing();
    let now = faults_now(core, missing && core.ha.is_connected()).await;
    let now_codes: HashSet<String> = now.iter().map(|f| f.code.clone()).collect();
    // Issues raised through the integration.
    let (to_raise, to_clear): (Vec<Fault>, Vec<String>) = {
        let raised = core
            .health
            .raised
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let raise = now
            .iter()
            .filter(|f| f.issue_id.is_some() && !raised.contains(&f.code))
            .cloned()
            .collect();
        let clear = raised
            .iter()
            .filter(|c| !now_codes.contains(*c))
            .cloned()
            .collect();
        (raise, clear)
    };
    if core.ha.is_connected() && !missing {
        for fault in to_raise {
            let args = placeholders(core, &fault.code).await;
            match core.ha.issue_create(&fault.code, &args).await {
                Ok(()) => {
                    core.health
                        .raised
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(fault.code);
                }
                Err(e) => tracing::warn!("an issue could not be raised: {e}"),
            }
        }
        for code in to_clear {
            if core.ha.issue_delete(&code).await.is_ok() {
                core.health
                    .raised
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&code);
            }
        }
    }
    // Persistent notifications while the integration is absent.
    if core.ha.is_connected() && missing {
        notify(core, &now, &now_codes).await;
    }
    *core
        .health
        .faults
        .write()
        .unwrap_or_else(PoisonError::into_inner) = now;
}

async fn notify(core: &Core, now: &[Fault], now_codes: &HashSet<String>) {
    let (create, dismiss): (Vec<&Fault>, Vec<String>) = {
        let notified = core
            .health
            .notified
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        (
            now.iter().filter(|f| !notified.contains(&f.code)).collect(),
            notified
                .iter()
                .filter(|c| !now_codes.contains(*c))
                .cloned()
                .collect(),
        )
    };
    for fault in create {
        if core.ha.notify(&fault.code, &fault.message).await.is_ok() {
            core.health
                .notified
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(fault.code.clone());
        }
    }
    for code in dismiss {
        if core.ha.dismiss(&code).await.is_ok() {
            core.health
                .notified
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&code);
        }
    }
}
