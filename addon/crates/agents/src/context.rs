//! The state of one run that the MCP server and the runners share: the workspace, the phase,
//! the write approval and the channel the build loop reads events from.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use rootfs::Dir;

use async_trait::async_trait;
use base64::Engine as _;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::mpsc;

use crate::approval::{Decision, Phase, WriteApproval, WriteRequest};
use crate::event::{AgentEvent, PlanEntity};

/// A random 32-byte token, base64url without padding.
///
/// # Panics
/// The operating system has no random source.
#[must_use]
pub fn random_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the operating system provides random bytes");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// One owned automation, script or helper as read back from Home Assistant.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OwnedEntry {
    pub entity_id: String,
    pub kind: String,
    pub config: Value,
}

/// What `app_current` and `app_owned` report.
#[derive(Debug, Clone, Default)]
pub struct AppInfo {
    pub app_id: String,
    pub version: Option<u32>,
    pub manifest: Option<Value>,
    /// Owned entities that were changed in Home Assistant since the last version.
    pub changed_in_ha: Vec<String>,
    pub owned: Vec<OwnedEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckOutcome {
    pub passed: bool,
    /// The section 12 text when the checks failed, else a one-line confirmation.
    pub output: String,
}

/// Runs the builder's checks over a workspace; the build loop implements it.
#[async_trait]
pub trait CheckRunner: Send + Sync {
    async fn run(&self, workspace: Arc<dyn Dir>) -> Result<CheckOutcome, String>;

    /// What the builder would refuse in a proposed manifest; nothing when it cannot tell.
    async fn plan_problems(&self, _manifest: &Value) -> Vec<String> {
        Vec::new()
    }

    /// Entity rows a headless plan cannot confirm. Interactive plans let the person resolve them.
    async fn plan_entity_problems(&self, _entities: &[PlanEntity]) -> Vec<String> {
        Vec::new()
    }
}

/// A directory the builder never opens, known by its path only: the agent's own home, where a
/// sign-in test runs it. Every operation on it is refused.
#[derive(Debug, Clone)]
pub struct Unopened(PathBuf);

impl Unopened {
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    fn refused(&self) -> std::io::Error {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("the builder does not open {}", self.0.display()),
        )
    }
}

impl Dir for Unopened {
    fn path(&self) -> &Path {
        &self.0
    }

    fn stat(&self, _: &Path) -> std::io::Result<rootfs::Meta> {
        Err(self.refused())
    }

    fn read_dir(&self, _: &Path) -> std::io::Result<Vec<rootfs::DirEntry>> {
        Err(self.refused())
    }

    fn read(&self, _: &Path, _: u64) -> std::io::Result<Vec<u8>> {
        Err(self.refused())
    }

    fn read_files(
        &self,
        _: &Path,
        _: rootfs::Limits,
    ) -> std::io::Result<std::collections::BTreeMap<String, Vec<u8>>> {
        Err(self.refused())
    }

    fn list(&self, _: &Path, _: bool) -> std::io::Result<Vec<rootfs::Listed>> {
        Err(self.refused())
    }

    fn create_dir_all(&self, _: &Path, _: u32) -> std::io::Result<()> {
        Err(self.refused())
    }

    fn write(&self, _: &Path, _: &[u8], _: rootfs::WriteOpts) -> std::io::Result<()> {
        Err(self.refused())
    }

    fn remove_file(&self, _: &Path) -> std::io::Result<()> {
        Err(self.refused())
    }

    fn remove_tree(&self, _: &Path) -> std::io::Result<()> {
        Err(self.refused())
    }

    fn remove_unexpected(&self) -> std::io::Result<Vec<String>> {
        Err(self.refused())
    }
}

pub struct RunSpec {
    /// The agent's workspace: every read and write the builder makes of it goes through this
    /// directory, the agent's place or a tree of the builder's own.
    pub tree: Arc<dyn Dir>,
    pub phase: Phase,
    pub app: AppInfo,
    pub checks: Option<Arc<dyn CheckRunner>>,
}

pub struct RunContext {
    pub(crate) tree: Arc<dyn Dir>,
    pub(crate) approval: WriteApproval,
    /// Directories outside the workspace that the agent may read (the skills).
    read_roots: Mutex<Vec<PathBuf>>,
    phase: Mutex<Phase>,
    events_tx: mpsc::UnboundedSender<AgentEvent>,
    events_rx: Mutex<Option<mpsc::UnboundedReceiver<AgentEvent>>>,
    pub(crate) app: AppInfo,
    pub(crate) checks: Option<Arc<dyn CheckRunner>>,
    /// How many plans `propose_plan` has sent back for the builder's problems.
    plan_refusals: AtomicU32,
}

impl std::fmt::Debug for RunContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunContext")
            .field("workspace", &self.tree.path())
            .field("phase", &self.phase())
            .finish_non_exhaustive()
    }
}

impl RunContext {
    #[must_use]
    pub fn new(spec: RunSpec) -> Arc<Self> {
        let approval = WriteApproval::new(spec.tree.clone());
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        Arc::new(Self {
            tree: spec.tree,
            approval,
            read_roots: Mutex::new(Vec::new()),
            phase: Mutex::new(spec.phase),
            events_tx,
            events_rx: Mutex::new(Some(events_rx)),
            app: spec.app,
            checks: spec.checks,
            plan_refusals: AtomicU32::new(0),
        })
    }

