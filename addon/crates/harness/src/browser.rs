//! Launching headless Chromium (architecture section 12): as uid 1002 when running as root, with
//! only an allowlisted environment, HOME and the profile under a per-run directory, and `--no-sandbox`.
//!
//! The warden starts Chromium as its row of the programs table says (`programs::STARTS`): as
//! uid 1002, with the row's environment, switches only. When the builder is root the run
//! directory is uid 1002's place: the warden makes it in a root-owned directory and every file
//! operation in it is done by the place's worker as uid 1002, so root never opens, runs or
//! removes anything uid 1002 could have replaced.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chromiumoxide::browser::Browser;
use chromiumoxide::handler::HandlerConfig;
use futures_util::{FutureExt as _, StreamExt};
use rootfs::{Dir, Tree};
use tokio::io::{AsyncBufReadExt as _, BufReader};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::Error;
use crate::cdp::{CALL_LIMIT, Ender, Life, Tab};

/// The uid and gid Chromium runs as when the builder is root.
pub const CHROMIUM_ID: u32 = programs::CHROMIUM_ID;

#[derive(Debug, Clone, Default)]
pub struct ChromeConfig {
    /// The Chromium binary; else `AB_CHROMIUM`, `CHROMIUM`, then the usual names on `PATH`.
    pub executable: Option<PathBuf>,
    /// Where the per-run directory goes; else `AB_CHROMIUM_DIR`, `/data/cache/chromium`, then
    /// [`rootfs::local::private_dir`], the one directory root keeps for a development run.
    pub base_dir: Option<PathBuf>,
    /// Adds `--no-zygote`, which Chromium needs under qemu user emulation. Also set by
    /// `AB_CHROMIUM_NO_ZYGOTE=1`.
    pub no_zygote: bool,
    /// The limit on each call to the browser; else [`CALL_LIMIT`].
    pub call_limit: Option<Duration>,
}

/// How long ending the browser's process group may take.
const END_LIMIT: Duration = Duration::from_secs(10);

/// Chromium's switches. `--disable-site-isolation-trials` and `--disable-features=...Isolate...` are
/// left out on purpose: with them in effect the harness no longer finds the app frame
/// ("the app's frame did not appear"), and the checks were measured without them.
/// `disable-field-trial-config` drops the field-trial table a Chrome for Testing build carries
/// (156 turns XSLT off with it), so a build with the table behaves as one without.
const SWITCHES: [&str; 18] = [
    "disable-field-trial-config",
    "disable-dev-shm-usage",
    "disable-gpu",
    "disable-background-networking",
    "disable-background-timer-throttling",
    "disable-backgrounding-occluded-windows",
    "disable-renderer-backgrounding",
    "disable-breakpad",
    "disable-component-update",
    "disable-default-apps",
    "disable-sync",
    "disable-popup-blocking",
    "no-first-run",
    "no-default-browser-check",
    "metrics-recording-only",
    "password-store=basic",
    "force-color-profile=srgb",
    "font-render-hinting=none",
];

fn split_switch(switch: &str) -> (String, Option<String>) {
    match switch.split_once('=') {
        Some((key, value)) => (key.to_owned(), Some(value.to_owned())),
        None => (switch.to_owned(), None),
    }
}

/// The run directory of one browser, removed with it: uid 1002's place when the builder is
/// root, else a directory of the builder's own.
enum RunDir {
    Place(supervise::Place),
    Own {
        base: Tree,
        name: String,
        path: PathBuf,
        removed: bool,
    },
}

impl RunDir {
    fn path(&self) -> &Path {
        match self {
            Self::Place(place) => place.path(),
            Self::Own { path, .. } => path,
        }
    }

    /// Removes the directory with what the browser left in it. Blocking.
    fn remove(&mut self) {
        match self {
            Self::Place(place) => {
                let _ = place.remove();
            }
            Self::Own {
                base,
                name,
                removed,
                ..
            } => {
                let _ = base.remove_tree(Path::new(name));
                *removed = true;
            }
        }
    }
}

