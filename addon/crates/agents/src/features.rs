//! Codex's feature flags as a closed allowlist. Codex turns new tools on by default release
//! after release, so the builder reads the list of features from the pinned binary at the start
//! of a session, switches off every enabled one that is not named below, and refuses to start
//! when one stays on.
//!
//! The model catalog is the other thing Codex decides for itself, per model. Most bundled models
//! are marked `tool_mode: code_mode_only`, which hides every tool but `exec` and `wait` and fails
//! closed without a code-mode host, so the builder's tools and `apply_patch` would be unreachable;
//! they also set `supports_search_tool`, which defers the builder's MCP tools behind a server-side
//! tool search, and `multi_agent_version`, which offers sub-agent tools whatever the features say.
//! The builder gives Codex its own copy of the bundled catalog with those three set to what it
//! needs: `direct`, off and `disabled`.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use crate::codex::{CodexConfig, CodexRoute, build_env, process_spec, toml_str};
use crate::error::{Error, Result};
use crate::session::ProcessSpec;
use crate::signin::run_to_end;

/// The features that stay at Codex's default, each reviewed: they carry the protocol between
/// the builder and the app-server, or reach nothing outside the run.
pub const KEPT_ON: &[&str] = &[
    // The app-server protocol and the model route.
    "api_key_model_discovery",
    "compaction_image_budget",
    "content_item_kinds",
    "enable_request_compression",
    "incremental_tools",
    "instant_interrupt",
    "mentions_v2",
    // The builder's MCP server asks for approval and signs in through these.
    "auth_elicitation",
    "mcp_oauth_refresh_coordination",
    "tool_call_mcp_elicitation",
    // The approval path the sandbox policy relies on.
    "guardian_approval",
    "guardian_reuse_parent_compaction",
];

/// Features Codex 0.164.0 keeps on whatever the configuration says (checked with the real
/// binary), and the feature that makes them inert: with `shell_tool` off, Codex plans no shell
/// tool at all, and `unified_exec` only chooses which kind of shell tool that is.
const INERT_WHILE_OFF: &[(&str, &str)] = &[("unified_exec", "shell_tool")];

/// What was resolved, by binary and `CODEX_HOME`.
type Known = HashMap<(PathBuf, PathBuf), Vec<String>>;

const LIST_TIMEOUT: Duration = Duration::from_secs(20);

/// One line of `codex features list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feature {
    pub name: String,
    pub stage: String,
    pub enabled: bool,
}

impl Feature {
    /// A removed feature is a legacy name kept so old configs parse. It changes no behavior and
    /// cannot be switched off.
    #[must_use]
    pub fn is_removed(&self) -> bool {
        self.stage == "removed"
    }
}

/// Parses the table `codex features list` prints: name, stage (which may hold a space), then
/// `true` or `false`.
#[must_use]
pub fn parse_list(text: &str) -> Vec<Feature> {
    text.lines()
        .filter_map(|line| {
            let mut words: Vec<&str> = line.split_whitespace().collect();
            let enabled = match words.pop()? {
                "true" => true,
                "false" => false,
                _ => return None,
            };
            let name = (!words.is_empty()).then(|| words.remove(0))?;
            (!words.is_empty()).then(|| Feature {
                name: name.to_owned(),
                stage: words.join(" "),
                enabled,
            })
        })
        .collect()
}

/// The features to switch off: enabled, not removed, not on the allowlist.
#[must_use]
pub fn to_switch_off(features: &[Feature]) -> Vec<String> {
    features
        .iter()
        .filter(|f| f.enabled && !f.is_removed() && !KEPT_ON.contains(&f.name.as_str()))
        .map(|f| f.name.clone())
        .collect()
}

fn overrides(off: &[String]) -> Vec<String> {
    off.iter().map(|f| format!("features.{f}=false")).collect()
}

async fn list(cfg: &CodexConfig, off: &[String]) -> Result<Vec<Feature>> {
    let mut args = vec!["features".to_owned(), "list".to_owned()];
    for item in overrides(off) {
        args.push("-c".into());
        args.push(item);
    }
    let spec = ProcessSpec {
        program: cfg.binary.clone(),
        args,
        env: build_env(cfg),
        cwd: cfg.home.clone(),
        run_as: cfg.run_as,
    };
    let (code, out) = run_to_end(&spec, LIST_TIMEOUT).await?;
    let features = parse_list(&out);
    if code != Some(0) || features.is_empty() {
        return Err(Error::Unavailable(
            "Codex did not list its features, so its tools cannot be limited.".into(),
        ));
    }
    Ok(features)
}

