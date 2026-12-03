//! The scripted agent and the scripts shipped with the crate: each is driven through the same
//! session trait the real runners use, and the apps it writes are put through the static
//! checks.
#![allow(clippy::disallowed_methods)]

mod common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use agents::{
    AgentEvent, AgentSession, AppInfo, CheckOutcome, CheckRunner, Library, Phase, RunContext,
    RunSpec, Script, ScriptSession, Shared, Tools, TurnStatus, script_enabled,
};
use async_trait::async_trait;
use checks::{Bundle, Input, Snapshot};
use common::{Dirs, MiniHome, until_turn_end};

fn script_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("scripts")
        .join(format!("{name}.json"))
}

fn checks_fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../checks/tests/fixtures")
}

/// The builder's static checks over the workspace, as the build loop will run them.
fn static_checks(workspace: &Path) -> checks::Report {
    let snapshot: Snapshot =
        serde_json::from_slice(&std::fs::read(checks_fixtures().join("snapshot.json")).unwrap())
            .unwrap();
    let icons: BTreeSet<String> = serde_json::from_slice::<
        std::collections::BTreeMap<String, serde_json::Value>,
    >(
        &std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/icons/icons.json"))
            .unwrap(),
    )
    .unwrap()
    .into_keys()
    .collect();
    let bundle = Bundle::read_dir(workspace).unwrap();
    checks::run(&Input {
        bundle: &bundle,
        snapshot: &snapshot,
        icons: &icons,
    })
}

struct StaticChecks;

#[async_trait]
impl CheckRunner for StaticChecks {
    async fn run(&self, workspace: Arc<dyn rootfs::Dir>) -> Result<CheckOutcome, String> {
        let report = static_checks(workspace.path());
        Ok(match report.model_text() {
            None => CheckOutcome {
                passed: true,
                output: "All checks passed.".into(),
            },
            Some(text) => CheckOutcome {
                passed: false,
                output: text,
            },
        })
    }
}

fn tools(dirs: &Dirs, phase: Phase) -> Tools {
    let ctx = RunContext::new(RunSpec {
        tree: common::tree_of(&dirs.workspace),
        phase,
        app: AppInfo {
            app_id: "calculator".into(),
            ..AppInfo::default()
        },
        checks: Some(Arc::new(StaticChecks)),
    });
    Tools::new(
        Arc::new(Shared {
            ha: Arc::new(MiniHome),
            library: Library::empty(),
        }),
        ctx,
    )
}

async fn plan_turn(name: &str, dirs: &Dirs) -> Vec<AgentEvent> {
    let script = Script::load(&script_path(name)).unwrap();
    let mut session = ScriptSession::start(script, tools(dirs, Phase::Plan), true).unwrap();
    session.send_round("A calculator.").await.unwrap();
    let events = until_turn_end(&mut session).await;
    session.close().await;
    events
}

/// A fresh build session, as the build loop starts after the plan is confirmed.
fn build_session(name: &str, dirs: &Dirs) -> (ScriptSession, Tools) {
    let script = Script::load(&script_path(name)).unwrap();
    let tools = tools(dirs, Phase::Build);
    (
        ScriptSession::start(script, tools.clone(), true).unwrap(),
        tools,
    )
}

#[tokio::test]
async fn it_runs_only_when_enabled() {
    let dirs = Dirs::new();
    let script = Script::load(&script_path("calculator-one-round")).unwrap();
    let error = ScriptSession::start(script, tools(&dirs, Phase::Plan), false)
        .err()
        .expect("off");
    assert!(error.to_string().contains("AB_ALLOW_SCRIPT_AGENT"));
    assert!(script_enabled(true));
    if std::env::var("AB_ALLOW_SCRIPT_AGENT").is_err() {
        assert!(!script_enabled(false));
    }
}

