//! The MCP server over HTTP: authentication, every tool of architecture section 11.
#![allow(clippy::disallowed_methods)]

mod common;

use std::sync::Arc;

use agents::{
    AgentEvent, AppInfo, CheckOutcome, CheckRunner, McpServer, OwnedEntry, PLAN_DENIAL, Phase,
    RunContext, RunSpec, TOOL_NAMES,
};
use async_trait::async_trait;
use common::mcp_lite::McpLite;
use common::{Dirs, MiniHome, mcp_server, run_context};
use serde_json::{Value, json};

struct Fixed(bool);

#[async_trait]
impl CheckRunner for Fixed {
    async fn run(&self, _workspace: Arc<dyn rootfs::Dir>) -> Result<CheckOutcome, String> {
        Ok(CheckOutcome {
            passed: self.0,
            output: if self.0 {
                "All checks passed.".into()
            } else {
                "check js: fail".into()
            },
        })
    }
}

/// A client wired to a fresh run; the blocking client runs off the async threads.
struct Harness {
    server: McpServer,
    ctx: Arc<RunContext>,
    url: String,
    token: String,
    events: tokio::sync::mpsc::UnboundedReceiver<AgentEvent>,
    dirs: Dirs,
}

async fn harness(phase: Phase) -> Harness {
    let dirs = Dirs::new();
    let server = mcp_server().await;
    let ctx = run_context(&dirs.workspace, phase);
    let events = ctx.take_events().unwrap();
    let access = server.register_run(ctx.clone());
    Harness {
        server,
        ctx,
        url: access.url,
        token: access.token,
        events,
        dirs,
    }
}

impl Harness {
    async fn call(&self, tool: &str, args: Value) -> (bool, String) {
        let (url, token, tool) = (self.url.clone(), self.token.clone(), tool.to_owned());
        tokio::task::spawn_blocking(move || {
            let mut client = McpLite::new(&url, &token);
            client.initialize().unwrap();
            client.call(&tool, &args).unwrap()
        })
        .await
        .unwrap()
    }

    async fn json(&self, tool: &str, args: Value) -> Value {
        let (is_error, text) = self.call(tool, args).await;
        assert!(!is_error, "{tool}: {text}");
        serde_json::from_str(&text).unwrap()
    }

    fn drain(&mut self) -> Vec<AgentEvent> {
        let mut out = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            out.push(event);
        }
        out
    }
}

#[tokio::test]
async fn a_request_without_the_run_token_is_refused() {
    let h = harness(Phase::Build).await;
    let (url, token) = (h.url.clone(), h.token.clone());
    let statuses = tokio::task::spawn_blocking(move || {
        let mut results = Vec::new();
        for bearer in ["", "wrong", &format!("{token}x")] {
            let mut client = McpLite::new(&url, bearer);
            results.push(client.initialize().unwrap_err());
        }
        results
    })
    .await
    .unwrap();
    for status in statuses {
        assert!(status.contains("401"), "{status}");
    }
    h.server.unregister_run(&h.token);
    let (url, token) = (h.url.clone(), h.token.clone());
    let after = tokio::task::spawn_blocking(move || McpLite::new(&url, &token).initialize())
        .await
        .unwrap();
    assert!(
        after.unwrap_err().contains("401"),
        "a finished run's token stops working"
    );
    h.server.shutdown().await;
}

#[tokio::test]
async fn lists_every_tool_with_the_documented_hints() {
    let h = harness(Phase::Build).await;
    let (url, token) = (h.url.clone(), h.token.clone());
    let tools = tokio::task::spawn_blocking(move || {
        let mut client = McpLite::new(&url, &token);
        client.initialize().unwrap();
        client.rpc("tools/list", &json!({})).unwrap()["tools"].clone()
    })
    .await
    .unwrap();
    let tools = tools.as_array().unwrap();
    let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort_unstable();
    let mut expected = TOOL_NAMES.to_vec();
    expected.sort_unstable();
    assert_eq!(names, expected);
    for tool in tools {
        let name = tool["name"].as_str().unwrap();
        let read_only = tool["annotations"]["readOnlyHint"].as_bool();
        let writes = matches!(
            name,
            "decline"
                | "propose_plan"
                | "approve_write"
                | "workspace_write"
                | "workspace_edit"
                | "workspace_remove"
        );
        assert_eq!(read_only, Some(!writes), "{name}");
    }
    h.server.shutdown().await;
}