    /// Counts a plan sent back; true while fewer than `limit` were.
    pub(crate) fn refuse_plan(&self, limit: u32) -> bool {
        self.plan_refusals
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < limit).then_some(n + 1)
            })
            .is_ok()
    }

    /// The workspace's path, for the working directory of the agent's process.
    #[must_use]
    pub fn workspace(&self) -> &Path {
        self.tree.path()
    }

    /// The workspace, opened.
    #[must_use]
    pub fn tree(&self) -> &Arc<dyn Dir> {
        &self.tree
    }

    /// Lets the agent read below `dir` (a directory of the image, such as the skills), as well
    /// as the workspace.
    pub fn allow_reading(&self, dir: &Path) {
        let dir = dir.to_path_buf();
        self.read_roots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(dir);
    }

    /// Whether the agent may read `given`: a path with no `..` part that lies in the workspace
    /// and passes through no link there, or in a directory allowed with [`Self::allow_reading`]
    /// (those are the image's and are resolved by path). Looks at the disk, so async code runs
    /// it through `rootfs::blocking::run`.
    #[must_use]
    pub fn may_read(&self, given: &Path) -> bool {
        use std::path::Component;
        if given
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            return false;
        }
        let joined = if given.is_absolute() {
            given.to_path_buf()
        } else {
            self.approval.root().join(given)
        };
        if let Ok(rel) = joined.strip_prefix(self.approval.root()) {
            return self.free_of_links(rel);
        }
        // A path that does not exist cannot be read; the nearest existing parent decides.
        let mut probe = joined.as_path();
        let resolved = loop {
            if let Ok(real) = rootfs::local::canonicalize(probe) {
                break real;
            }
            match probe.parent() {
                Some(parent) => probe = parent,
                None => return false,
            }
        };
        let roots = self
            .read_roots
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        roots.iter().any(|r| {
            resolved.starts_with(rootfs::local::canonicalize(r).unwrap_or_else(|_| r.clone()))
        })
    }

    /// Whether no existing step of `rel` is a link: a link in the workspace is the agent's, and
    /// where it leads is not the workspace.
    fn free_of_links(&self, rel: &Path) -> bool {
        let mut at = PathBuf::new();
        for part in rel.components() {
            at.push(part);
            match self.tree.stat(&at) {
                Ok(meta) if meta.kind == rootfs::Kind::Symlink => return false,
                Ok(_) => {}
                // What does not exist cannot be read; a path through a file or a link is refused.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
                Err(_) => return false,
            }
        }
        true
    }

    #[must_use]
    pub fn phase(&self) -> Phase {
        *self.phase.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_phase(&self, phase: Phase) {
        *self.phase.lock().unwrap_or_else(PoisonError::into_inner) = phase;
    }

    pub fn emit(&self, event: AgentEvent) {
        // The receiver is gone when the run is over; a late event has nowhere to go.
        let _ = self.events_tx.send(event);
    }

    /// The event stream, handed to the session that runs the agent. `None` when taken.
    #[must_use]
    pub fn take_events(&self) -> Option<mpsc::UnboundedReceiver<AgentEvent>> {
        self.events_rx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Decides a write in the current phase and records the decision as an event.
    #[must_use]
    pub fn decide_write(&self, request: &WriteRequest<'_>) -> Decision {
        let decision = self.approval.decide(self.phase(), request);
        self.emit(AgentEvent::Write {
            tool: request.tool.to_owned(),
            use_id: request.use_id.map(str::to_owned),
            path: decision.path.clone(),
            allowed: decision.allowed,
            reason: decision.reason.clone(),
        });
        decision
    }

    /// Writes a file through the run's normal approval, including its size and path checks.
    /// The builder uses this for starter files; agent tools use it for their writes.
    pub fn write_file(&self, path: &str, bytes: &[u8], tool: &str) -> Result<String, String> {
        let decision = self.decide_write(&WriteRequest {
            tool,
            use_id: None,
            path: Path::new(path),
            new_size: Some(bytes.len() as u64),
            delete: false,
        });
        if !decision.allowed {
            return Err(decision
                .reason
                .unwrap_or_else(|| "The builder refused that write.".to_owned()));
        }
        let rel = PathBuf::from(&decision.path);
        if let Some(parent) = rel.parent().filter(|p| !p.as_os_str().is_empty()) {
            self.tree
                .create_dir_all(parent, 0o755)
                .map_err(|e| format!("Could not make its folder: {e}"))?;
        }
        self.tree
            .write(&rel, bytes, rootfs::WriteOpts::new(0o644))
            .map_err(|e| format!("Could not write it: {e}"))?;
        Ok(decision.path)
    }

    /// Removes one file through the run's approval as a delete: what the approval refuses
    /// for a write is refused here, and a directory is never removed.
    pub fn remove_file(&self, path: &str, tool: &str) -> Result<String, String> {
        let decision = self.decide_write(&WriteRequest {
            tool,
            use_id: None,
            path: Path::new(path),
            new_size: None,
            delete: true,
        });
        if !decision.allowed {
            return Err(decision
                .reason
                .unwrap_or_else(|| "The builder refused that removal.".to_owned()));
        }
        let rel = PathBuf::from(&decision.path);
        match self.tree.stat(&rel) {
            Ok(meta) if meta.kind == rootfs::Kind::File => {}
            Ok(_) => return Err("That path is not a file; only a file can be removed.".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(format!("There is no {} in the workspace.", decision.path));
            }
            Err(e) => return Err(format!("Could not remove it: {e}")),
        }
        // A link swapped in after the look is removed itself, never followed.
        self.tree
            .remove_file(&rel)
            .map_err(|e| format!("Could not remove it: {e}"))?;
        Ok(decision.path)
    }
}