/// The features this binary has on that the builder switches off, checked by listing again
/// with the switches applied. Remembered per binary for the life of the process.
///
/// # Errors
/// The list cannot be read, or a feature that must be off stays on.
pub async fn resolve(cfg: &CodexConfig) -> Result<Vec<String>> {
    static CACHE: OnceLock<Mutex<Known>> = OnceLock::new();
    let cache = CACHE.get_or_init(Mutex::default);
    let key = (cfg.binary.clone(), cfg.codex_home.clone());
    if let Some(known) = cache
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
    {
        return Ok(known.clone());
    }
    let off = to_switch_off(&list(cfg, &[]).await?);
    let after = list(cfg, &off).await?;
    let is_on = |name: &str| after.iter().any(|f| f.name == name && f.enabled);
    let stuck: Vec<&str> = after
        .iter()
        .filter(|f| f.enabled && !f.is_removed() && !KEPT_ON.contains(&f.name.as_str()))
        .filter(|f| {
            !INERT_WHILE_OFF
                .iter()
                .any(|(name, gate)| f.name == *name && !is_on(gate))
        })
        .map(|f| f.name.as_str())
        .collect();
    if !stuck.is_empty() {
        return Err(Error::Unavailable(format!(
            "Codex would start with {} on, and they cannot be switched off.",
            stuck.join(", ")
        )));
    }
    cache
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key, off.clone());
    Ok(off)
}

/// The app-server process for `cfg` with every feature outside the allowlist off.
///
/// # Errors
/// See [`resolve`].
pub(crate) async fn limited_spec(cfg: &CodexConfig) -> Result<ProcessSpec> {
    let off = resolve(cfg).await?;
    let catalog = write_direct_catalog(cfg).await?;
    let mut spec = process_spec(cfg);
    for item in overrides(&off) {
        spec.args.push("-c".into());
        spec.args.push(item);
    }
    spec.args.push("-c".into());
    spec.args.push(format!(
        "model_catalog_json={}",
        toml_str(&catalog.display().to_string())
    ));
    Ok(spec)
}

/// The catalog's file name, written into [`CodexConfig::run_dir`]. That directory is the
/// builder's: the agent's user cannot create, replace or remove an entry in it, so nothing
/// it prepared in advance can end up under the builder's name. `CODEX_HOME` is not used because
/// the agent can create entries there. A catalog with a local model's entry has a name of its
/// own, [`local_catalog_file`], so a session on another route never rewrites it under a running
/// one.
pub const CATALOG_FILE: &str = "models.json";

/// The bundled model a local model's entry is cloned from. It is the one model of Codex 0.164.0
/// that is not `code_mode_only` in the bundled catalog, it offers `apply_patch` as a freeform
/// tool, and it is the entry the local route was measured with against llama.cpp.
pub const LOCAL_TEMPLATE: &str = "gpt-5.5";

/// What a catalog is written for: the binary, the run directory, and the local model's name and
/// context window, which its entry is made from.
type CatalogKey = (PathBuf, PathBuf, Option<(String, u64)>);

type Catalogs = HashMap<CatalogKey, PathBuf>;

/// The file name of the catalog that carries the local model `model` with `context_window`.
#[must_use]
pub fn local_catalog_file(model: &str, context_window: u64) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::new()
        .chain_update(model.as_bytes())
        .chain_update([0])
        .chain_update(context_window.to_be_bytes())
        .finalize();
    let mut name = String::from("models-local-");
    for byte in &digest[..8] {
        let _ = write!(name, "{byte:02x}");
    }
    name.push_str(".json");
    name
}

