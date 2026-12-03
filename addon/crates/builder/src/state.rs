//! The shared state of the server: configuration, the store, the Home Assistant handle, the
//! MCP server for the agent, the one running build and what the routes read.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Instant;

use agents::{Library, McpServer, PlanProposal};
use ha::HomeAssistant;
use serde::Serialize;
use serde_json::Value;
use store::Store;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::auth::Sessions;
use crate::config::Config;
use crate::error::Action;
use crate::events::Hub;
use crate::ha_handle::HaHandle;
use crate::library::LibraryData;
use crate::providers::ProviderHub;
use crate::qualifier::Qualifier;

/// A problem the person should know about; the same shape as an API error plus the issue id
/// of architecture section 3.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Fault {
    pub code: String,
    pub message: String,
    pub action: Option<Action>,
    pub issue_id: Option<String>,
}

#[derive(Default)]
pub struct HealthState {
    pub faults: RwLock<Vec<Fault>>,
    /// Issues raised through the integration, so a cleared fault can be deleted.
    pub raised: Mutex<HashSet<String>>,
    /// Faults shown as persistent notifications because the integration is absent.
    pub notified: Mutex<HashSet<String>>,
    /// The last probe of the integration found no `app_builder` commands.
    pub integration_missing: std::sync::atomic::AtomicBool,
}

/// The person's confirmed plan, checked and composed: request, summary, entities, manifest.
#[derive(Debug, Clone)]
pub struct ConfirmedPlan {
    pub plan: Value,
}

/// A plan the build is waiting on.
pub struct PlanWait {
    pub proposal: PlanProposal,
    /// The `plan` event data.
    pub resolved: Value,
    pub tx: oneshot::Sender<ConfirmedPlan>,
}

pub struct ActiveBuild {
    pub build_id: String,
    pub app_id: String,
    pub cancel: CancellationToken,
    pub waiting: Arc<Mutex<Option<PlanWait>>>,
}

/// The one build slot held by a run that is not a person's build (a qualification, a regression
/// run), freed when the run ends or is dropped.
pub struct Slot(Arc<Core>);

