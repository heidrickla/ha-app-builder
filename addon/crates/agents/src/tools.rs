//! The tools of the builder's MCP server (architecture section 11), as plain functions over
//! JSON. The MCP server and the scripted agent both call `Tools::call`, so a scripted run
//! goes through the code a real agent does.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use ha::{DeviceEntry, EntityEntry, HaState, HomeAssistant};
use regex::RegexBuilder;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use rootfs::Kind;

use crate::approval::{MAX_FILE_BYTES, Phase, WriteRequest};
use crate::context::{RunContext, random_token};
use crate::event::{AgentEvent, PlanProposal};
use crate::library::Library;

/// The longest result a tool gives.
pub const MAX_RESULT_CHARS: usize = 100_000;
const MAX_SEARCH_HITS: usize = 200;
const MAX_LIST_ENTRIES: usize = 500;
/// The longest file a read tool opens.
const MAX_READ_BYTES: u64 = 8 * MAX_FILE_BYTES;

/// A tool failure the agent should read: it is returned as an error result, not a protocol
/// error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolError(pub String);

impl ToolError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// What every run shares: the Home Assistant connection (or the mock) and the sample library.
pub struct Shared {
    pub ha: Arc<dyn HomeAssistant>,
    pub library: Library,
}

#[derive(Clone)]
pub struct Tools {
    shared: Arc<Shared>,
    ctx: Arc<RunContext>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct HaEntitiesParams {
    /// Only entities of this domain, such as `light`.
    pub domain: Option<String>,
    /// Only entities in this area (its id or name).
    pub area: Option<String>,
    /// Only entities whose id, name or area contains this text.
    pub search: Option<String>,
    /// At most this many entities (default 200, at most 500).
    pub limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct HaEntityParams {
    pub entity_id: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct HaServicesParams {
    /// Only the services of this domain.
    pub domain: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LibrarySearchParams {
    pub query: String,
    /// At most this many samples (at most 5).
    pub limit: Option<u32>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct WorkspaceListParams {
    /// A directory below the workspace root; the root when left out.
    pub path: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WorkspaceReadParams {
    pub path: String,
    /// The first line to return, counting from 0.
    pub offset: Option<u32>,
    /// How many lines to return (default 2000).
    pub limit: Option<u32>,
}

/// A whole file to write: a small model fills these two fields more reliably than a patch.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct WorkspaceWriteParams {
    /// The file's path in the workspace, such as `index.html` or `owned/timer.ab_x_y.json`.
    pub path: String,
    /// The file's whole new content.
    pub content: String,
}

/// One change to a file: `old` must appear exactly once.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct WorkspaceEditParams {
    /// The file's path in the workspace.
    pub path: String,
    /// The exact text to replace, long enough to appear only once in the file.
    pub old: String,
    /// The text to put in its place.
    pub new: String,
}

/// One file to remove, such as an owned file the app no longer owns.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct WorkspaceRemoveParams {
    /// The file's path in the workspace, such as `owned/timer.ab_x_old.json`.
    pub path: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WorkspaceSearchParams {
    /// A regular expression.
    pub pattern: String,
    /// Only files whose path matches this glob, such as `*.js` or `owned/**`.
    pub glob: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DeclineParams {
    /// One or two plain sentences for the person: why the request cannot be an app and what
    /// to do instead.
    pub reason: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ApproveWriteParams {
    pub tool_name: String,
    #[schemars(with = "serde_json::Map<String, Value>")]
    pub input: Value,
    pub tool_use_id: Option<String>,
}

/// How many times `propose_plan` sends a plan back before it lets the person see the problems.
const PLAN_REFUSALS: u32 = 2;

/// Every tool name, in the order of section 11.
pub const TOOL_NAMES: &[&str] = &[
    "ha_entities",
    "ha_entity",
    "ha_areas",
    "ha_services",
    "ha_config",
    "app_current",
    "app_owned",
    "library_search",
    "workspace_list",
    "workspace_read",
    "workspace_search",
    "workspace_write",
    "workspace_edit",
    "workspace_remove",
    "run_checks",
    "decline",
    "propose_plan",
    "approve_write",
];

impl Tools {
    #[must_use]
    pub fn new(shared: Arc<Shared>, ctx: Arc<RunContext>) -> Self {
        Self { shared, ctx }
    }

    #[must_use]
    pub fn context(&self) -> &Arc<RunContext> {
        &self.ctx
    }

    /// Calls a tool by name with JSON arguments.
    ///
    /// # Errors
    /// The tool name is unknown, the arguments do not fit, or the tool failed.
    pub async fn call(&self, name: &str, args: Value) -> Result<Value, ToolError> {
        let args = if args.is_null() { json!({}) } else { args };
        match name {
            "ha_entities" => self.ha_entities(parse(args)?).await,
            "ha_entity" => self.ha_entity(parse(args)?).await,
            "ha_areas" => self.ha_areas().await,
            "ha_services" => self.ha_services(parse(args)?).await,
            "ha_config" => self.ha_config().await,
            "app_current" => self.offload(Self::app_current).await,
            "app_owned" => Ok(json!(self.ctx.app.owned)),
            "library_search" => Ok(self.library_search(&parse(args)?)),
            "workspace_list" => {
                let params = parse(args)?;
                self.offload(move |tools| tools.workspace_list(&params))
                    .await?
            }
            "workspace_read" => {
                let params = parse(args)?;
                self.offload(move |tools| tools.workspace_read(&params))
                    .await?
            }
            "workspace_search" => {
                let params = parse(args)?;
                self.offload(move |tools| tools.workspace_search(&params))
                    .await?
            }
            "workspace_write" => {
                let params = parse(args)?;
                self.offload(move |tools| tools.workspace_write(&params))
                    .await?
            }
            "workspace_edit" => {
                let params = parse(args)?;
                self.offload(move |tools| tools.workspace_edit(&params))
                    .await?
            }
            "workspace_remove" => {
                let params = parse(args)?;
                self.offload(move |tools| tools.workspace_remove(&params))
                    .await?
            }
            "run_checks" => self.run_checks().await,
            "decline" => Ok(self.decline(parse(args)?)),
            "propose_plan" => self.propose_plan(parse(args)?).await,
            "approve_write" => {
                let params = parse(args)?;
                self.offload(move |tools| tools.approve_write(&params))
                    .await
            }
            other => Err(ToolError::new(format!("There is no tool named {other}."))),
        }
    }

    /// Runs `work` on the blocking pool: every tool that reads the workspace goes through here.
    pub(crate) async fn offload<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Self) -> T + Send + 'static,
    ) -> Result<T, ToolError> {
        let tools = self.clone();
        rootfs::blocking::run(move || work(&tools))
            .await
            .map_err(|e| ToolError::new(format!("The tool did not finish: {e}")))
    }

    async fn home(&self) -> Result<Home, ToolError> {
        let ha = &self.shared.ha;
        let (config, services, states, entries, devices, areas, floors, labels) = tokio::try_join!(
            ha.config(),
            ha.services(),
            ha.states(),
            ha.entity_registry(),
            ha.device_registry(),
            ha.area_registry(),
            ha.floor_registry(),
            ha.label_registry(),
        )
        .map_err(|e| ha_error(&e))?;
        let snapshot = ha::Snapshot::build(
            config, &services, &states, &entries, &devices, areas, floors, labels,
        );
        Ok(Home {
            snapshot,
            states: states
                .into_iter()
                .map(|s| (s.entity_id.clone(), s))
                .collect(),
            entries: entries
                .into_iter()
                .map(|e| (e.entity_id.clone(), e))
                .collect(),
            devices: devices.into_iter().map(|d| (d.id.clone(), d)).collect(),
        })
    }

    pub(crate) async fn ha_entities(&self, params: HaEntitiesParams) -> Result<Value, ToolError> {
        let home = self.home().await?;
        let limit = params.limit.map_or(200, |l| l.clamp(1, 500)) as usize;
        let domain = params.domain.map(|d| d.to_lowercase());
        let area = params.area.map(|a| a.to_lowercase());
        let search = params.search.map(|s| s.to_lowercase());
        let mut out = Vec::new();
        for entity in home.snapshot.entities.values() {
            if entity.disabled
                || domain.as_deref().is_some_and(|d| entity.domain != d)
                || area.as_deref().is_some_and(|a| {
                    entity.area_id.as_deref().map(str::to_lowercase).as_deref() != Some(a)
                        && entity.area.as_deref().map(str::to_lowercase).as_deref() != Some(a)
                })
                || search.as_deref().is_some_and(|s| !Home::matches(entity, s))
            {
                continue;
            }
            out.push(home.summary(entity));
            if out.len() >= limit {
                break;
            }
        }
        Ok(Value::Array(out))
    }

    pub(crate) async fn ha_entity(&self, params: HaEntityParams) -> Result<Value, ToolError> {
        let home = self.home().await?;
        let id = params.entity_id;
        let state = home.states.get(&id);
        let entity = home.snapshot.entities.get(&id);
        if state.is_none() && entity.is_none() {
            return Err(ToolError::new(format!("There is no entity {id}.")));
        }
        let device = home
            .entries
            .get(&id)
            .and_then(|e| e.device_id.as_deref())
            .and_then(|d| home.devices.get(d))
            .and_then(device_name);
        // Every attribute, the access token cut as the broker cuts it, whatever home answered.
        let attributes = state.map(|s| {
            let mut attributes = s.attributes.clone();
            ha::strip_tokens(&mut attributes);
            Value::Object(attributes)
        });
        Ok(json!({
            "entity_id": id,
            "state": state.map(|s| s.state.as_str()),
            "attributes": attributes,
            "area": entity.and_then(|e| e.area.clone()),
            "device": device,
            "last_changed": state.and_then(|s| s.last_changed.clone()),
        }))
    }

    pub(crate) async fn ha_areas(&self) -> Result<Value, ToolError> {
        let home = self.home().await?;
        Ok(Value::Array(
            home.snapshot
                .areas
                .iter()
                .map(|a| json!({"area_id": a.area_id, "name": a.name, "floor_id": a.floor_id}))
                .collect(),
        ))
    }

    pub(crate) async fn ha_services(&self, params: HaServicesParams) -> Result<Value, ToolError> {
        let home = self.home().await?;
        let mut out = Map::new();
        for (key, service) in &home.snapshot.services {
            if params
                .domain
                .as_deref()
                .is_some_and(|d| service.domain != d)
            {
                continue;
            }
            let fields: Map<String, Value> = service
                .fields
                .iter()
                .map(|(name, f)| {
                    (
                        name.clone(),
                        json!({"required": f.required, "selector": f.selector}),
                    )
                })
                .collect();
            out.insert(
                key.clone(),
                json!({
                    "name": service.name,
                    "description": service.description,
                    "fields": fields,
                    "target": service.target.as_ref().map(|t| json!({"entity_domains": t.entity_domains})),
                    "response": service.response,
                }),
            );
        }
        Ok(Value::Object(out))
    }

    pub(crate) async fn ha_config(&self) -> Result<Value, ToolError> {
        let config = self.shared.ha.config().await.map_err(|e| ha_error(&e))?;
        Ok(json!({
            "version": config.version,
            "time_zone": config.time_zone,
            "unit_system": config.unit_system,
            "language": config.language,
            "country": config.country,
        }))
    }

    pub(crate) fn app_current(&self) -> Value {
        let files: Vec<Value> = list_files(&**self.ctx.tree(), Path::new(""), false)
            .into_iter()
            .filter(|f| f["kind"] == "file")
            .map(|f| json!({"path": f["path"], "size": f["size"]}))
            .collect();
        let app = &self.ctx.app;
        json!({
            "app_id": app.app_id,
            "version": app.version,
            "manifest": app.manifest,
            "files": files,
            "changed_in_ha": app.changed_in_ha,
        })
    }

    pub(crate) fn library_search(&self, params: &LibrarySearchParams) -> Value {
        let limit = params.limit.map_or(5, |l| l.clamp(1, 5)) as usize;
        Value::Array(self.shared.library.search(&params.query, limit))
    }

    /// `rel` as a path below the workspace root, by name: plain parts only, nothing in `.git`.
    fn confined(rel: &str) -> Result<PathBuf, ToolError> {
        let path = Path::new(rel);
        if path
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
        {
            return Err(ToolError::new(
                "Give a path below the workspace root, without .. parts.",
            ));
        }
        let clean: PathBuf = path.components().collect();
        if clean.starts_with(".git") {
            return Err(ToolError::new("That path is outside the workspace."));
        }
        Ok(clean)
    }

    /// What is at `rel` in the workspace, for the tools that name a path.
    fn look(&self, rel: &str, wanted: Kind) -> Result<PathBuf, ToolError> {
        let clean = Self::confined(rel)?;
        match self.ctx.tree().stat(&clean) {
            Ok(meta) if meta.kind == wanted => Ok(clean),
            Ok(_) if wanted == Kind::Dir => Err(ToolError::new("That path is not a directory.")),
            Ok(_) => Err(ToolError::new("That path is not a file.")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(ToolError::new(format!(
                "There is no {rel} in the workspace."
            ))),
            Err(_) => Err(ToolError::new("That path is outside the workspace.")),
        }
    }

    pub(crate) fn workspace_list(&self, params: &WorkspaceListParams) -> Result<Value, ToolError> {
        let dir = self.look(params.path.as_deref().unwrap_or(""), Kind::Dir)?;
        let mut entries = list_files(&**self.ctx.tree(), &dir, true);
        entries.truncate(MAX_LIST_ENTRIES);
        Ok(Value::Array(entries))
    }

    pub(crate) fn workspace_read(&self, params: &WorkspaceReadParams) -> Result<Value, ToolError> {
        let file = self.look(&params.path, Kind::File)?;
        let bytes = self
            .ctx
            .tree()
            .read(&file, MAX_READ_BYTES)
            .map_err(|e| ToolError::new(format!("Could not read it: {e}")))?;
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text.lines().collect();
        let offset = params.offset.unwrap_or(0) as usize;
        let limit = params.limit.map_or(2000, |l| l as usize);
        let slice = lines
            .iter()
            .skip(offset)
            .take(limit)
            .copied()
            .collect::<Vec<_>>()
            .join("\n");
        Ok(json!({"path": params.path, "text": slice, "total_lines": lines.len()}))
    }

    /// Writes a whole file through the same decision as the agent's own writes, as the
    /// workspace's user, making the folders it needs.
    pub(crate) fn workspace_write(
        &self,
        params: &WorkspaceWriteParams,
    ) -> Result<Value, ToolError> {
        self.put(&params.path, params.content.as_bytes(), "workspace_write")
    }

    /// Replaces the one place `old` appears in a file, then writes it as `workspace_write` does.
    pub(crate) fn workspace_edit(&self, params: &WorkspaceEditParams) -> Result<Value, ToolError> {
        if params.old.is_empty() {
            return Err(ToolError::new(
                "Give the text to replace in old; to write a whole file use workspace_write.",
            ));
        }
        let file = self.look(&params.path, Kind::File)?;
        let bytes = self
            .ctx
            .tree()
            .read(&file, MAX_READ_BYTES)
            .map_err(|e| ToolError::new(format!("Could not read it: {e}")))?;
        let text = String::from_utf8(bytes)
            .map_err(|_| ToolError::new("That file is not text; write it whole instead."))?;
        match text.matches(params.old.as_str()).count() {
            0 => Err(ToolError::new(format!(
                "The old text is not in {}. Read the file with workspace_read and copy the text exactly.",
                params.path
            ))),
            1 => {
                let changed = text.replacen(params.old.as_str(), &params.new, 1);
                self.put(&params.path, changed.as_bytes(), "workspace_edit")
            }
            n => Err(ToolError::new(format!(
                "The old text appears {n} times in {}. Give more of the text around it so it appears once.",
                params.path
            ))),
        }
    }

    /// Removes one file through the same decision as a write, as a delete.
    pub(crate) fn workspace_remove(
        &self,
        params: &WorkspaceRemoveParams,
    ) -> Result<Value, ToolError> {
        let removed = self
            .ctx
            .remove_file(&params.path, "workspace_remove")
            .map_err(ToolError)?;
        Ok(json!({"path": removed, "removed": true}))
    }

    fn put(&self, path: &str, bytes: &[u8], tool: &str) -> Result<Value, ToolError> {
        let written = self.ctx.write_file(path, bytes, tool).map_err(ToolError)?;
        Ok(json!({"path": written, "bytes": bytes.len()}))
    }

    pub(crate) fn workspace_search(
        &self,
        params: &WorkspaceSearchParams,
    ) -> Result<Value, ToolError> {
        let pattern = RegexBuilder::new(&params.pattern)
            .size_limit(1 << 20)
            .build()
            .map_err(|e| {
                ToolError::new(format!(
                    "The pattern is not a valid regular expression: {e}"
                ))
            })?;
        let glob = params
            .glob
            .as_deref()
            .map(glob_regex)
            .transpose()
            .map_err(ToolError::new)?;
        let tree = &**self.ctx.tree();
        let mut hits = Vec::new();
        for entry in list_files(tree, Path::new(""), true) {
            if entry["kind"] != "file" {
                continue;
            }
            let path = entry["path"].as_str().unwrap_or_default();
            if let Some((re, by_name)) = &glob {
                let subject = if *by_name {
                    path.rsplit('/').next().unwrap_or(path)
                } else {
                    path
                };
                if !re.is_match(subject) {
                    continue;
                }
            }
            let Ok(bytes) = tree.read(Path::new(path), MAX_READ_BYTES) else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes);
            for (n, line) in text.lines().enumerate() {
                if pattern.is_match(line) {
                    hits.push(json!({"path": path, "line": n + 1, "text": line.chars().take(300).collect::<String>()}));
                    if hits.len() >= MAX_SEARCH_HITS {
                        return Ok(Value::Array(hits));
                    }
                }
            }
        }
        Ok(Value::Array(hits))
    }

    pub(crate) async fn run_checks(&self) -> Result<Value, ToolError> {
        let runner = self
            .ctx
            .checks
            .as_ref()
            .ok_or_else(|| ToolError::new("The checks are not available in this run."))?;
        let outcome = runner
            .run(self.ctx.tree().clone())
            .await
            .map_err(ToolError)?;
        Ok(
            json!({"result": if outcome.passed { "pass" } else { "fail" }, "output": outcome.output}),
        )
    }

    pub(crate) fn decline(&self, params: DeclineParams) -> Value {
        self.ctx.emit(AgentEvent::Declined {
            reason: params.reason,
        });
        json!({"ok": true})
    }

    /// A plan whose manifest the builder would refuse goes back to the model with the problems,
    /// at most `PLAN_REFUSALS` times; after that it goes to the person as it is.
    pub(crate) async fn propose_plan(&self, plan: PlanProposal) -> Result<Value, ToolError> {
        if self.ctx.phase() != Phase::Plan {
            return Err(ToolError::new(
                "The plan is already confirmed. Write the app now.",
            ));
        }
        if !plan.manifest.is_object() {
            return Err(ToolError::new(
                "The manifest must be the access object of app.json.",
            ));
        }
        if let Some(runner) = &self.ctx.checks {
            let mut problems = runner.plan_problems(&plan.manifest).await;
            problems.extend(runner.plan_entity_problems(&plan.entities).await);
            if !problems.is_empty() && self.ctx.refuse_plan(PLAN_REFUSALS) {
                return Err(ToolError::new(format!(
                    "The plan was not proposed: the builder would refuse it. {} Correct the plan and propose the plan again.",
                    problems.join(" ")
                )));
            }
        }
        let plan_id = random_token()[..12].to_owned();
        self.ctx.emit(AgentEvent::PlanProposed {
            plan_id: plan_id.clone(),
            plan,
        });
        Ok(json!({"plan_id": plan_id}))
    }

    /// Read, Glob and Grep stay inside the workspace and the directories allowed for reading.
    fn approve_read(&self, name: &str, input: &Value) -> Value {
        let text = |key: &str| input.get(key).and_then(Value::as_str);
        let mut paths = vec![];
        if name == "Read" {
            match text("file_path") {
                Some(p) => paths.push(p),
                None => return json!({"behavior": "deny", "message": "Read needs a file_path."}),
            }
        } else {
            paths.extend(text("path"));
            // A pattern that starts at the root or climbs out reaches past the directory.
            for pattern in [text("pattern").filter(|_| name == "Glob"), text("glob")]
                .into_iter()
                .flatten()
            {
                if pattern.starts_with('/') || pattern.split('/').any(|part| part == "..") {
                    return json!({"behavior": "deny", "message": format!("{name} may only look inside the app's workspace.")});
                }
            }
        }
        if let Some(outside) = paths.iter().find(|p| !self.ctx.may_read(Path::new(p))) {
            return json!({"behavior": "deny", "message": format!("{outside} is outside the app's workspace.")});
        }
        json!({"behavior": "allow", "updatedInput": input})
    }

    /// Claude Code's permission prompt (architecture section 10): the result is
    /// `{"behavior": "allow", "updatedInput": ...}` or `{"behavior": "deny", "message": ...}`.
    pub(crate) fn approve_write(&self, params: &ApproveWriteParams) -> Value {
        let input = &params.input;
        let path = input.get("file_path").and_then(Value::as_str);
        let (request_path, new_size) = match (params.tool_name.as_str(), path) {
            (name @ ("Read" | "Glob" | "Grep"), _) => {
                return self.approve_read(name, input);
            }
            ("Write", Some(p)) => (
                p,
                input
                    .get("content")
                    .and_then(Value::as_str)
                    .map(|c| c.len() as u64),
            ),
            ("Edit", Some(p)) => (p, edited_size(&self.ctx, p, input)),
            (name @ ("Write" | "Edit"), None) => {
                return json!({"behavior": "deny", "message": format!("{name} needs a file_path.")});
            }
            (other, _) => {
                return json!({"behavior": "deny", "message": format!("{other} is not available here.")});
            }
        };
        let decision = self.ctx.decide_write(&WriteRequest {
            tool: &params.tool_name,
            use_id: params.tool_use_id.as_deref(),
            path: Path::new(request_path),
            new_size,
            delete: false,
        });
        if decision.allowed {
            json!({"behavior": "allow", "updatedInput": input})
        } else {
            json!({"behavior": "deny", "message": decision.reason.unwrap_or_default()})
        }
    }
}

fn parse<T: for<'de> Deserialize<'de>>(args: Value) -> Result<T, ToolError> {
    serde_json::from_value(args)
        .map_err(|e| ToolError::new(format!("The arguments do not fit: {e}")))
}

fn ha_error(error: &ha::Error) -> ToolError {
    ToolError::new(format!("Home Assistant did not answer: {error}"))
}

/// The size an `Edit` leaves the file at, or `None` when it cannot be worked out.
fn edited_size(ctx: &RunContext, path: &str, input: &Value) -> Option<u64> {
    let rel = ctx.approval.relative(Path::new(path)).ok()?;
    let existing = String::from_utf8(ctx.tree().read(&rel, MAX_READ_BYTES).ok()?).ok()?;
    let old = input.get("old_string")?.as_str()?;
    let new = input.get("new_string")?.as_str()?;
    if old.is_empty() {
        return None;
    }
    let replace_all = input
        .get("replace_all")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let count = if replace_all {
        existing.matches(old).count()
    } else {
        usize::from(existing.contains(old))
    };
    let size = existing.len() as i128 + count as i128 * (new.len() as i128 - old.len() as i128);
    u64::try_from(size).ok()
}

struct Home {
    snapshot: ha::Snapshot,
    states: HashMap<String, HaState>,
    entries: HashMap<String, EntityEntry>,
    devices: HashMap<String, DeviceEntry>,
}

impl Home {
    fn device(&self, entity_id: &str) -> Option<String> {
        self.entries
            .get(entity_id)
            .and_then(|e| e.device_id.as_deref())
            .and_then(|d| self.devices.get(d))
            .and_then(device_name)
    }

    fn matches(entity: &ha::SnapshotEntity, needle: &str) -> bool {
        [
            Some(entity.entity_id.as_str()),
            entity.name.as_deref(),
            entity.friendly_name.as_deref(),
            entity.area.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|text| text.to_lowercase().contains(needle))
    }

    fn summary(&self, entity: &ha::SnapshotEntity) -> Value {
        let unit = self
            .states
            .get(&entity.entity_id)
            .and_then(|s| s.attributes.get("unit_of_measurement"))
            .and_then(Value::as_str);
        let name = entity
            .name
            .as_deref()
            .or(entity.friendly_name.as_deref())
            .unwrap_or(&entity.entity_id);
        json!({
            "entity_id": entity.entity_id,
            "name": name,
            "state": entity.state,
            "device_class": entity.device_class,
            "unit": unit,
            "area": entity.area,
            "device": self.device(&entity.entity_id),
        })
    }
}

fn device_name(device: &DeviceEntry) -> Option<String> {
    device
        .name_by_user
        .clone()
        .filter(|n| !n.trim().is_empty())
        .or_else(|| device.name.clone())
}

/// Files and, when `dirs`, directories below `dir`, paths relative to the workspace root,
/// sorted. `.git` is never listed; `.build` is, for directories and their files only.
fn list_files(tree: &dyn rootfs::Dir, dir: &Path, dirs: bool) -> Vec<Value> {
    let Ok(listed) = tree.list(dir, dirs) else {
        return Vec::new();
    };
    let prefix = dir.to_string_lossy().replace('\\', "/");
    let mut out: Vec<Value> = listed
        .into_iter()
        .map(|entry| {
            let path = if prefix.is_empty() {
                entry.path
            } else {
                format!("{prefix}/{}", entry.path)
            };
            (path, entry.kind, entry.size)
        })
        .filter(|(path, _, _)| {
            !(path == ".git"
                || path.starts_with(".git/")
                || (!dirs && (path == ".build" || path.starts_with(".build/"))))
        })
        .map(|(path, kind, size)| {
            let kind = if kind == Kind::Dir { "dir" } else { "file" };
            json!({"path": path, "size": size, "kind": kind})
        })
        .collect();
    out.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    out
}

/// A glob as a regular expression, and whether it matches file names alone (no `/` in it).
fn glob_regex(glob: &str) -> Result<(regex::Regex, bool), String> {
    let mut re = String::from("^");
    let mut chars = glob.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' if chars.peek() == Some(&'*') => {
                chars.next();
                re.push_str(".*");
            }
            '*' => re.push_str("[^/]*"),
            '?' => re.push_str("[^/]"),
            other => re.push_str(&regex::escape(&other.to_string())),
        }
    }
    re.push('$');
    let compiled = regex::Regex::new(&re).map_err(|e| format!("The glob is not valid: {e}"))?;
    Ok((compiled, !glob.contains('/')))
}

/// The text of a tool result: compact JSON, cut at 100,000 characters.
#[must_use]
pub fn render(value: &Value) -> String {
    let text = value.to_string();
    if text.chars().count() <= MAX_RESULT_CHARS {
        return text;
    }
    let mut cut: String = text.chars().take(MAX_RESULT_CHARS).collect();
    cut.push_str("\n[cut at 100000 characters]");
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_match_names_or_paths() {
        let (re, by_name) = glob_regex("*.js").unwrap();
        assert!(by_name && re.is_match("main.js") && !re.is_match("a/main.js"));
        let (re, by_name) = glob_regex("owned/**").unwrap();
        assert!(!by_name && re.is_match("owned/timer.x.json"));
    }

    #[test]
    fn long_results_are_cut() {
        let big = Value::String("x".repeat(MAX_RESULT_CHARS * 2));
        assert!(render(&big).chars().count() < MAX_RESULT_CHARS + 40);
    }
}