#[tokio::test]
async fn reads_entities_with_clean_names_and_filters() {
    let h = harness(Phase::Build).await;
    let all = h.json("ha_entities", json!({})).await;
    let ids: Vec<&str> = all
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["entity_id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "camera.porch",
            "light.hall",
            "light.kitchen_ceiling",
            "sensor.washer_power"
        ],
        "disabled entities are left out"
    );

    let lights = h.json("ha_entities", json!({"domain": "light"})).await;
    assert_eq!(lights.as_array().unwrap().len(), 2);
    let kitchen = h.json("ha_entities", json!({"area": "Kitchen"})).await;
    assert_eq!(kitchen[0]["entity_id"], "light.kitchen_ceiling");
    assert_eq!(
        kitchen[0]["name"], "Ceiling",
        "the area name is dropped from the front"
    );
    assert_eq!(kitchen[0]["area"], "Kitchen");
    assert_eq!(kitchen[0]["device"], "Kitchen Ceiling");
    let washer = h.json("ha_entities", json!({"search": "WASHER"})).await;
    assert_eq!(washer[0]["unit"], "W");
    assert_eq!(washer[0]["device_class"], "power");
    assert_eq!(
        h.json("ha_entities", json!({"limit": 1}))
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    h.server.shutdown().await;
}

#[tokio::test]
async fn an_entity_comes_with_every_attribute_but_the_access_token() {
    let h = harness(Phase::Build).await;
    let washer = h
        .json("ha_entity", json!({"entity_id": "sensor.washer_power"}))
        .await;
    assert_eq!(washer["state"], "12.5");
    assert_eq!(
        washer["attributes"],
        json!({"friendly_name": "Washer power", "unit_of_measurement": "W", "device_class": "power", "wash_program": {"name": "cotton"}})
    );
    assert!(washer.get("withheld").is_none() && washer.get("withheld_unknown").is_none());
    assert_eq!(washer["last_changed"], "2026-01-01T00:00:00+00:00");
    let camera = h
        .json("ha_entity", json!({"entity_id": "camera.porch"}))
        .await;
    assert_eq!(
        camera["attributes"],
        json!({"friendly_name": "Porch", "entity_picture": "/api/camera_proxy/camera.porch"})
    );
    let (is_error, text) = h
        .call("ha_entity", json!({"entity_id": "light.nope"}))
        .await;
    assert!(is_error && text.contains("light.nope"));
    h.server.shutdown().await;
}

#[tokio::test]
async fn reads_areas_services_and_config() {
    let h = harness(Phase::Build).await;
    let areas = h.json("ha_areas", json!({})).await;
    assert_eq!(
        areas,
        json!([{"area_id": "kitchen", "name": "Kitchen", "floor_id": "ground"}])
    );
    let services = h.json("ha_services", json!({})).await;
    assert_eq!(
        services["light.turn_on"]["fields"]["brightness_pct"]["required"],
        false
    );
    assert_eq!(
        services["light.turn_on"]["target"]["entity_domains"],
        json!(["light"])
    );
    assert_eq!(services["weather.get_forecasts"]["response"], "only");
    assert_eq!(services["light.turn_on"]["response"], "none");
    let light_only = h.json("ha_services", json!({"domain": "light"})).await;
    assert_eq!(light_only.as_object().unwrap().len(), 1);
    let config = h.json("ha_config", json!({})).await;
    assert_eq!(config["version"], "2026.10.4");
    assert_eq!(config["time_zone"], "Europe/Berlin");
    assert_eq!(config["country"], "DE");
    h.server.shutdown().await;
}