/// The catalog with an entry for a local model that the bundled catalog does not list: a clone
/// of [`LOCAL_TEMPLATE`] (or the first model, should a later binary drop it) under the local
/// model's name, with its measured context window, text input only and `apply_patch` as a
/// freeform tool. Without an entry Codex uses fallback metadata, which offers no `apply_patch`
/// at all. A slug the bundled catalog already lists keeps its entry.
///
/// # Errors
/// The text is not a catalog with at least one model.
pub fn with_local_model(catalog: &str, model: &str, context_window: u64) -> Result<String> {
    fn slug(m: &serde_json::Value) -> Option<&str> {
        m.get("slug").and_then(serde_json::Value::as_str)
    }
    let mut catalog: serde_json::Value = serde_json::from_str(catalog)
        .map_err(|_| Error::Protocol("Codex's model catalog is not JSON".into()))?;
    let models = catalog
        .get_mut("models")
        .and_then(serde_json::Value::as_array_mut)
        .filter(|models| !models.is_empty())
        .ok_or_else(|| Error::Protocol("Codex's model catalog lists no models".into()))?;
    if models.iter().any(|m| slug(m) == Some(model)) {
        return Ok(catalog.to_string());
    }
    let template = models
        .iter()
        .find(|m| slug(m) == Some(LOCAL_TEMPLATE))
        .unwrap_or(&models[0]);
    let mut entry = template
        .as_object()
        .cloned()
        .ok_or_else(|| Error::Protocol("a model in Codex's catalog is not an object".into()))?;
    entry.insert("slug".into(), model.into());
    entry.insert("display_name".into(), model.into());
    entry.insert("context_window".into(), context_window.into());
    entry.insert("max_context_window".into(), context_window.into());
    entry.insert("input_modalities".into(), serde_json::json!(["text"]));
    entry.insert("apply_patch_tool_type".into(), "freeform".into());
    // The template's upgrade names an OpenAI model the person's server does not have.
    entry.insert("upgrade".into(), serde_json::Value::Null);
    entry.insert("tool_mode".into(), "direct".into());
    entry.insert("supports_search_tool".into(), false.into());
    entry.insert("multi_agent_version".into(), "disabled".into());
    models.push(entry.into());
    Ok(catalog.to_string())
}

/// The bundled catalog with every model set to the direct tool mode, no tool search and no
/// sub-agents, as JSON text.
///
/// # Errors
/// The text is not a catalog with at least one model.
pub fn direct_catalog(bundled: &str) -> Result<String> {
    let mut catalog: serde_json::Value = serde_json::from_str(bundled)
        .map_err(|_| Error::Protocol("Codex's model catalog is not JSON".into()))?;
    let models = catalog
        .get_mut("models")
        .and_then(serde_json::Value::as_array_mut)
        .filter(|models| !models.is_empty())
        .ok_or_else(|| Error::Protocol("Codex's model catalog lists no models".into()))?;
    for model in models {
        let object = model
            .as_object_mut()
            .ok_or_else(|| Error::Protocol("a model in Codex's catalog is not an object".into()))?;
        object.insert("tool_mode".into(), "direct".into());
        object.insert("supports_search_tool".into(), false.into());
        object.insert("multi_agent_version".into(), "disabled".into());
    }
    Ok(catalog.to_string())
}

