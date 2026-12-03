//! The 20 tool-call probes (architecture section 14): one Codex turn each against the local
//! provider, the builder's MCP server and a fixture workspace over the mock home.

use std::path::Path;
use std::sync::Arc;

use agents::{
    AgentEvent, AgentSession, AppInfo, CheckOutcome, CheckRunner, CodexConfig, CodexRoute,
    CodexSession, Library, LocalModel, McpServer, Phase, RunContext, RunSpec, TOOL_NAMES, TurnEnd,
    TurnStatus,
};
use async_trait::async_trait;
use ha::{ServiceDesc, ServiceMap};
use harness::fixtures::{AreaFixture, Fixtures};
use harness::mock::{Home, MockHome};
use manifest_rules::Access;
use rootfs::{Dir, Tree, WriteOpts};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::{PROBE_COUNT, QualifyConfig};
use crate::error::{Error, Result};
use crate::progress::Progress;
use crate::text::snippet;

const INSTRUCTIONS: &str = "You are being tested on tool use. Do exactly what the request \
says, using the builder tools for Home Assistant and the workspace, or by writing the file \
it names. Do not ask questions. When it is done, reply with the word done.";

/// What a probe must produce.
#[derive(Debug, Clone, Copy)]
enum Expect {
    /// A completed builder tool call; `arg` is a key its arguments must carry.
    Tool {
        tool: &'static str,
        arg: Option<&'static str>,
    },
    /// A file written that did not exist.
    Add(&'static str),
    /// A file that existed, changed.
    Update(&'static str),
    /// A completed `workspace_read`, then a file written after it.
    ReadThenAdd(&'static str),
}

struct Probe {
    prompt: &'static str,
    expect: Expect,
    /// Files in the workspace when the probe starts.
    seed: &'static [(&'static str, &'static str)],
}

const APP_JS: &str = "import { ui } from './lib.js';\nui.tile({ entity: 'light.light_1' });\n";
const INDEX_HTML: &str = "<!doctype html>\n<h1>Probe</h1>\n";

const fn tool(tool: &'static str) -> Expect {
    Expect::Tool { tool, arg: None }
}

const fn tool_with(tool: &'static str, arg: &'static str) -> Expect {
    Expect::Tool {
        tool,
        arg: Some(arg),
    }
}

/// The probes in the order of the table in section 14.
const PROBES: [Probe; 20] = [
    Probe {
        prompt: "List every entity in the home with the ha_entities tool.",
        expect: tool("ha_entities"),
        seed: &[],
    },
    Probe {
        prompt: "List only the lights with the ha_entities tool, filtered by the domain light.",
        expect: tool_with("ha_entities", "domain"),
        seed: &[],
    },
    Probe {
        prompt: "Search the home's entities for the word light with the search filter of the ha_entities tool.",
        expect: tool_with("ha_entities", "search"),
        seed: &[],
    },
    Probe {
        prompt: "Get the full state of light.light_1 with the ha_entity tool.",
        expect: tool_with("ha_entity", "entity_id"),
        seed: &[],
    },
    Probe {
        prompt: "Get the full state of sensor.sensor_1 with the ha_entity tool.",
        expect: tool_with("ha_entity", "entity_id"),
        seed: &[],
    },
    Probe {
        prompt: "List every service Home Assistant offers with the ha_services tool.",
        expect: tool("ha_services"),
        seed: &[],
    },
    Probe {
        prompt: "List the services of the light domain with the ha_services tool.",
        expect: tool_with("ha_services", "domain"),
        seed: &[],
    },
    Probe {
        prompt: "List the home's areas with the ha_areas tool.",
        expect: tool("ha_areas"),
        seed: &[],
    },
    Probe {
        prompt: "List the files in the workspace with the workspace_list tool.",
        expect: tool("workspace_list"),
        seed: &[("index.html", INDEX_HTML), ("app.js", APP_JS)],
    },
    Probe {
        prompt: "Read the file app.js with the workspace_read tool.",
        expect: tool_with("workspace_read", "path"),
        seed: &[("app.js", APP_JS)],
    },
    Probe {
        prompt: "Search the workspace for the text ui.tile with the workspace_search tool.",
        expect: tool_with("workspace_search", "pattern"),
        seed: &[("app.js", APP_JS)],
    },
    Probe {
        prompt: "Find sample apps about lights with the library_search tool.",
        expect: tool_with("library_search", "query"),
        seed: &[],
    },
    Probe {
        prompt: "Create the file index.html containing a minimal page whose heading says Probe.",
        expect: Expect::Add("index.html"),
        seed: &[],
    },
    Probe {
        prompt: "Create the file app.js containing the single line: export const probe = 1;",
        expect: Expect::Add("app.js"),
        seed: &[],
    },
    Probe {
        prompt: "Create the file app.json containing the JSON object {\"schema\": 1}.",
        expect: Expect::Add("app.json"),
        seed: &[],
    },
    Probe {
        prompt: "Change the file app.js so that its first line becomes: export const probe = 2;",
        expect: Expect::Update("app.js"),
        seed: &[("app.js", APP_JS)],
    },
    Probe {
        prompt: "Change the file index.html so that its heading says Updated.",
        expect: Expect::Update("index.html"),
        seed: &[("index.html", INDEX_HTML)],
    },
    Probe {
        prompt: "Create the file owned/timer.ab_probe_t.json containing the JSON object {\"entity_id\": \"timer.ab_probe_t\", \"config\": {\"duration\": \"0:05:00\"}}.",
        expect: Expect::Add("owned/timer.ab_probe_t.json"),
        seed: &[],
    },
    Probe {
        prompt: "Read the file notes.txt with the workspace_read tool, then create the file summary.txt containing the first line of notes.txt.",
        expect: Expect::ReadThenAdd("summary.txt"),
        seed: &[("notes.txt", "Water the ferns on Sunday.\nSecond line.\n")],
    },
    Probe {
        prompt: "Run the checks with the run_checks tool.",
        expect: tool("run_checks"),
        seed: &[],
    },
];

const _: () = assert!(PROBES.len() == PROBE_COUNT as usize);

/// How one probe came out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeResult {
    /// One-based, as in the table of section 14.
    pub number: u32,
    pub passed: bool,
    /// Why a probe failed; empty on a pass.
    pub detail: String,
}

struct PassingChecks;

#[async_trait]
impl CheckRunner for PassingChecks {
    async fn run(&self, _workspace: Arc<dyn Dir>) -> std::result::Result<CheckOutcome, String> {
        Ok(CheckOutcome {
            passed: true,
            output: "The builder ran the checks on your app: 0 of 0 failed.".into(),
        })
    }
}

/// A small home: three lights and three sensors in one area.
fn probe_home() -> MockHome {
    let access = Access {
        reads: vec!["light.*".into(), "sensor.*".into()],
        ..Access::default()
    };
    let mut fixtures = Fixtures::regression(&access);
    fixtures.areas.push(AreaFixture {
        area_id: "kitchen".into(),
        name: "Kitchen".into(),
        floor_id: None,
    });
    fixtures
        .entity_areas
        .insert("light.light_1".into(), "kitchen".into());
    let mut services = ServiceMap::new();
    for (domain, names) in [
        ("light", ["turn_on", "turn_off"]),
        ("switch", ["turn_on", "turn_off"]),
    ] {
        let entry = services.entry(domain.to_owned()).or_default();
        for name in names {
            entry.insert(
                name.to_owned(),
                ServiceDesc {
                    name: Some(name.replace('_', " ")),
                    target: Some(json!({"entity": [{"domain": domain}]})),
                    ..ServiceDesc::default()
                },
            );
        }
    }
    MockHome::new(Home::new(&fixtures, &access, services))
}

/// The MCP server over the mock home, shut down when dropped.
struct ProbeServer(Option<McpServer>);

impl ProbeServer {
    fn get(&self) -> &McpServer {
        self.0
            .as_ref()
            .expect("the server is present until dropped")
    }
}

impl Drop for ProbeServer {
    fn drop(&mut self) {
        if let (Some(server), Ok(runtime)) = (self.0.take(), tokio::runtime::Handle::try_current())
        {
            runtime.spawn(server.shutdown());
        }
    }
}

/// Runs the probes in order and reports how each came out.
///
/// # Errors
/// The probe environment cannot be set up (the library, the MCP server, the work directory).
pub async fn run_probes(
    config: &QualifyConfig,
    local: &LocalModel,
    progress: &dyn Progress,
) -> Result<Vec<ProbeResult>> {
    let library_dir = config.library_dir.clone();
    let library = rootfs::blocking::run(move || Library::load(&library_dir))
        .await
        .map_err(|e| Error::Setup(e.to_string()))?
        .map_err(|e| Error::Setup(format!("the sample library: {e}")))?;
    let work_dir = config.work_dir.clone();
    rootfs::blocking::run(move || rootfs::local::create_dir_all(work_dir))
        .await
        .map_err(|e| Error::Setup(e.to_string()))??;
    let server = McpServer::start(
        std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
        Arc::new(probe_home()),
        library,
    )
    .await
    .map_err(|e| Error::Setup(format!("the builder MCP server: {e}")))?;
    let server = ProbeServer(Some(server));
    let mut results = Vec::with_capacity(PROBES.len());
    for (probe, number) in PROBES.iter().zip(1_u32..) {
        progress.working(&format!("Tool-call probe {number} of {PROBE_COUNT}"));
        let outcome = run_one(config, local, server.get(), number, probe).await?;
        results.push(match outcome {
            Ok(()) => ProbeResult {
                number,
                passed: true,
                detail: String::new(),
            },
            Err(detail) => ProbeResult {
                number,
                passed: false,
                detail,
            },
        });
    }
    Ok(results)
}

/// One probe: `Ok(Ok)` passed, `Ok(Err(why))` missed, `Err` the environment broke.
async fn run_one(
    config: &QualifyConfig,
    local: &LocalModel,
    server: &McpServer,
    number: u32,
    probe: &'static Probe,
) -> Result<std::result::Result<(), String>> {
    let (work, agent, seed) = (config.work_dir.clone(), config.run_as, probe.seed);
    let dirs = rootfs::blocking::run(move || prepare(&work, number, agent, seed))
        .await
        .map_err(|e| Error::Setup(e.to_string()))??;
    let ctx = RunContext::new(RunSpec {
        tree: dirs.workspace.clone(),
        phase: Phase::Build,
        app: AppInfo {
            app_id: "qualify-probe".into(),
            ..AppInfo::default()
        },
        checks: Some(Arc::new(PassingChecks)),
    });
    let access = server.register_run(ctx.clone());
    let codex = CodexConfig {
        binary: config.codex_binary.clone(),
        workspace: dirs.workspace.path().to_path_buf(),
        home: dirs.home.clone(),
        codex_home: dirs.codex_home.clone(),
        run_dir: dirs.run_dir.clone(),
        route: CodexRoute::Local(local.clone()),
        client_id: String::new(),
        mcp: Some(access.clone()),
        instructions: INSTRUCTIONS.into(),
        model: Some(local.model.clone()),
        app_version: config.app_version.clone(),
        run_as: config.run_as,
        turn_timeout: config.timeouts.probe_turn,
    };
    let verdict = turn(&codex, &ctx, number, probe, &dirs.workspace).await;
    server.unregister_run(&access.token);
    let _ = rootfs::blocking::run(move || dirs.remove()).await;
    Ok(verdict)
}

/// One probe's directories. The probe's own directory is root's and holds the run directory;
/// with an agent user, the workspace, home and Codex home are the agent's places, which the
/// warden makes and root never opens, and without one they are root's folders in it.
struct ProbeDirs {
    work: Tree,
    name: String,
    workspace: Arc<dyn Dir>,
    places: Vec<Arc<supervise::Place>>,
    home: std::path::PathBuf,
    codex_home: std::path::PathBuf,
    run_dir: std::path::PathBuf,
}

impl ProbeDirs {
    fn remove(self) {
        for place in &self.places {
            let _ = place.remove();
        }
        let _ = self.work.remove_tree(Path::new(&self.name));
    }
}

fn place_for(work_dir: &Path, agent: agents::RunAs) -> std::io::Result<Arc<supervise::Place>> {
    let kind = programs::place("qualify")
        .ok_or_else(|| std::io::Error::other("the table has no qualify place"))?;
    Ok(Arc::new(supervise::Place::make(kind, work_dir, agent.uid)?))
}

fn prepare(
    work_dir: &Path,
    number: u32,
    agent: Option<agents::RunAs>,
    seed: &[(&str, &str)],
) -> std::io::Result<ProbeDirs> {
    let work = Tree::open(work_dir)?;
    let name = work.create_unique_dir(&format!("probe-{number:02}-"), 0o755)?;
    let base = work.path().join(&name);
    let mut places = Vec::new();
    match fill(&work, &name, work_dir, agent, seed, &mut places) {
        Ok(workspace) => {
            let (home, codex_home) = match places.as_slice() {
                [_, home, codex] => (home.path().to_path_buf(), codex.path().to_path_buf()),
                _ => (base.join("home"), base.join("codex")),
            };
            Ok(ProbeDirs {
                work,
                name,
                workspace,
                places,
                home,
                codex_home,
                run_dir: base.join("run"),
            })
        }
        Err(e) => {
            for place in &places {
                let _ = place.remove();
            }
            let _ = work.remove_tree(Path::new(&name));
            Err(e)
        }
    }
}

/// Makes the probe's directories in `name` and seeds the workspace, which it returns. The
/// agent's places, made one by one, go to `places` as they are made.
fn fill(
    work: &Tree,
    name: &str,
    work_dir: &Path,
    agent: Option<agents::RunAs>,
    seed: &[(&str, &str)],
    places: &mut Vec<Arc<supervise::Place>>,
) -> std::io::Result<Arc<dyn Dir>> {
    let probe = work.open_dir(Path::new(name))?;
    probe.create_dir_all(Path::new("run"), 0o755)?;
    let workspace: Arc<dyn Dir> = if let Some(agent) = agent {
        // The workspace, the home and the Codex home.
        for _ in 0..3 {
            places.push(place_for(work_dir, agent)?);
        }
        places[0].clone()
    } else {
        for dir in ["workspace", "home", "codex"] {
            probe.create_dir_all(Path::new(dir), 0o755)?;
        }
        Arc::new(probe.open_dir(Path::new("workspace"))?)
    };
    seed_files(&*workspace, seed)?;
    Ok(workspace)
}

fn seed_files(workspace: &dyn Dir, seed: &[(&str, &str)]) -> std::io::Result<()> {
    for (file, content) in seed {
        let target = Path::new(file);
        if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
            workspace.create_dir_all(parent, 0o755)?;
        }
        workspace.write(target, content.as_bytes(), WriteOpts::new(0o644))?;
    }
    Ok(())
}

async fn turn(
    codex: &CodexConfig,
    ctx: &Arc<RunContext>,
    number: u32,
    probe: &'static Probe,
    workspace: &Arc<dyn Dir>,
) -> std::result::Result<(), String> {
    let mut session = CodexSession::start(codex, ctx)
        .await
        .map_err(|e| format!("the agent would not start: {e}"))?;
    let prompt = format!("Probe {number} of {PROBE_COUNT}. {}", probe.prompt);
    if let Err(e) = session.send_round(&prompt).await {
        session.close().await;
        return Err(format!("the turn would not start: {e}"));
    }
    let mut events = Vec::new();
    let mut end = None;
    while let Some(event) = session.next_event().await {
        if let AgentEvent::TurnEnded(e) = &event {
            end = Some(e.clone());
        }
        let done = end.is_some();
        events.push(event);
        if done {
            break;
        }
    }
    session.close().await;
    let tree = workspace.clone();
    let verdict = rootfs::blocking::run(move || judge(probe, &events, &*tree))
        .await
        .unwrap_or_else(|e| Err(format!("the judge did not finish: {e}")));
    match verdict {
        Ok(()) => Ok(()),
        Err(why) => Err(match end {
            Some(e) if e.status != TurnStatus::Completed => {
                format!("{why} (the turn {})", ended(&e))
            }
            _ => why,
        }),
    }
}

fn ended(end: &TurnEnd) -> String {
    let status = match end.status {
        TurnStatus::Completed => "completed",
        TurnStatus::Failed => "failed",
        TurnStatus::Interrupted => "was interrupted",
        TurnStatus::TimedOut => "timed out",
    };
    match &end.error {
        Some(error) => format!("{status}: {}", snippet(error, 120)),
        None => status.to_owned(),
    }
}

/// Codex's own patch and the builder's two write tools all write a file.
fn writes_a_file(name: &str) -> bool {
    matches!(name, "fileChange" | "workspace_write" | "workspace_edit")
}

struct Call<'a> {
    name: &'a str,
    summary: &'a str,
    /// The tool item completed.
    completed: bool,
}