#[tokio::test]
async fn reads_the_workspace_and_stays_inside_it() {
    let h = harness(Phase::Build).await;
    let ws = &h.dirs.workspace;
    std::fs::create_dir_all(ws.join("owned")).unwrap();
    std::fs::create_dir_all(ws.join(".build")).unwrap();
    std::fs::write(ws.join("index.html"), "<p>a</p>\n<p>b</p>\n<p>c</p>\n").unwrap();
    std::fs::write(ws.join("main.js"), "const a = 1;\nconst b = 2;\n").unwrap();
    std::fs::write(ws.join("owned/timer.x.json"), "{}").unwrap();
    std::fs::write(ws.join(".build/page.html"), "built").unwrap();
    std::fs::write(ws.parent().unwrap().join("secret.txt"), "no").unwrap();

    let list = h.json("workspace_list", json!({})).await;
    let paths: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    assert!(
        paths.contains(&"index.html")
            && paths.contains(&"owned")
            && paths.contains(&"owned/timer.x.json")
    );
    let owned = h.json("workspace_list", json!({"path": "owned"})).await;
    assert_eq!(owned.as_array().unwrap().len(), 1);

    let read = h
        .json(
            "workspace_read",
            json!({"path": "index.html", "offset": 1, "limit": 1}),
        )
        .await;
    assert_eq!(
        read,
        json!({"path": "index.html", "text": "<p>b</p>", "total_lines": 3})
    );

    let hits = h
        .json("workspace_search", json!({"pattern": "const \\w = 2"}))
        .await;
    assert_eq!(
        hits,
        json!([{"path": "main.js", "line": 2, "text": "const b = 2;"}])
    );
    let js_only = h
        .json(
            "workspace_search",
            json!({"pattern": "<p>|const", "glob": "*.js"}),
        )
        .await;
    assert_eq!(js_only.as_array().unwrap().len(), 2);
    let (bad, _) = h.call("workspace_search", json!({"pattern": "("})).await;
    assert!(bad);

    for path in [
        "../secret.txt",
        "/etc/passwd",
        "owned/../../secret.txt",
        "missing.js",
    ] {
        let (is_error, _) = h.call("workspace_read", json!({"path": path})).await;
        assert!(is_error, "{path}");
    }
    h.server.shutdown().await;
}

/// A small model fills a path and a content more reliably than a patch; both tools go through
/// the same write decision as the agent's own writes.
#[tokio::test]
async fn writes_and_edits_files_inside_the_rules() {
    let h = harness(Phase::Plan).await;
    let ws = h.dirs.workspace.clone();
    let (refused, why) = h
        .call(
            "workspace_write",
            json!({"path": "index.html", "content": "x"}),
        )
        .await;
    assert!(
        refused && !ws.join("index.html").exists(),
        "plan turn: {why}"
    );
    h.ctx.set_phase(Phase::Build);

    let wrote = h
        .json(
            "workspace_write",
            json!({"path": "owned/timer.ab_t_x.json", "content": "{\"a\": 1}\n{\"a\": 1}\n"}),
        )
        .await;
    assert_eq!(
        wrote,
        json!({"path": "owned/timer.ab_t_x.json", "bytes": 18})
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("owned/timer.ab_t_x.json")).unwrap(),
        "{\"a\": 1}\n{\"a\": 1}\n"
    );
    let (twice, why) = h
        .call(
            "workspace_edit",
            json!({"path": "owned/timer.ab_t_x.json", "old": "{\"a\": 1}", "new": "{}"}),
        )
        .await;
    assert!(twice && why.contains("appears 2 times"), "{why}");
    let (absent, why) = h
        .call(
            "workspace_edit",
            json!({"path": "owned/timer.ab_t_x.json", "old": "zzz", "new": "{}"}),
        )
        .await;
    assert!(absent && why.contains("is not in"), "{why}");
    h.json(
        "workspace_edit",
        json!({"path": "owned/timer.ab_t_x.json", "old": "{\"a\": 1}\n{", "new": "{"}),
    )
    .await;
    assert_eq!(
        std::fs::read_to_string(ws.join("owned/timer.ab_t_x.json")).unwrap(),
        "{\"a\": 1}\n"
    );

    for path in [
        "../secret.txt",
        "/etc/passwd",
        ".build/page.html",
        ".hidden.js",
        "Bad Name.js",
    ] {
        let (is_error, why) = h
            .call("workspace_write", json!({"path": path, "content": "x"}))
            .await;
        assert!(is_error, "{path}: {why}");
    }
    assert!(!ws.parent().unwrap().join("secret.txt").exists());
    assert!(!ws.join(".build").exists());
    h.server.shutdown().await;
}

