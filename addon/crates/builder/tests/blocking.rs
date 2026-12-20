//! A route that reads the builder's files must do it on a worker thread. The runtime here has one
//! worker, and a named pipe stands in for a file that a slow disk makes block: a handler that
//! reads it on the executor stops the whole server, a request for something else included.

#![allow(clippy::disallowed_methods)]

mod support;

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use builder::routes::{Access, ROUTES};
use ha::Mode;
use reqwest::{Method, StatusCode};
use serde_json::json;
use support::Env;
use support::world::{Person, become_person, body_for, fill_for, method, world_as};

/// Replaces `path` with a pipe that nothing writes to until the watchdog does, three seconds on.
/// Returns the flag the watchdog sets when it releases the pipe.
fn pipe_in_place_of(path: &Path, contents: &'static str) -> Arc<AtomicBool> {
    let _ = std::fs::remove_file(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    assert!(Command::new("mkfifo").arg(path).status().unwrap().success());
    let released = Arc::new(AtomicBool::new(false));
    let (flag, pipe) = (released.clone(), path.to_owned());
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(3));
        flag.store(true, Ordering::SeqCst);
        let _ = std::fs::write(pipe, contents);
    });
    released
}

/// Sends `method path` while `path`'s file is a pipe; true when an unrelated request was served
/// before the pipe was released.
async fn server_stays_up(env: &Env, method: Method, path: &str, released: &AtomicBool) -> bool {
    let slow = env.send(method, path, Some(json!({"rounds": 2})));
    let other = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let (status, _) = env.get("/api/entities?q=kitch").await;
        assert_eq!(status, StatusCode::OK);
        !released.load(Ordering::SeqCst)
    };
    let (_, up) = tokio::join!(slow, other);
    up
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn reading_the_settings_does_not_stop_the_server() {
    let env = Env::start(Mode::Supervisor).await;
    let settings = env.core.store.root().join("settings.json");
    let released = pipe_in_place_of(&settings, "{}");
    assert!(
        server_stays_up(&env, Method::GET, "/api/settings", &released).await,
        "GET /api/settings read the file on the executor"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn saving_the_settings_does_not_stop_the_server() {
    let env = Env::start(Mode::Supervisor).await;
    let settings = env.core.store.root().join("settings.json");
    let released = pipe_in_place_of(&settings, "{}");
    assert!(
        server_stays_up(&env, Method::PUT, "/api/settings", &released).await,
        "PUT /api/settings read the file on the executor"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn the_health_check_looks_for_chromium_off_the_executor() {
    // CI sets AB_CHROMIUM, which skips the PATH file checks that failed on the live add-on.
    let output = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "health_check_without_chromium_override"])
        .env("AB_HEALTH_CHILD", "1")
        .env_remove("AB_CHROMIUM")
        .env_remove("CHROMIUM")
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn health_check_without_chromium_override() {
    if std::env::var_os("AB_HEALTH_CHILD").is_none() {
        return;
    }
    let env = Env::start(Mode::Supervisor).await;
    let core = env.core.clone();
    tokio::spawn(async move { builder::health::check(&core).await })
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn the_library_does_not_stop_the_server_while_it_reads_the_builds() {
    let env = Env::start(Mode::Supervisor).await;
    let meta = env.core.store.root().join("builds/b1/meta.json");
    let released = pipe_in_place_of(&meta, "{}");
    assert!(
        server_stays_up(&env, Method::GET, "/api/library?app_id=lamp", &released).await,
        "GET /api/library read the builds on the executor"
    );
}

/// Every regular file under `dir`, the git repositories' own included: a handler that reads a
/// repository on the executor stalls it just as one that reads a setting does.
fn data_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            data_files(&path, out);
        } else if path.is_file() {
            out.push(path);
        }
    }
}

/// How long a released pipe's writer stays open after the name is swapped: a reader that looked
/// the name up before the swap and opens the pipe after it still finds a writer.
const HOLD: Duration = Duration::from_millis(300);

/// Lets every reader blocked on the pipes `paths` through, and puts an empty file under each name
/// so a reader that comes later does not block either. Each pipe is opened for both reading and
/// writing, which never blocks and counts as the writer a blocked reader waits for, and stays
/// open while an empty file is renamed over the name and for `HOLD` after. Closing the writer
/// before the name was replaced left a window in which a reader that opened the pipe found no
/// writer and blocked for good, so the test hung.
fn release_all(paths: &[std::path::PathBuf]) {
    release_steps(paths, || {}, || {});
}

/// `release_all` with a call before the swap and one after it, for the test of the window.
fn release_steps(
    paths: &[std::path::PathBuf],
    before_swap: impl FnOnce(),
    after_swap: impl FnOnce(),
) {
    let held: Vec<_> = paths
        .iter()
        .filter_map(|p| {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(p)
                .ok()
        })
        .collect();
    before_swap();
    for path in paths {
        let mut spare = path.as_os_str().to_owned();
        spare.push(".freed");
        let spare = std::path::PathBuf::from(spare);
        if std::fs::write(&spare, "").is_ok() {
            let _ = std::fs::rename(&spare, path);
        }
    }
    after_swap();
    std::thread::sleep(HOLD);
    drop(held);
}

/// The ids a provider row is called with: every provider the builder knows, since a handler may
/// take a different path for each.
const PROVIDERS: [&str; 4] = ["claude", "claude_api_key", "codex", "local"];

/// The class test for "blocking I/O on the async executor" (architecture section 2, "Blocking
/// work"). The runtime has one worker thread. For each row of the route table, called with a
/// body its handler accepts, every file the builder keeps (its data, the repositories and the
/// image's library and skills) is a pipe that nothing writes to, which is what a stalled disk
/// looks like, and the row is called as the person it is for. A handler that touches the disk on
/// the executor stops the only worker, and the health check that runs alongside cannot answer.
/// The run also counts panics, because a debug build stops a file call made on a task before it
/// can block. Provider rows run once per provider; the Claude program does not exist and the
/// Codex one is a stand-in, so a sign-in that starts fails at once and cannot reach the network.
///
/// The run is made twice, the second time with the builder configured to run the agent as a
/// lower user, as it does in service, so every privilege-drop path a row reaches is taken on a
/// task with the stall check live.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn no_route_stops_the_server_while_the_builders_files_block() {
    let _turn = TURN.lock().await;
    no_route_stops_the_server(None);
}