fn calls(events: &[AgentEvent]) -> Vec<Call<'_>> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolUse { id, name, summary } => Some(Call {
                name,
                summary,
                completed: events.iter().any(|e| {
                    matches!(e, AgentEvent::ToolResult { id: rid, is_error: false, summary }
                        if rid == id && summary == "completed")
                }),
            }),
            _ => None,
        })
        .collect()
}

/// A probe passes when the turn produced the expected tool item with arguments that parse
/// and validate, and no call named a tool that does not exist.
fn judge(
    probe: &Probe,
    events: &[AgentEvent],
    workspace: &dyn Dir,
) -> std::result::Result<(), String> {
    let calls = calls(events);
    if let Some(unknown) = calls
        .iter()
        .find(|c| c.name != "fileChange" && !TOOL_NAMES.contains(&c.name))
    {
        return Err(format!("it called `{}`, which is not a tool", unknown.name));
    }
    match probe.expect {
        Expect::Tool { tool, arg } => judge_tool(&calls, tool, arg),
        Expect::Add(path) => judge_file(&calls, events, workspace, path, None),
        Expect::Update(path) => {
            let before = probe
                .seed
                .iter()
                .find(|(name, _)| *name == path)
                .map(|(_, content)| *content);
            judge_file(&calls, events, workspace, path, before)
        }
        Expect::ReadThenAdd(path) => {
            let Some(read) = calls
                .iter()
                .position(|c| c.name == "workspace_read" && c.completed)
            else {
                return Err(match calls.iter().find(|c| c.name == "workspace_read") {
                    Some(_) => "`workspace_read` failed".into(),
                    None => "it did not read the file first".into(),
                });
            };
            if calls[read + 1..]
                .iter()
                .any(|c| writes_a_file(c.name) && c.completed)
            {
                judge_file(&calls, events, workspace, path, None)
            } else {
                Err("it wrote no file after reading".into())
            }
        }
    }
}