/// Removing goes through the write decision as a delete, is recorded as a write event, and
/// removes one file: never a directory, a path outside, a link, or anything in the plan turn.
#[tokio::test]
async fn removes_one_file_inside_the_rules() {
    let mut h = harness(Phase::Plan).await;
    let ws = h.dirs.workspace.clone();
    std::fs::create_dir_all(ws.join("owned")).unwrap();
    std::fs::write(ws.join("owned/timer.ab_t_old.json"), "{}").unwrap();
    let (refused, why) = h
        .call(
            "workspace_remove",
            json!({"path": "owned/timer.ab_t_old.json"}),
        )
        .await;
    assert!(refused && why == PLAN_DENIAL, "plan turn: {why}");
    assert!(ws.join("owned/timer.ab_t_old.json").exists());
    h.ctx.set_phase(Phase::Build);
    h.drain();

    let removed = h
        .json(
            "workspace_remove",
            json!({"path": "owned/timer.ab_t_old.json"}),
        )
        .await;
    assert_eq!(
        removed,
        json!({"path": "owned/timer.ab_t_old.json", "removed": true})
    );
    assert!(!ws.join("owned/timer.ab_t_old.json").exists());
    assert!(ws.join("owned").is_dir());
    let writes: Vec<_> = h
        .drain()
        .into_iter()
        .filter_map(|e| match e {
            AgentEvent::Write {
                tool,
                path,
                allowed,
                ..
            } => Some((tool, path, allowed)),
            _ => None,
        })
        .collect();
    assert_eq!(
        writes,
        [(
            "workspace_remove".to_owned(),
            "owned/timer.ab_t_old.json".to_owned(),
            true
        )]
    );

    let outside = ws.parent().unwrap().join("secret.txt");
    std::fs::write(&outside, "x").unwrap();
    std::os::unix::fs::symlink(&outside, ws.join("link.js")).unwrap();
    std::fs::create_dir_all(ws.parent().unwrap().join("elsewhere")).unwrap();
    std::fs::write(ws.parent().unwrap().join("elsewhere/x.js"), "x").unwrap();
    std::os::unix::fs::symlink(ws.parent().unwrap().join("elsewhere"), ws.join("lib")).unwrap();
    std::fs::create_dir_all(ws.join("assets/img")).unwrap();
    std::fs::write(ws.join("assets/img/a.png"), "x").unwrap();
    std::fs::create_dir_all(ws.join(".build")).unwrap();
    std::fs::write(ws.join(".build/page.html"), "x").unwrap();
    for (path, reason) in [
        ("../secret.txt", ". or .."),
        (outside.to_str().unwrap(), "outside"),
        ("link.js", "symbolic link"),
        ("lib/x.js", "symbolic link"),
        ("assets/img", "not a file"),
        ("assets", "not a file"),
        (".build/page.html", "belongs to the builder"),
        (".git/HEAD", "belongs to the builder"),
        ("Bad Name.js", "not allowed"),
        ("missing.js", "There is no missing.js"),
    ] {
        let (is_error, why) = h.call("workspace_remove", json!({"path": path})).await;
        assert!(is_error && why.contains(reason), "{path}: {why}");
    }
    assert!(outside.exists() && ws.join("link.js").is_symlink());
    assert!(ws.parent().unwrap().join("elsewhere/x.js").exists());
    assert!(ws.join("assets/img/a.png").exists() && ws.join(".build/page.html").exists());
    let denied = h
        .drain()
        .into_iter()
        .filter(|e| matches!(e, AgentEvent::Write { allowed: false, .. }))
        .count();
    assert_eq!(denied, 7, "each refusal by the approval is recorded");
    h.server.shutdown().await;
}