impl Drop for RunDir {
    fn drop(&mut self) {
        // Close removes it already; this is for a browser that was dropped instead. A place
        // removes itself when dropped.
        let Self::Own {
            base,
            name,
            removed: false,
            ..
        } = self
        else {
            return;
        };
        let Ok(base) = base.try_clone() else {
            return;
        };
        let name = name.clone();
        rootfs::blocking::detach(move || {
            let _ = base.remove_tree(Path::new(&name));
        });
    }
}

pub struct Chrome {
    browser: Browser,
    life: Life,
    task: JoinHandle<()>,
    drain: JoinHandle<()>,
    // Dropped before the run directory: ends the browser's processes before the directory goes.
    keeper: Keeper,
    run: RunDir,
}

/// The task that owns Chromium's process: it reports the exit to every waiting call and ends the
/// process group when the browser exits, is closed or is dropped. Dropping the task (a panic
/// unwinding the runtime) drops the child, which lets the warden end the group.
struct Keeper {
    pid: Option<u32>,
    stop: Option<oneshot::Sender<Duration>>,
    task: JoinHandle<()>,
}

fn said(tail: &Mutex<VecDeque<String>>) -> String {
    tail.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .cloned()
        .collect::<Vec<_>>()
        .join(" | ")
}

impl Keeper {
    fn start(
        mut process: supervise::Child,
        ender: Ender,
        tail: Arc<Mutex<VecDeque<String>>>,
    ) -> Self {
        let (stop, stopped) = oneshot::channel::<Duration>();
        let pid = process.id();
        let task = tokio::spawn(async move {
            let grace = tokio::select! {
                status = process.wait() => {
                    let status = status.map_or_else(|e| e.to_string(), |s| s.to_string());
                    ender.end(format!("Chromium exited, {status}: {}", said(&tail)));
                    None
                }
                grace = stopped => {
                    ender.end("Chromium was closed");
                    grace.ok()
                }
            };
            if let Some(grace) = grace {
                let _ = tokio::time::timeout(grace, process.wait()).await;
            }
            let _ = tokio::time::timeout(END_LIMIT, process.end()).await;
        });
        Self {
            pid,
            stop: Some(stop),
            task,
        }
    }

    /// Lets the browser exit for up to `grace`, then ends its group, and waits for that.
    async fn close(mut self, grace: Duration) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(grace);
        }
        let task = &mut self.task;
        if tokio::time::timeout(grace + END_LIMIT * 2, task)
            .await
            .is_err()
        {
            self.task.abort();
        }
    }
}

impl Drop for Keeper {
    fn drop(&mut self) {
        // A dropped stop sender also ends the group; the task finishes on its own.
        self.stop.take();
    }
}

fn on_path(names: &[&str]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for name in names {
            let candidate = dir.join(name);
            if rootfs::local::is_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// The Chromium binary, if one can be found. Blocking: it looks at the disk.
#[must_use]
pub fn find_chromium(configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = configured {
        return Some(p.to_path_buf());
    }
    for var in ["AB_CHROMIUM", "CHROMIUM"] {
        if let Some(v) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(v));
        }
    }
    on_path(&["chromium", "chromium-browser", "google-chrome", "chrome"])
}

/// The user Chromium's files belong to.
fn chromium_user() -> u32 {
    CHROMIUM_ID
}

/// Where the per-run directory goes.
fn base_dir(cfg: &ChromeConfig) -> Result<PathBuf, Error> {
    if let Some(dir) = cfg
        .base_dir
        .clone()
        .or_else(|| std::env::var_os("AB_CHROMIUM_DIR").map(PathBuf::from))
        .or_else(|| {
            rootfs::local::is_dir("/data/cache/chromium")
                .then(|| PathBuf::from("/data/cache/chromium"))
        })
    {
        return Ok(dir);
    }
    rootfs::local::private_dir()
        .map_err(|e| Error::Browser(format!("no directory for the run: {e}")))
}