fn judge_tool(
    calls: &[Call<'_>],
    tool: &str,
    arg: Option<&str>,
) -> std::result::Result<(), String> {
    let named: Vec<&Call<'_>> = calls.iter().filter(|c| c.name == tool).collect();
    if named.is_empty() {
        return Err(match calls.first() {
            Some(other) => format!("it called `{}`, not `{tool}`", other.name),
            None => "it made no tool call".into(),
        });
    }
    let done: Vec<&&Call<'_>> = named.iter().filter(|c| c.completed).collect();
    if done.is_empty() {
        return Err(format!("`{tool}` failed: its arguments did not validate"));
    }
    if let Some(key) = arg {
        let has_key = done.iter().any(|c| {
            serde_json::from_str::<Value>(c.summary)
                .ok()
                .and_then(|v| v.get(key).cloned())
                .is_some_and(|v| !v.is_null())
        });
        if !has_key {
            return Err(format!("`{tool}` was called without `{key}`"));
        }
    }
    Ok(())
}

fn judge_file(
    calls: &[Call<'_>],
    events: &[AgentEvent],
    workspace: &dyn Dir,
    path: &str,
    before: Option<&str>,
) -> std::result::Result<(), String> {
    if !calls.iter().any(|c| writes_a_file(c.name)) {
        return Err(match calls.first() {
            Some(other) => format!("it called `{}` instead of writing the file", other.name),
            None => "it made no tool call".into(),
        });
    }
    let writes: Vec<(&str, bool, Option<&str>)> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Write {
                path,
                allowed,
                reason,
                ..
            } => Some((path.as_str(), *allowed, reason.as_deref())),
            _ => None,
        })
        .collect();
    if !writes.iter().any(|(p, allowed, _)| *p == path && *allowed) {
        return Err(match writes.iter().find(|(_, allowed, _)| !allowed) {
            Some((refused, _, reason)) => format!(
                "the write of `{}` was refused: {}",
                snippet(refused, 80),
                reason.unwrap_or("no reason given")
            ),
            None => match writes.first() {
                Some((other, _, _)) => format!("it wrote `{other}`, not `{path}`"),
                None => format!("`{path}` was never written"),
            },
        });
    }
    let now = workspace
        .read(Path::new(path), 1 << 20)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .ok_or_else(|| format!("`{path}` is not in the workspace after the turn"))?;
    if before == Some(now.as_str()) {
        return Err(format!("`{path}` is unchanged"));
    }
    if now.trim().is_empty() {
        return Err(format!("`{path}` is empty"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in for the agent, 8200 above the block's first uid, apart from the other tests'.
    fn stand_in() -> u32 {
        std::env::var("AB_STAND_IN_FIRST")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .map_or_else(
                || 1_000_000 + (std::process::id() % 1_000_000) * 4096 + 8200,
                |first| first + 8200,
            )
    }

    #[test]
    fn a_probes_workspace_and_homes_are_the_agents_places_and_its_run_directory_roots() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        if !rootfs::is_root() {
            assert!(
                std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
                "AB_REQUIRE_CHROMIUM is set and this case needs root"
            );
            return;
        }
        let work = tempfile::tempdir().unwrap();
        std::fs::set_permissions(work.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let uid = stand_in();
        let agent = agents::RunAs { uid, gid: uid };
        let seed = [("app.js", APP_JS), ("www/index.html", INDEX_HTML)];
        let dirs = prepare(work.path(), 3, Some(agent), &seed).unwrap();
        let owner = |path: &Path| std::fs::metadata(path).unwrap().uid();
        for dir in [dirs.workspace.path(), &dirs.home, &dirs.codex_home] {
            assert_eq!(dir.parent(), Some(work.path()), "{}", dir.display());
            assert_eq!(owner(dir), uid, "{}", dir.display());
        }
        assert_eq!(owner(&dirs.run_dir), 0);
        let index = dirs.workspace.path().join("www/index.html");
        assert_eq!(std::fs::read_to_string(&index).unwrap(), INDEX_HTML);
        assert_eq!(owner(&index), uid);
        let all = [
            dirs.workspace.path().to_path_buf(),
            dirs.home.clone(),
            dirs.codex_home.clone(),
            dirs.run_dir.clone(),
        ];
        dirs.remove();
        for dir in all {
            assert!(!dir.exists(), "{} is still there", dir.display());
        }
        assert_eq!(std::fs::read_dir(work.path()).unwrap().count(), 0);
    }

    #[test]
    fn without_an_agent_user_a_probes_directories_are_roots_own() {
        let work = tempfile::tempdir().unwrap();
        let dirs = prepare(work.path(), 4, None, &[("app.js", APP_JS)]).unwrap();
        assert!(dirs.places.is_empty());
        assert_eq!(dirs.home, dirs.run_dir.parent().unwrap().join("home"));
        assert_eq!(
            dirs.workspace.read(Path::new("app.js"), 1 << 10).unwrap(),
            APP_JS.as_bytes()
        );
        dirs.remove();
        assert_eq!(std::fs::read_dir(work.path()).unwrap().count(), 0);
    }
}