#[tokio::test]
async fn reports_the_app_and_its_owned_entities() {
    let dirs = Dirs::new();
    std::fs::write(dirs.workspace.join("app.json"), "{}").unwrap();
    std::fs::create_dir_all(dirs.workspace.join(".build")).unwrap();
    std::fs::write(dirs.workspace.join(".build/page.html"), "x").unwrap();
    let server = mcp_server().await;
    let ctx = RunContext::new(RunSpec {
        tree: common::tree_of(&dirs.workspace),
        phase: Phase::Build,
        app: AppInfo {
            app_id: "laundry-timer".into(),
            version: Some(2),
            manifest: Some(json!({"access": {}})),
            changed_in_ha: vec!["timer.ab_laundry_timer_washer".into()],
            owned: vec![OwnedEntry {
                entity_id: "timer.ab_laundry_timer_washer".into(),
                kind: "timer".into(),
                config: json!({"name": "Washer", "duration": "00:45:00"}),
            }],
        },
        checks: None,
    });
    let access = server.register_run(ctx);
    let h = Harness {
        server,
        ctx: run_context(&dirs.workspace, Phase::Build),
        url: access.url,
        token: access.token,
        events: tokio::sync::mpsc::unbounded_channel().1,
        dirs,
    };
    let current = h.json("app_current", json!({})).await;
    assert_eq!(current["app_id"], "laundry-timer");
    assert_eq!(current["version"], 2);
    assert_eq!(current["files"], json!([{"path": "app.json", "size": 2}]));
    assert_eq!(
        current["changed_in_ha"],
        json!(["timer.ab_laundry_timer_washer"])
    );
    let owned = h.json("app_owned", json!({})).await;
    assert_eq!(owned[0]["entity_id"], "timer.ab_laundry_timer_washer");
    assert_eq!(owned[0]["config"]["duration"], "00:45:00");
    h.server.shutdown().await;
}

#[tokio::test]
async fn the_plan_is_offered_in_the_plan_turn_only() {
    let mut h = harness(Phase::Plan).await;
    let plan = json!({
        "request": "Show which lights are on",
        "entities": [{"name": "Kitchen", "entity_id": "light.kitchen_ceiling", "role": "read"}, {"name": "Hall", "role": "read"}],
        "manifest": {"reads": ["light.*"]},
        "summary": "A list of the lights that are on.",
    });
    let reply = h.json("propose_plan", plan.clone()).await;
    let plan_id = reply["plan_id"].as_str().unwrap().to_owned();
    assert!(!plan_id.is_empty());
    let events = h.drain();
    let AgentEvent::PlanProposed {
        plan_id: seen,
        plan: proposed,
    } = &events[0]
    else {
        panic!("{events:?}")
    };
    assert_eq!(seen, &plan_id);
    assert_eq!(proposed.entities.len(), 2);
    assert_eq!(proposed.manifest, json!({"reads": ["light.*"]}));

    let (is_error, _) = h
        .call(
            "propose_plan",
            json!({"request": "x", "entities": [], "manifest": [], "summary": "s"}),
        )
        .await;
    assert!(is_error, "a manifest that is not an object is refused");

    h.ctx.set_phase(Phase::Build);
    let (is_error, text) = h.call("propose_plan", plan).await;
    assert!(is_error && text.contains("already confirmed"));
    h.server.shutdown().await;
}

/// Finds one problem in any manifest that calls a service.
struct Refuses;

#[async_trait]
impl CheckRunner for Refuses {
    async fn run(&self, _workspace: Arc<dyn rootfs::Dir>) -> Result<CheckOutcome, String> {
        Err("not used".into())
    }

    async fn plan_problems(&self, manifest: &Value) -> Vec<String> {
        manifest["calls"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|s| format!("`{s}` is not a service in Home Assistant."))
            .collect()
    }
}

struct UnresolvedEntity;

#[async_trait]
impl CheckRunner for UnresolvedEntity {
    async fn run(&self, _workspace: Arc<dyn rootfs::Dir>) -> Result<CheckOutcome, String> {
        Err("not used".into())
    }