impl Drop for Slot {
    fn drop(&mut self) {
        *self.0.active.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

pub struct Core {
    pub cfg: Config,
    pub store: Store,
    pub ha: Arc<HaHandle>,
    pub resolver: ha::AdminResolver,
    pub mcp: McpServer,
    pub agent_library: Library,
    pub library: LibraryData,
    pub qualifier: Arc<dyn Qualifier>,
    pub hub: Hub,
    pub active: Mutex<Option<ActiveBuild>>,
    /// Serializes publish, rollback, unpublish and access changes with each other.
    pub app_lock: tokio::sync::Mutex<()>,
    pub providers: ProviderHub,
    /// The regression runner: the run in progress and the last report.
    pub regression: crate::regression::Regression,
    pub sessions: Sessions,
    pub health: HealthState,
    pub http: reqwest::Client,
    pub started: Instant,
    /// Why Home Assistant is not connected, until it is.
    pub connect_error: Mutex<Option<String>>,
}

impl Core {
    /// The app's `state.json`, read off the executor.
    ///
    /// # Errors
    /// The file cannot be read or the id is not valid.
    pub async fn load_state(&self, app_id: &str) -> crate::error::ApiResult<store::AppState> {
        let (store, id) = (self.store.clone(), app_id.to_owned());
        blocking(move || store.load_state(&id)).await
    }

    /// Writes the app's `state.json`, off the executor.
    ///
    /// # Errors
    /// The file cannot be written.
    pub async fn save_state(
        &self,
        app_id: &str,
        state: &store::AppState,
    ) -> crate::error::ApiResult<()> {
        let (store, id, state) = (self.store.clone(), app_id.to_owned(), state.clone());
        blocking(move || store.save_state(&id, &state)).await
    }

    /// The settings, read off the executor.
    ///
    /// # Errors
    /// The file cannot be read or is not valid.
    pub async fn load_settings(&self) -> crate::error::ApiResult<store::Settings> {
        let store = self.store.clone();
        blocking(move || store.load_settings()).await
    }

    /// Every usage line, read off the executor.
    ///
    /// # Errors
    /// The log cannot be read.
    pub async fn read_usage(&self) -> crate::error::ApiResult<Vec<store::UsageLine>> {
        let store = self.store.clone();
        blocking(move || store.read_usage()).await
    }

    /// Appends one usage line, off the executor.
    ///
    /// # Errors
    /// The log cannot be written.
    pub async fn append_usage(&self, line: store::UsageLine) -> crate::error::ApiResult<()> {
        let store = self.store.clone();
        blocking(move || store.append_usage(&line)).await
    }

    /// Starts everything the server needs except the connection to Home Assistant and the
    /// listener.
    ///
    /// # Errors
    /// The data directory, the store or the MCP server cannot be set up.
    pub async fn new(cfg: Config, qualifier: Arc<dyn Qualifier>) -> Result<Arc<Self>, String> {
        crate::init_tls();
        let (cfg, store, agent_library, library) =
            rootfs::blocking::run(move || Self::prepare_disk(cfg))
                .await
                .map_err(|e| format!("start: {e}"))??;
        let ha = HaHandle::new();
        let as_ha: Arc<dyn HomeAssistant> = ha.clone();
        let mcp = McpServer::start(cfg.mcp_addr, as_ha.clone(), agent_library.clone())
            .await
            .map_err(|e| format!("MCP server on {}: {e}", cfg.mcp_addr))?;
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("http client: {e}"))?;
        let core = Arc::new(Self {
            library,
            resolver: ha::AdminResolver::new(as_ha),
            cfg,
            store,
            ha,
            mcp,
            agent_library,
            qualifier,
            hub: Hub::default(),
            active: Mutex::new(None),
            app_lock: tokio::sync::Mutex::new(()),
            providers: ProviderHub::new(),
            regression: crate::regression::Regression::default(),
            sessions: Sessions::default(),
            health: HealthState::default(),
            http,
            started: Instant::now(),
            connect_error: Mutex::new(None),
        });
        let settling = core.clone();
        rootfs::blocking::run(move || crate::build::settle_interrupted(&settling))
            .await
            .map_err(|e| format!("start: {e}"))?;
        Ok(core)
    }

    /// Everything the start does to the disk: makes the folders, declares the ones a lower user
    /// can write, and opens the store and the libraries.
    fn prepare_disk(cfg: Config) -> Result<(Config, Store, Library, LibraryData), String> {
        for dir in [cfg.builder_dir(), cfg.work_dir()] {
            rootfs::local::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        crate::fsx::prepare_chromium_dir(&cfg).map_err(|e| format!("chromium directory: {e}"))?;
        crate::fsx::prepare_agent_dirs(&cfg).map_err(|e| format!("agent directories: {e}"))?;
        let store = Store::open_in_data(&cfg.data).map_err(|e| format!("store: {e}"))?;
        let agent_library = Library::load(&cfg.library).unwrap_or_else(|e| {
            tracing::warn!("the sample library could not be read: {e}");
            Library::empty()
        });
        let library = LibraryData::load(&cfg.library);
        Ok((cfg, store, agent_library, library))
    }

    /// Takes the build slot for a run named `kind` that `cancel` stops; `None` while a build or
    /// another run holds it.
    pub fn take_slot(self: &Arc<Self>, kind: &str, cancel: CancellationToken) -> Option<Slot> {
        let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
        if active.is_some() {
            return None;
        }
        *active = Some(ActiveBuild {
            build_id: format!("{kind}-{}", uuid::Uuid::new_v4().simple()),
            app_id: String::new(),
            cancel,
            waiting: Arc::default(),
        });
        Some(Slot(self.clone()))
    }

    #[must_use]
    pub fn builds_dir(&self) -> PathBuf {
        self.store.root().join("builds")
    }

    #[must_use]
    pub fn faults(&self) -> Vec<Fault> {
        self.health
            .faults
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The Home Assistant address a person opens, as the HA broker has it configured.
    #[must_use]
    pub fn ha_url(&self) -> Option<String> {
        self.ha.ha_url()
    }

    pub fn integration_missing(&self) -> bool {
        self.health
            .integration_missing
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set_integration_missing(&self, missing: bool) {
        self.health
            .integration_missing
            .store(missing, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Runs blocking store work, such as git, off the async threads.
pub async fn blocking<T, F>(work: F) -> Result<T, crate::error::ApiError>
where
    F: FnOnce() -> Result<T, store::Error> + Send + 'static,
    T: Send + 'static,
{
    rootfs::blocking::run(work)
        .await
        .map_err(|e| {
            crate::error::ApiError::internal(format!("The builder's worker stopped: {e}"))
        })?
        .map_err(Into::into)
}