/// What the launch needs from the disk, found and made while the thread may block.
struct Prepared {
    exe: PathBuf,
    run: RunDir,
    home: PathBuf,
    profile: PathBuf,
    tmp: PathBuf,
}

/// The browser's home, profile and temporary directory, made by whoever owns the run directory.
fn make_dirs(run: &dyn Dir) -> std::io::Result<()> {
    for dir in ["home", "profile", "tmp"] {
        run.create_dir_all(Path::new(dir), 0o700)?;
    }
    Ok(())
}

fn prepare(cfg: &ChromeConfig) -> Result<Prepared, Error> {
    let exe = find_chromium(cfg.executable.as_deref())
        .ok_or_else(|| Error::Browser("no Chromium binary found; set AB_CHROMIUM".into()))?;
    let base_path = base_dir(cfg)?;
    let failed =
        |what: &Path, e: std::io::Error| Error::Browser(format!("{}: {e}", what.display()));
    rootfs::local::create_dir_all(&base_path).map_err(|e| failed(&base_path, e))?;
    let base = Tree::open(&base_path).map_err(|e| failed(&base_path, e))?;
    let root = rootfs::is_root();
    if root {
        // uid 1002 could replace what root uses in a directory it can write.
        let meta = base.meta().map_err(|e| failed(&base_path, e))?;
        if meta.uid != 0 || meta.mode & 0o022 != 0 {
            return Err(Error::Browser(format!(
                "{} must belong to root and not be writable by others: uid {CHROMIUM_ID} could replace what root uses",
                base_path.display()
            )));
        }
    }
    let run = if root {
        let kind = programs::place("browser")
            .ok_or_else(|| Error::Browser("the table has no browser place".into()))?;
        let place = supervise::Place::make(kind, &base_path, chromium_user()).map_err(|e| {
            Error::Browser(format!("run directory in {}: {e}", base_path.display()))
        })?;
        RunDir::Place(place)
    } else {
        // The builder's own: the browser runs as the builder.
        let name = base.create_unique_dir("r-", 0o711).map_err(|e| {
            Error::Browser(format!("run directory in {}: {e}", base_path.display()))
        })?;
        let path = base.path().join(&name);
        RunDir::Own {
            base,
            name,
            path,
            removed: false,
        }
    };
    let made = match &run {
        RunDir::Place(place) => make_dirs(place),
        RunDir::Own { base, name, .. } => base
            .open_dir(Path::new(name))
            .and_then(|tree| make_dirs(&tree)),
    };
    made.map_err(|e| failed(run.path(), e))?;
    let path = run.path().to_path_buf();
    let (home, profile, tmp) = (path.join("home"), path.join("profile"), path.join("tmp"));
    Ok(Prepared {
        exe,
        run,
        home,
        profile,
        tmp,
    })
}

/// The command line: the same switches `chromiumoxide` adds for a headless launch with its
/// defaults off.
fn command_line(cfg: &ChromeConfig, prepared: &Prepared) -> Vec<String> {
    let mut switches: Vec<(String, Option<String>)> =
        SWITCHES.iter().map(|s| split_switch(s)).collect();
    if cfg.no_zygote || std::env::var_os("AB_CHROMIUM_NO_ZYGOTE").is_some_and(|v| v == "1") {
        switches.push(("no-zygote".into(), None));
    }
    for (key, value) in [
        ("remote-debugging-port", Some("0".to_owned())),
        ("disable-extensions", None),
        (
            "user-data-dir",
            Some(prepared.profile.display().to_string()),
        ),
        ("no-sandbox", None),
        ("disable-setuid-sandbox", None),
        ("headless", Some("new".to_owned())),
        ("hide-scrollbars", None),
        ("mute-audio", None),
    ] {
        switches.push((key.into(), value));
    }
    switches
        .into_iter()
        .map(|(key, value)| match value {
            Some(value) => format!("--{key}={value}"),
            None => format!("--{key}"),
        })
        .collect()
}