    async fn plan_entity_problems(&self, entities: &[agents::PlanEntity]) -> Vec<String> {
        entities
            .iter()
            .filter(|entity| entity.entity_id.is_none())
            .map(|entity| format!("The entity '{}' has no match.", entity.name))
            .collect()
    }
}

#[tokio::test]
async fn an_unresolved_headless_entity_is_returned_to_the_planner() {
    let dirs = Dirs::new();
    let server = mcp_server().await;
    let ctx = RunContext::new(RunSpec {
        tree: common::tree_of(&dirs.workspace),
        phase: Phase::Plan,
        app: AppInfo::default(),
        checks: Some(Arc::new(UnresolvedEntity)),
    });
    let mut events = ctx.take_events().unwrap();
    let access = server.register_run(ctx);
    let (url, token) = (access.url, access.token);
    let replies = tokio::task::spawn_blocking(move || {
        let mut client = McpLite::new(&url, &token);
        client.initialize().unwrap();
        let invalid = json!({"request": "r", "entities": [{"name": "Hall", "role": "read"}], "manifest": {"reads": ["light.*"]}, "summary": "s"});
        let valid = json!({"request": "r", "entities": [], "manifest": {"reads": ["light.*"]}, "summary": "s"});
        [client.call("propose_plan", &invalid).unwrap(), client.call("propose_plan", &valid).unwrap()]
    })
    .await
    .unwrap();
    assert!(replies[0].0, "{}", replies[0].1);
    assert!(
        replies[0].1.contains("'Hall' has no match"),
        "{}",
        replies[0].1
    );
    assert!(!replies[1].0, "{}", replies[1].1);
    assert!(matches!(
        events.try_recv(),
        Ok(AgentEvent::PlanProposed { .. })
    ));
    server.shutdown().await;
}

#[tokio::test]
async fn a_plan_the_builder_would_refuse_goes_back_twice_with_the_problems() {
    let dirs = Dirs::new();
    let server = mcp_server().await;
    let ctx = RunContext::new(RunSpec {
        tree: common::tree_of(&dirs.workspace),
        phase: Phase::Plan,
        app: AppInfo::default(),
        checks: Some(Arc::new(Refuses)),
    });
    let mut events = ctx.take_events().unwrap();
    let access = server.register_run(ctx);
    let (url, token) = (access.url, access.token);
    let replies = tokio::task::spawn_blocking(move || {
        let mut client = McpLite::new(&url, &token);
        client.initialize().unwrap();
        let plan = |calls: Value| {
            json!({"request": "r", "entities": [], "manifest": {"calls": calls}, "summary": "s"})
        };
        let mut out = vec![client.call("propose_plan", &plan(json!([]))).unwrap()];
        for _ in 0..3 {
            out.push(
                client
                    .call("propose_plan", &plan(json!(["schedule.x.toggle"])))
                    .unwrap(),
            );
        }
        out
    })
    .await
    .unwrap();
    assert!(
        !replies[0].0,
        "a manifest with no problem is proposed: {}",
        replies[0].1
    );
    for (is_error, text) in &replies[1..3] {
        assert!(*is_error, "{text}");
        assert!(
            text.contains("`schedule.x.toggle` is not a service"),
            "{text}"
        );
        assert!(text.contains("propose the plan again"), "{text}");
    }
    assert!(
        !replies[3].0,
        "the third goes to the person: {}",
        replies[3].1
    );
    let mut proposed = 0;
    while let Ok(event) = events.try_recv() {
        proposed += usize::from(matches!(event, AgentEvent::PlanProposed { .. }));
    }
    assert_eq!(proposed, 2);
    server.shutdown().await;
}

#[tokio::test]
async fn decline_ends_the_build_with_the_reason() {
    let mut h = harness(Phase::Plan).await;
    let reply = h
        .json(
            "decline",
            json!({"reason": "A game server needs an add-on."}),
        )
        .await;
    assert_eq!(reply, json!({"ok": true}));
    assert_eq!(
        h.drain(),
        vec![AgentEvent::Declined {
            reason: "A game server needs an add-on.".into()
        }]
    );
    h.server.shutdown().await;
}