/// A lower user for the agent. Only the warden's place workers run as it here: the agent
/// programs of the test home do not exist or are not vetted, and nothing is swept.
fn agent_user() -> agents::RunAs {
    support::stand_in_agent()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn no_route_stops_the_server_while_the_builders_files_block_with_the_agent_as_a_lower_user() {
    let _turn = TURN.lock().await;
    if !rootfs::is_root() {
        assert!(
            std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
            "AB_REQUIRE_CHROMIUM is set and this case needs root to act for the agent's user"
        );
        eprintln!("skipped: needs root");
        return;
    }
    no_route_stops_the_server(Some(agent_user()));
}

/// The two runs take turns: each one measures a stall against a clock.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The step the run is in, named by the watchdog if the run stalls.
static STEP: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

fn step(what: String) {
    *STEP
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = what;
}

/// Ends the process, naming the step, if the run is still going after `limit`. A thread of its
/// own, since a stall on the runtime's only worker would stop a timer on the runtime too.
fn watchdog(limit: Duration) -> Arc<AtomicBool> {
    let done = Arc::new(AtomicBool::new(false));
    let flag = done.clone();
    std::thread::spawn(move || {
        std::thread::sleep(limit);
        if !flag.load(Ordering::SeqCst) {
            let at = STEP
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            eprintln!("the blocking test stalled for {limit:?} in step: {at}");
            std::process::abort();
        }
    });
    done
}

fn no_route_stops_the_server(run_as: Option<agents::RunAs>) {
    let finished = watchdog(Duration::from_secs(600));
    let panics = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = panics.clone();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if info.to_string().contains("ran on an async task") {
            seen.fetch_add(1, Ordering::SeqCst);
        }
        previous(info);
    }));
    let cases: Vec<_> = ROUTES
        .iter()
        .flat_map(|route| {
            let is_provider =
                route.path.contains("{id}") && route.path.starts_with("/api/providers/");
            let ids: &[&str] = if is_provider { &PROVIDERS } else { &[""] };
            ids.iter().map(move |&provider| (route, provider))
        })
        .collect();
    let mut stalled = Vec::new();
    // A blocked handler must have its own one-worker runtime. Independent worlds
    // can overlap their probe and pipe hold without changing either timing.
    for batch in cases.chunks(24) {
        step(
            batch
                .iter()
                .map(|(route, provider)| format!("{} {} {provider}", route.verb.name(), route.path))
                .collect::<Vec<_>>()
                .join(", "),
        );
        let blocked = std::thread::scope(|scope| {
            let workers: Vec<_> = batch
                .iter()
                .map(|&(route, provider)| {
                    scope.spawn(move || {
                        tokio::runtime::Builder::new_multi_thread()
                            .worker_threads(1)
                            .enable_all()
                            .build()
                            .unwrap()
                            .block_on(check_route(route, provider, run_as))
                    })
                })
                .collect();
            workers
                .into_iter()
                .filter_map(|worker| worker.join().unwrap())
                .collect::<Vec<_>>()
        });
        stalled.extend(blocked);
    }
    finished.store(true, Ordering::SeqCst);
    assert!(
        cases.len() >= ROUTES.len(),
        "{} calls for {} rows",
        cases.len(),
        ROUTES.len()
    );
    assert!(
        stalled.is_empty(),
        "these stopped the only worker: {stalled:#?}"
    );
    assert_eq!(
        panics.load(Ordering::SeqCst),
        0,
        "a handler called the file API on an async task"
    );
}