/// Chromium as a process to start: its row's user, which the warden gives it when it is root,
/// the row's environment (`PATH` and `LANG` fixed, `HOME` and `TMPDIR` the run's), so the
/// builder's own (the Supervisor token, the API keys) never reaches the browser or a page's
/// renderer, and switches only.
#[must_use]
pub fn launch_spec(exe: &Path, home: &Path, tmp: &Path, args: Vec<String>) -> supervise::Spec {
    let user = if rootfs::is_root() {
        programs::row(programs::CHROMIUM, programs::Spawner::Builder).user
    } else {
        programs::RunsAs::Root
    };
    let mut spec = supervise::Spec::for_user(user, exe);
    spec.set_args(args);
    spec.set_env(vec![
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("LANG".into(), "C.UTF-8".into()),
        ("HOME".into(), home.display().to_string()),
        ("TMPDIR".into(), tmp.display().to_string()),
    ]);
    spec.set_stdio(
        supervise::Io::Null,
        supervise::Io::Null,
        supervise::Io::Piped,
    );
    spec
}

/// Reads the browser's standard error for the rest of its life. The first line that says
/// where it listens goes to `found`; the last lines are kept for an error message.
fn read_stderr(
    stderr: tokio::process::ChildStderr,
    found: tokio::sync::oneshot::Sender<String>,
    tail: Arc<Mutex<VecDeque<String>>>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut found = Some(found);
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some((_, ws)) = line.rsplit_once("listening on ")
                && ws.starts_with("ws")
                && ws.contains("devtools/browser")
                && let Some(found) = found.take()
            {
                let _ = found.send(ws.trim().to_owned());
            }
            let mut tail = tail.lock().unwrap_or_else(PoisonError::into_inner);
            if tail.len() >= 20 {
                tail.pop_front();
            }
            tail.push_back(line.chars().take(300).collect());
        }
    })
}

impl Chrome {
    /// Starts Chromium.
    ///
    /// # Errors
    /// When no binary is found, the run directory cannot be made or is not safe,
    /// or Chromium does not start.
    pub async fn launch(cfg: &ChromeConfig) -> Result<Self, Error> {
        let config = cfg.clone();
        let prepared = rootfs::blocking::run(move || prepare(&config))
            .await
            .map_err(|e| Error::Browser(format!("the launch did not finish: {e}")))??;
        let spec = launch_spec(
            &prepared.exe,
            &prepared.home,
            &prepared.tmp,
            command_line(cfg, &prepared),
        );
        let mut process = supervise::spawn(&spec)
            .await
            .map_err(|e| Error::Browser(format!("launch {}: {e}", prepared.exe.display())))?;
        let stderr = process
            .stderr
            .take()
            .ok_or_else(|| Error::Browser("no stderr".into()))?;
        let tail: Arc<Mutex<VecDeque<String>>> = Arc::default();
        let (found, listening) = tokio::sync::oneshot::channel();
        // Standard error stays open and read, or a full pipe would stop the browser.
        let drain = read_stderr(stderr, found, tail.clone());
        let limit = cfg.call_limit.unwrap_or(CALL_LIMIT);
        let (life, ender) = Life::new(limit);
        let keeper = Keeper::start(process, ender.clone(), tail.clone());
        let connect = async {
            let ws = listening.await.map_err(|_| {
                Error::Browser(format!(
                    "Chromium ended before it said where it listens: {}",
                    said(&tail)
                ))
            })?;
            Browser::connect_with_config(
                ws,
                HandlerConfig {
                    request_timeout: limit,
                    ..HandlerConfig::default()
                },
            )
            .await
            .map_err(|e| Error::Browser(format!("connect: {e}")))
        };
        let launched = life
            .within("Chromium's start", Duration::from_secs(60), connect)
            .await;
        let (browser, mut handler) = match launched {
            Ok(pair) => pair,
            Err(e) => {
                drain.abort();
                keeper.close(Duration::ZERO).await;
                return Err(e);
            }
        };
        let task = tokio::spawn(async move {
            while handler.next().await.is_some() {}
            ender.end("the DevTools connection closed");
        });
        Ok(Self {
            browser,
            life,
            task,
            drain,
            keeper,
            run: prepared.run,
        })
    }

