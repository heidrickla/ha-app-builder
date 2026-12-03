//! Shared test setup: a small in-test Home Assistant, a workspace, and the fake agents.

#![allow(dead_code)]

#[path = "../fakes/mcp_lite.rs"]
pub mod mcp_lite;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use agents::{AgentEvent, AgentSession, AppInfo, Library, McpServer, Phase, RunContext, RunSpec};
use async_trait::async_trait;
use ha::{
    AreaEntry, CurrentUser, DeviceEntry, EntityEntry, FloorEntry, HaConfig, HaState, HaUser,
    HomeAssistant, LabelEntry, Result, ServiceDesc, ServiceMap,
};
use serde_json::{Value, json};

/// A home with a few entities, enough to exercise every read tool.
pub struct MiniHome;

fn state(id: &str, state: &str, attrs: &Value) -> HaState {
    HaState {
        entity_id: id.into(),
        state: state.into(),
        attributes: attrs.as_object().cloned().unwrap_or_default(),
        last_changed: Some("2026-01-01T00:00:00+00:00".into()),
        last_updated: None,
    }
}

#[async_trait]
impl HomeAssistant for MiniHome {
    async fn states(&self) -> Result<Vec<HaState>> {
        Ok(vec![
            state(
                "light.kitchen_ceiling",
                "on",
                &json!({"friendly_name": "Kitchen Ceiling"}),
            ),
            state("light.hall", "off", &json!({"friendly_name": "Hall"})),
            state(
                "sensor.washer_power",
                "12.5",
                &json!({"friendly_name": "Washer power", "unit_of_measurement": "W", "device_class": "power", "access_token": "abc", "wash_program": {"name": "cotton"}}),
            ),
            state(
                "camera.porch",
                "idle",
                &json!({"friendly_name": "Porch", "entity_picture": "/api/camera_proxy/camera.porch?token=zzz"}),
            ),
        ])
    }
    async fn state(&self, entity_id: &str) -> Result<Option<HaState>> {
        Ok(self
            .states()
            .await?
            .into_iter()
            .find(|s| s.entity_id == entity_id))
    }
    async fn config(&self) -> Result<HaConfig> {
        Ok(HaConfig {
            version: "2026.10.4".into(),
            time_zone: "Europe/Berlin".into(),
            unit_system: json!({"temperature": "C"}),
            language: "en".into(),
            country: Some("DE".into()),
            currency: "EUR".into(),
        })
    }
    async fn services(&self) -> Result<ServiceMap> {
        let mut map = ServiceMap::new();
        let mut light = std::collections::BTreeMap::new();
        light.insert(
            "turn_on".to_owned(),
            ServiceDesc {
                name: Some("Turn on".into()),
                description: Some("Turns a light on".into()),
                fields: json!({"brightness_pct": {"required": false, "selector": {"number": {}}}})
                    .as_object()
                    .cloned()
                    .unwrap(),
                target: Some(json!({"entity": [{"domain": "light"}]})),
                response: None,
            },
        );
        map.insert("light".into(), light);
        let mut weather = std::collections::BTreeMap::new();
        weather.insert(
            "get_forecasts".to_owned(),
            ServiceDesc {
                response: Some(json!({"optional": false})),
                ..ServiceDesc::default()
            },
        );
        map.insert("weather".into(), weather);
        Ok(map)
    }
    async fn entity_registry(&self) -> Result<Vec<EntityEntry>> {
        Ok(vec![
            EntityEntry {
                entity_id: "light.kitchen_ceiling".into(),
                platform: "hue".into(),
                device_id: Some("dev1".into()),
                area_id: Some("kitchen".into()),
                original_name: Some("Kitchen Ceiling".into()),
                ..EntityEntry::default()
            },
            EntityEntry {
                entity_id: "light.hall".into(),
                platform: "hue".into(),
                original_name: Some("Hall".into()),
                ..EntityEntry::default()
            },
            EntityEntry {
                entity_id: "sensor.disabled_thing".into(),
                platform: "x".into(),
                disabled_by: Some("user".into()),
                ..EntityEntry::default()
            },
        ])
    }
    async fn device_registry(&self) -> Result<Vec<DeviceEntry>> {
        Ok(vec![DeviceEntry {
            id: "dev1".into(),
            name: Some("Kitchen Ceiling".into()),
            area_id: Some("kitchen".into()),
            ..DeviceEntry::default()
        }])
    }
    async fn area_registry(&self) -> Result<Vec<AreaEntry>> {
        Ok(vec![AreaEntry {
            area_id: "kitchen".into(),
            name: "Kitchen".into(),
            floor_id: Some("ground".into()),
            ..AreaEntry::default()
        }])
    }
    async fn floor_registry(&self) -> Result<Vec<FloorEntry>> {
        Ok(vec![FloorEntry {
            floor_id: "ground".into(),
            name: "Ground".into(),
            level: Some(0),
        }])
    }
    async fn label_registry(&self) -> Result<Vec<LabelEntry>> {
        Ok(Vec::new())
    }
    async fn users(&self) -> Result<Vec<HaUser>> {
        Ok(Vec::new())
    }
    async fn current_user(&self) -> Result<CurrentUser> {
        Ok(CurrentUser::default())
    }
}