#[tokio::test]
async fn the_sample_is_built_in_one_round() {
    let dirs = Dirs::new();
    let plan = plan_turn("calculator-one-round", &dirs).await;
    assert!(matches!(plan[0], AgentEvent::Started { .. }));
    assert!(
        plan.iter().any(
            |e| matches!(e, AgentEvent::PlanProposed { plan, .. } if plan.entities.is_empty())
        )
    );
    assert!(plan.iter().any(
        |e| matches!(e, AgentEvent::ToolUse { name, .. } if name == "mcp__builder__library_search")
    ));
    assert!(
        std::fs::read_dir(&dirs.workspace).unwrap().next().is_none(),
        "the plan turn writes nothing"
    );

    let (mut session, _) = build_session("calculator-one-round", &dirs);
    session.send_round("confirmed plan").await.unwrap();
    let events = until_turn_end(&mut session).await;
    let writes = events
        .iter()
        .filter(|e| matches!(e, AgentEvent::Write { allowed: true, .. }))
        .count();
    assert_eq!(writes, 4, "{events:?}");
    let AgentEvent::TurnEnded(end) = events.last().unwrap() else {
        panic!()
    };
    assert_eq!(end.status, TurnStatus::Completed);
    assert!(end.text.contains("Built a calculator"));
    let report = static_checks(&dirs.workspace);
    assert!(
        report.passed(),
        "{}",
        report.model_text().unwrap_or_default()
    );
    session.close().await;
}

#[tokio::test]
async fn a_failed_check_in_round_one_is_fixed_in_round_two() {
    let dirs = Dirs::new();
    plan_turn("calculator-fix-in-round-2", &dirs).await;
    let (mut session, _) = build_session("calculator-fix-in-round-2", &dirs);

    session.send_round("confirmed plan").await.unwrap();
    until_turn_end(&mut session).await;
    let report = static_checks(&dirs.workspace);
    assert!(!report.passed());
    let text = report.model_text().unwrap();
    assert!(
        text.contains("check js: fail") && text.contains("main.js") && text.contains("no-network"),
        "{text}"
    );

    session.send_round(&text).await.unwrap();
    let events = until_turn_end(&mut session).await;
    assert!(events.iter().any(|e| matches!(e, AgentEvent::ToolResult { is_error: false, summary, .. } if summary.contains("ha.ready") || summary.contains("fetch"))));
    let report = static_checks(&dirs.workspace);
    assert!(
        report.passed(),
        "{}",
        report.model_text().unwrap_or_default()
    );

    // A third round has nothing left in the script: the turn ends, nothing changes.
    session.send_round("again").await.unwrap();
    let events = until_turn_end(&mut session).await;
    assert!(
        events
            .iter()
            .all(|e| !matches!(e, AgentEvent::Write { .. }))
    );
    session.close().await;
}

#[tokio::test]
async fn the_decline_script_builds_nothing() {
    let dirs = Dirs::new();
    let plan = plan_turn("decline-game-server", &dirs).await;
    let declined = plan.iter().find_map(|e| match e {
        AgentEvent::Declined { reason } => Some(reason.clone()),
        _ => None,
    });
    assert!(declined.unwrap().contains("add-on"));
    assert!(
        !plan
            .iter()
            .any(|e| matches!(e, AgentEvent::PlanProposed { .. }))
    );
    assert!(std::fs::read_dir(&dirs.workspace).unwrap().next().is_none());
}

#[tokio::test]
async fn writes_go_through_the_write_approval() {
    let dirs = Dirs::new();
    let script: Script = serde_json::from_value(serde_json::json!({
        "rounds": [{"steps": [
            {"write": {"path": "../escape.js", "content": "x"}},
            {"write": {"path": ".build/page.html", "content": "x"}},
            {"write": {"path": "ok.js", "content": "x"}}
        ]}]
    }))
    .unwrap();
    let mut session = ScriptSession::start(script, tools(&dirs, Phase::Build), true).unwrap();
    session.send_round("go").await.unwrap();
    let events = until_turn_end(&mut session).await;
    let verdicts: Vec<bool> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Write { allowed, .. } => Some(*allowed),
            _ => None,
        })
        .collect();
    assert_eq!(verdicts, [false, false, true]);
    assert!(dirs.workspace.join("ok.js").exists());
    assert!(!dirs.tmp.path().join("escape.js").exists());
    session.close().await;
}

#[tokio::test]
async fn its_run_checks_step_reads_the_real_check_output() {
    let dirs = Dirs::new();
    std::fs::write(dirs.workspace.join("index.html"), "<p>no manifest</p>").unwrap();
    let script: Script = serde_json::from_value(serde_json::json!({
        "rounds": [{"steps": [{"tool": "run_checks"}]}]
    }))
    .unwrap();
    let mut session = ScriptSession::start(script, tools(&dirs, Phase::Build), true).unwrap();
    session.send_round("go").await.unwrap();
    let events = until_turn_end(&mut session).await;
    assert!(
        events.iter().any(
            |e| matches!(e, AgentEvent::ToolResult { summary, .. } if summary.contains("fail"))
        ),
        "{events:?}"
    );
    session.close().await;
}