async fn check_route(
    route: &builder::routes::Route,
    provider: &str,
    run_as: Option<agents::RunAs>,
) -> Option<String> {
    let mut w = tokio::time::timeout(Duration::from_secs(120), world_as(run_as))
        .await
        .unwrap_or_else(|_| {
            panic!(
                "building the world for {} {} took over 120 s",
                route.verb.name(),
                route.path
            )
        });
    let data = w.env.dir.path().join("data");
    assert!(w.env.core.store.root().starts_with(&data));
    let mut files = Vec::new();
    data_files(&data, &mut files);
    data_files(&w.env.dir.path().join("image"), &mut files);
    assert!(
        files
            .iter()
            .any(|f| f.to_string_lossy().contains("repo.git")),
        "the world has no repository to block"
    );
    files.sort_unstable();
    files.dedup();
    for file in &files {
        let _ = std::fs::remove_file(file);
        rustix::fs::mkfifoat(
            rustix::fs::CWD,
            file,
            rustix::fs::Mode::from_raw_mode(0o666),
        )
        .unwrap();
    }
    // The person the row is for.
    let person = if route.access == Access::Admin {
        Person::Admin
    } else {
        Person::Owner
    };
    become_person(&mut w.env, person);
    let path = fill_for(route, &w.app, &w.build, provider);
    let body = (route.verb != builder::routes::Verb::Get).then(|| body_for(route, &w));
    // A watchdog frees the pipes after a while, so a server that is stopped for good by
    // the row still lets the test finish; a health check answered after that is a stall.
    let files = Arc::new(files);
    let freed = Arc::new(AtomicBool::new(false));
    {
        let (files, freed) = (files.clone(), freed.clone());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1500));
            if !freed.swap(true, Ordering::SeqCst) {
                release_all(&files);
            }
        });
    }
    let slow = tokio::time::timeout(
        Duration::from_millis(700),
        w.env.send(method(route.verb), &path, body),
    );
    let health = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let answered =
            match tokio::time::timeout(Duration::from_secs(20), w.env.get("/api/health")).await {
                Ok((status, _)) => status == StatusCode::OK && !freed.load(Ordering::SeqCst),
                Err(_) => false,
            };
        // The probe records liveness while the pipes are still blocked. Once it
        // has answered, release the waiting worker without waiting for the client timeout.
        if !freed.swap(true, Ordering::SeqCst) {
            release_all(&files);
        }
        answered
    };
    let (_, answered) = tokio::join!(slow, health);

    (!answered).then(|| format!("{} {path} as {person:?}", route.verb.name()))
}

/// The release must free a reader whichever way it meets the swap. `old_order` is the release as
/// it was (the writer closed before the name is replaced), kept as the control: a reader that
/// opens the pipe in that gap blocks for good.
fn reader_is_freed(old_order: bool, at_gap: bool) -> bool {
    let dir = tempfile::tempdir().expect("temp dir");
    let pipe = dir.path().join("p");
    assert!(
        Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let spawn_reader = |pipe: std::path::PathBuf, tx: std::sync::mpsc::Sender<()>| {
        std::thread::spawn(move || {
            let _ = std::fs::read(&pipe);
            let _ = tx.send(());
        })
    };
    let paths = vec![pipe.clone()];
    if old_order {
        drop(
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&pipe),
        );
        // The gap: the writer is closed and the name is still the pipe.
        spawn_reader(pipe.clone(), tx);
        std::thread::sleep(Duration::from_millis(200));
        let _ = std::fs::remove_file(&pipe);
        let _ = std::fs::write(&pipe, "");
    } else if at_gap {
        let reader = std::cell::RefCell::new(Some(tx));
        release_steps(
            &paths,
            || {
                if let Some(tx) = reader.borrow_mut().take() {
                    spawn_reader(pipe.clone(), tx);
                    std::thread::sleep(Duration::from_millis(100));
                }
            },
            || {},
        );
    } else {
        spawn_reader(pipe.clone(), tx);
        std::thread::sleep(Duration::from_millis(100));
        release_all(&paths);
    }
    rx.recv_timeout(Duration::from_secs(3)).is_ok()
}

#[test]
fn a_released_pipe_frees_a_reader_that_opens_before_during_or_after_the_swap() {
    assert!(reader_is_freed(false, false), "a reader already blocked");
    assert!(
        reader_is_freed(false, true),
        "a reader opening before the swap"
    );
}

#[test]
fn the_old_release_left_a_reader_blocked_in_its_gap() {
    assert!(
        !reader_is_freed(true, false),
        "the control: the old order must leave the reader stuck"
    );
}