    /// A blank page.
    ///
    /// # Errors
    /// When Chromium refuses a new target, does not make one within the limit, or ends.
    pub async fn new_page(&self) -> Result<Tab, Error> {
        let page = self
            .browser
            .new_page("about:blank")
            .map(|r| r.map_err(|e| Error::Browser(format!("Target.createTarget: {e}"))));
        let page = self
            .life
            .within("Target.createTarget (a new page)", self.life.limit(), page)
            .await?;
        Ok(Tab::new(page, self.life.clone()))
    }

    /// The browser process's pid, for a test that ends it.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.keeper.pid
    }

    /// Whether Chromium still runs, and the limit on each call to it.
    #[must_use]
    pub fn life(&self) -> &Life {
        &self.life
    }

    /// The browser's `DevTools` websocket address.
    #[must_use]
    pub fn ws_url(&self) -> String {
        self.browser.websocket_address().clone()
    }

    /// The run directory; removed with the browser.
    #[must_use]
    pub fn run_dir(&self) -> &Path {
        self.run.path()
    }

    /// Closes Chromium, ends everything it started and removes the run directory.
    pub async fn close(self) {
        let Self {
            mut browser,
            life,
            task,
            drain,
            keeper,
            mut run,
        } = self;
        let close = browser
            .close()
            .map(|r| r.map_err(|e| Error::Browser(e.to_string())));
        let _ = life.within("Browser.close", life.limit(), close).await;
        task.abort();
        drain.abort();
        keeper.close(Duration::from_secs(10)).await;
        let _ = tokio::time::timeout(
            Duration::from_secs(30),
            rootfs::blocking::run(move || run.remove()),
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The warden refuses a start whose environment has a key its row does not list.
    #[test]
    fn every_key_of_the_environment_is_in_the_chromium_row() {
        let row = programs::start("chromium").unwrap();
        let spec = launch_spec(
            "/usr/bin/chromium".as_ref(),
            "/h".as_ref(),
            "/t".as_ref(),
            Vec::new(),
        );
        for (key, _) in spec.env() {
            assert!(
                row.env.iter().any(|(k, _)| k == key),
                "the chromium row has no {key}"
            );
        }
    }

    #[test]
    fn the_spec_is_chromiums_row_with_its_environment_and_switches() {
        let id = programs::row(programs::CHROMIUM, programs::Spawner::Builder)
            .user
            .id()
            .expect("Chromium leaves a lower user's processes");
        assert_eq!(CHROMIUM_ID, id);
        let spec = launch_spec(
            Path::new(programs::CHROMIUM),
            Path::new("/r/home"),
            Path::new("/r/tmp"),
            vec!["--a".into()],
        );
        let start = programs::start_of(programs::CHROMIUM).expect("a row for Chromium");
        assert_eq!(start.user.id(), id);
        assert_eq!(spec.program(), Path::new(programs::CHROMIUM));
        assert_eq!(spec.user().map(|u| u.uid), rootfs::is_root().then_some(id));
        assert_eq!(spec.args(), ["--a"]);
        let keys: Vec<&str> = spec.env().iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["PATH", "LANG", "HOME", "TMPDIR"]);
        let row_keys: Vec<&str> = start.env.iter().map(|(k, _)| *k).collect();
        assert!(keys.iter().all(|k| row_keys.contains(k)), "{row_keys:?}");
    }
}