#[tokio::test]
async fn the_permission_prompt_answers_in_the_documented_shape() {
    let mut h = harness(Phase::Plan).await;
    let ws = h.dirs.workspace.to_string_lossy().into_owned();
    let write = |path: &str| json!({"tool_name": "Write", "input": {"file_path": path, "content": "x"}, "tool_use_id": "toolu_1"});

    // The plan turn denies every write with the documented sentence.
    let denied = h
        .json("approve_write", write(&format!("{ws}/index.html")))
        .await;
    assert_eq!(denied, json!({"behavior": "deny", "message": PLAN_DENIAL}));

    h.ctx.set_phase(Phase::Build);
    let input = json!({"file_path": format!("{ws}/index.html"), "content": "x"});
    let allowed = h
        .json("approve_write", write(&format!("{ws}/index.html")))
        .await;
    assert_eq!(allowed, json!({"behavior": "allow", "updatedInput": input}));

    let outside = h.json("approve_write", write("/etc/hosts")).await;
    assert_eq!(outside["behavior"], "deny");
    assert!(outside["message"].as_str().unwrap().contains("outside"));
    let builder = h
        .json("approve_write", write(&format!("{ws}/.build/page.html")))
        .await;
    assert_eq!(builder["behavior"], "deny");

    let skills = tempfile::tempdir().unwrap();
    std::fs::write(skills.path().join("claude-code.md"), "skills").unwrap();
    h.ctx.allow_reading(skills.path());
    let skill_file = skills
        .path()
        .join("claude-code.md")
        .to_string_lossy()
        .into_owned();
    let read = h
        .json(
            "approve_write",
            json!({"tool_name": "Read", "input": {"file_path": skill_file}}),
        )
        .await;
    assert_eq!(read["behavior"], "allow");
    let shell = h
        .json(
            "approve_write",
            json!({"tool_name": "Bash", "input": {"command": "ls"}}),
        )
        .await;
    assert_eq!(shell["behavior"], "deny");
    let no_path = h
        .json("approve_write", json!({"tool_name": "Write", "input": {}}))
        .await;
    assert_eq!(no_path["behavior"], "deny");

    // Every decision about a write is an event, and a refused read of a name is not a write.
    let decisions: Vec<(bool, String)> = h
        .drain()
        .into_iter()
        .filter_map(|e| match e {
            AgentEvent::Write {
                allowed,
                path,
                use_id,
                ..
            } => {
                assert_eq!(use_id.as_deref(), Some("toolu_1"));
                Some((allowed, path))
            }
            _ => None,
        })
        .collect();
    assert_eq!(decisions.len(), 4, "{decisions:?}");
    assert!(!decisions[0].0 && decisions[1].0 && decisions[1].1 == "index.html");
    h.server.shutdown().await;
}

#[tokio::test]
async fn an_edit_is_sized_by_its_result() {
    let h = harness(Phase::Build).await;
    let file = h.dirs.workspace.join("big.js");
    std::fs::write(&file, "a".repeat(1_000_000)).unwrap();
    let path = file.to_string_lossy().into_owned();
    let grow = json!({"tool_name": "Edit", "input": {"file_path": path, "old_string": "a", "new_string": "bb", "replace_all": true}});
    assert_eq!(
        h.json("approve_write", grow).await["behavior"],
        "deny",
        "2,000,000 bytes is over the file limit"
    );
    let small = json!({"tool_name": "Edit", "input": {"file_path": path, "old_string": "aa", "new_string": "b"}});
    assert_eq!(h.json("approve_write", small).await["behavior"], "allow");
    h.server.shutdown().await;
}

#[tokio::test]
async fn run_checks_goes_through_the_callback() {
    let dirs = Dirs::new();
    let server = mcp_server().await;
    for (passes, result) in [(true, "pass"), (false, "fail")] {
        let ctx = RunContext::new(RunSpec {
            tree: common::tree_of(&dirs.workspace),
            phase: Phase::Build,
            app: AppInfo::default(),
            checks: Some(Arc::new(Fixed(passes))),
        });
        let access = server.register_run(ctx);
        let (url, token) = (access.url, access.token);
        let reply = tokio::task::spawn_blocking(move || {
            let mut client = McpLite::new(&url, &token);
            client.initialize().unwrap();
            client.call("run_checks", &json!({})).unwrap().1
        })
        .await
        .unwrap();
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["result"], result);
        assert!(reply["output"].as_str().unwrap().contains("check") || passes);
    }
    // A run without a checker says so.
    let h = harness(Phase::Build).await;
    let (is_error, text) = h.call("run_checks", json!({})).await;
    assert!(is_error && text.contains("not available"));
    h.server.shutdown().await;
    server.shutdown().await;
    let _ = MiniHome;
}