pub fn fake_claude() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fake-claude"))
}

pub fn fake_codex() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fake-codex"))
}

/// A tree of directories for one test.
pub struct Dirs {
    pub tmp: tempfile::TempDir,
    pub workspace: PathBuf,
    pub home: PathBuf,
    pub config: PathBuf,
    pub run: PathBuf,
}

impl Dirs {
    pub fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let workspace = tmp.path().join("work");
        let home = tmp.path().join("home");
        let config = tmp.path().join("config");
        let run = tmp.path().join("run");
        for dir in [&workspace, &home, &config, &run] {
            std::fs::create_dir_all(dir).unwrap();
        }
        Self {
            tmp,
            workspace,
            home,
            config,
            run,
        }
    }

    pub fn fixture(&self, name: &str, value: &Value) {
        std::fs::write(self.config.join(name), value.to_string()).unwrap();
    }

    pub fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.config.join(name)).unwrap_or_default()
    }

    pub fn read_lines(&self, name: &str) -> Vec<Value> {
        self.read(name)
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}

pub fn tree_of(path: &Path) -> Arc<rootfs::Tree> {
    Arc::new(rootfs::Tree::open(path).unwrap())
}

/// `agents::protect_codex_home` over the directory at `path`, made first when it is missing.
pub fn protect_codex_home(path: &Path, agent: Option<agents::RunAs>) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    agents::protect_codex_home(&rootfs::Tree::open(path)?, agent)
}

pub fn run_context(workspace: &Path, phase: Phase) -> Arc<RunContext> {
    RunContext::new(RunSpec {
        tree: tree_of(workspace),
        phase,
        app: AppInfo {
            app_id: "demo-app".into(),
            ..AppInfo::default()
        },
        checks: None,
    })
}

pub async fn mcp_server() -> McpServer {
    McpServer::start(
        "127.0.0.1:0".parse().unwrap(),
        Arc::new(MiniHome),
        Library::empty(),
    )
    .await
    .unwrap()
}

/// Reads events until the turn ends; returns everything seen, the end included.
pub async fn until_turn_end(session: &mut dyn AgentSession) -> Vec<AgentEvent> {
    let mut seen = Vec::new();
    while let Some(event) = session.next_event().await {
        let done = matches!(event, AgentEvent::TurnEnded(_));
        seen.push(event);
        if done {
            break;
        }
    }
    seen
}

/// Reads events until the session is over.
pub async fn until_closed(session: &mut dyn AgentSession) -> Vec<AgentEvent> {
    let mut seen = Vec::new();
    while let Some(event) = session.next_event().await {
        seen.push(event);
    }
    seen
}