/// Reads the pinned binary's bundled catalog, applies [`direct_catalog`] (and on the local route
/// [`with_local_model`]), and writes the result into the run directory. Remembered per binary,
/// run directory and local model for the life of the process.
///
/// # Errors
/// The catalog cannot be read from the binary, or cannot be written.
pub async fn write_direct_catalog(cfg: &CodexConfig) -> Result<PathBuf> {
    static CACHE: OnceLock<Mutex<Catalogs>> = OnceLock::new();
    let cache = CACHE.get_or_init(Mutex::default);
    let local = match &cfg.route {
        CodexRoute::Local(local) => Some((local.model.clone(), local.context_window)),
        CodexRoute::ChatGpt | CodexRoute::ApiKey(_) => None,
    };
    let file = local.as_ref().map_or_else(
        || CATALOG_FILE.to_owned(),
        |(model, window)| local_catalog_file(model, *window),
    );
    let key = (cfg.binary.clone(), cfg.run_dir.clone(), local.clone());
    let cached = cache
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
        .cloned();
    if let Some(path) = cached {
        let probe = path.clone();
        if crate::error::blocking(move || rootfs::local::is_file(probe)).await? {
            return Ok(path);
        }
    }
    let spec = ProcessSpec {
        program: cfg.binary.clone(),
        args: ["debug", "models", "--bundled"].map(str::to_owned).to_vec(),
        env: build_env(cfg),
        cwd: cfg.home.clone(),
        run_as: cfg.run_as,
    };
    let (code, out) = run_to_end(&spec, LIST_TIMEOUT).await?;
    if code != Some(0) {
        return Err(Error::Unavailable(
            "Codex did not list its models, so its tool mode cannot be set.".into(),
        ));
    }
    let mut text = direct_catalog(&out)?;
    if let Some((model, window)) = &local {
        text = with_local_model(&text, model, *window)?;
    }
    let run_dir = cfg.run_dir.clone();
    let name = file.clone();
    // World-readable: the catalog holds nothing private, and the agent's user must read it.
    crate::error::blocking(move || {
        rootfs::local::create_dir_all(&run_dir)?;
        rootfs::Tree::open(&run_dir)?.write(
            Path::new(&name),
            text.as_bytes(),
            rootfs::WriteOpts::new(0o644),
        )
    })
    .await??;
    let path = cfg.run_dir.join(file);
    cache
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key, path.clone());
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    /// Two bundled models as `direct_catalog` leaves them, the template with the fields 0.164.0
    /// gives it.
    fn bundled() -> String {
        direct_catalog(
            &json!({"models": [
                {"slug": "gpt-6-sol", "tool_mode": "code_mode_only", "context_window": 400_000},
                {"slug": "gpt-5.5", "display_name": "GPT-5.5", "context_window": 272_000,
                 "max_context_window": 272_000, "input_modalities": ["text", "image"],
                 "apply_patch_tool_type": "freeform", "upgrade": {"model": "gpt-6-sol"},
                 "base_instructions": "You are Codex.", "priority": 13},
            ]})
            .to_string(),
        )
        .unwrap()
    }

    fn models(text: &str) -> Vec<Value> {
        serde_json::from_str::<Value>(text).unwrap()["models"]
            .as_array()
            .unwrap()
            .clone()
    }

    #[test]
    fn a_local_model_gets_an_entry_cloned_from_the_template() {
        let models = models(&with_local_model(&bundled(), "bonsai", 32_768).unwrap());
        assert_eq!(models.len(), 3, "the bundled entries stay");
        let entry = &models[2];
        assert_eq!(entry["slug"], "bonsai");
        assert_eq!(entry["display_name"], "bonsai");
        assert_eq!(entry["context_window"], 32_768);
        assert_eq!(entry["max_context_window"], 32_768);
        assert_eq!(entry["input_modalities"], json!(["text"]));
        assert_eq!(entry["apply_patch_tool_type"], "freeform");
        assert_eq!(entry["upgrade"], Value::Null);
        assert_eq!(entry["tool_mode"], "direct");
        assert_eq!(entry["supports_search_tool"], false);
        assert_eq!(entry["multi_agent_version"], "disabled");
        assert_eq!(
            entry["base_instructions"], "You are Codex.",
            "the rest is the template's"
        );
        assert_eq!(entry["priority"], 13);
    }

    #[test]
    fn a_slug_the_bundled_catalog_lists_keeps_its_entry() {
        let before = bundled();
        let after = with_local_model(&before, "gpt-5.5", 32_768).unwrap();
        assert_eq!(models(&after), models(&before));
    }

    #[test]
    fn without_the_template_the_first_model_is_cloned() {
        let catalog = json!({"models": [{"slug": "only", "tool_mode": "direct", "priority": 1}]});
        let models = models(&with_local_model(&catalog.to_string(), "bonsai", 8_192).unwrap());
        assert_eq!(models[1]["slug"], "bonsai");
        assert_eq!(models[1]["priority"], 1);
        assert!(with_local_model("{\"models\": []}", "bonsai", 1).is_err());
    }

    #[test]
    fn each_local_model_and_window_has_a_catalog_file_of_its_own() {
        let a = local_catalog_file("bonsai", 32_768);
        assert!(a.starts_with("models-local-"), "{a}");
        assert_eq!(Path::new(&a).extension(), Some("json".as_ref()), "{a}");
        assert_ne!(a, CATALOG_FILE);
        assert_eq!(a, local_catalog_file("bonsai", 32_768));
        assert_ne!(a, local_catalog_file("bonsai", 65_536));
        assert_ne!(a, local_catalog_file("qwen", 32_768));
    }
}