#[tokio::test]
async fn library_search_reads_the_sample_files() {
    let dirs = Dirs::new();
    let samples = dirs.tmp.path().join("samples");
    std::fs::create_dir_all(&samples).unwrap();
    std::fs::write(
        samples.join("tools.json"),
        json!({"samples": [{"id": "calculator", "name": "Calculator", "blurb": "A keypad", "prompt": "A calculator", "outcome": "build", "access": {}, "checks": [{"when": "a", "then": "b"}]}]}).to_string(),
    )
    .unwrap();
    let library = agents::Library::load(&samples).unwrap();
    let server = McpServer::start("127.0.0.1:0".parse().unwrap(), Arc::new(MiniHome), library)
        .await
        .unwrap();
    let access = server.register_run(run_context(&dirs.workspace, Phase::Build));
    let (url, token) = (access.url, access.token);
    let reply = tokio::task::spawn_blocking(move || {
        let mut client = McpLite::new(&url, &token);
        client.initialize().unwrap();
        client
            .call(
                "library_search",
                &json!({"query": "calculator", "limit": 9}),
            )
            .unwrap()
            .1
    })
    .await
    .unwrap();
    let found: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(found[0]["id"], "calculator");
    assert_eq!(found[0]["checks"][0]["then"], "b");
    server.shutdown().await;
}

#[tokio::test]
async fn reading_is_confined_to_the_workspace_and_the_allowed_directories() {
    let h = harness(Phase::Build).await;
    let ws = h.dirs.workspace.to_string_lossy().into_owned();
    std::fs::write(h.dirs.workspace.join("index.html"), "x").unwrap();
    let ask = |tool: &str, input: Value| json!({"tool_name": tool, "input": input});
    let allowed = [
        ask("Read", json!({"file_path": format!("{ws}/index.html")})),
        ask("Read", json!({"file_path": "index.html"})),
        ask("Glob", json!({"pattern": "**/*.html"})),
        ask("Glob", json!({"pattern": "*.json", "path": ws})),
        ask("Grep", json!({"pattern": "x"})),
        ask(
            "Grep",
            json!({"pattern": "x", "path": ws, "glob": "*.html"}),
        ),
    ];
    for input in allowed {
        let reply = h.json("approve_write", input.clone()).await;
        assert_eq!(reply["behavior"], "allow", "{input}");
    }
    let refused = [
        ask("Read", json!({"file_path": "/etc/hosts"})),
        ask("Read", json!({"file_path": "../outside.txt"})),
        ask("Read", json!({"file_path": format!("{ws}/../outside.txt")})),
        ask("Read", json!({})),
        ask("Glob", json!({"pattern": "/etc/*"})),
        ask("Glob", json!({"pattern": "../*"})),
        ask("Glob", json!({"pattern": "*", "path": "/"})),
        ask("Grep", json!({"pattern": "root", "path": "/etc"})),
        ask("Grep", json!({"pattern": "root", "glob": "/etc/*"})),
    ];
    for input in refused {
        let reply = h.json("approve_write", input.clone()).await;
        assert_eq!(reply["behavior"], "deny", "{input}");
    }
    {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "s").unwrap();
        std::os::unix::fs::symlink(outside.path(), h.dirs.workspace.join("link")).unwrap();
        let reply = h
            .json(
                "approve_write",
                ask(
                    "Read",
                    json!({"file_path": format!("{ws}/link/secret.txt")}),
                ),
            )
            .await;
        assert_eq!(reply["behavior"], "deny", "a symlink does not lead out");
    }
    h.server.shutdown().await;
}
