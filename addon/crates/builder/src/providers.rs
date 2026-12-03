//! The providers of architecture section 10 as the person sees them: status, sign-in (the
//! Claude terminal and the Codex device code), the sign-in test, and local model
//! qualification. Nothing here keeps a token; the tools keep their own.

use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use agents::{
    ClaudeAuthConfig, CodexConfig, CodexLogin, CodexRoute, LocalModel, LoginEvent,
    claude_auth_status, claude_logout, claude_signin_test, codex_signin_test,
};
use axum::http::StatusCode;
use serde_json::{Value, json};
use store::Provider;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::config::ApiKey;
use crate::error::{Action, ApiError, ApiResult};
use crate::qualifier::{Qualifier, QualifyEvent, QualifyRequest};
use crate::state::Core;

const STATUS_TTL: Duration = Duration::from_secs(20);
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
const TEST_TIMEOUT: Duration = Duration::from_secs(180);
const LOGIN_LIFETIME: Duration = Duration::from_mins(15);
/// The persistent notification a local model check leaves when it ends.
pub const CHECK_NOTICE: &str = "local_model_check";
/// The longest notification the broker passes on, in bytes.
const NOTICE_MAX: usize = 4096;

pub type Terminal = agents::PtyLogin;

pub struct ProviderHub {
    tx: broadcast::Sender<(String, Value)>,
    terminal: Mutex<Option<Terminal>>,
    codex_cancel: Mutex<Option<CancellationToken>>,
    cache: Mutex<Option<(Instant, Vec<Value>)>>,
    /// The local model check, running or ended, until the add-on stops.
    check: Mutex<Option<LocalCheck>>,
}

/// How a local model check ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckEnd {
    pub ok: bool,
    pub summary: String,
    pub advice: Vec<String>,
}

/// The local model check as it stands. It lives in memory only, so a reopened sheet or a
/// reloaded page shows it, and a restart of the add-on drops it rather than leaving it running.
#[derive(Debug, Clone)]
pub struct LocalCheck {
    pub base_url: String,
    pub model: String,
    pub started: Instant,
    /// The step being worked on while it runs.
    pub working: Option<String>,
    /// The requirement lines so far, each with whether it passed.
    pub lines: Vec<(String, bool)>,
    pub end: Option<CheckEnd>,
}

impl LocalCheck {
    #[must_use]
    pub fn new(base_url: &str, model: &str) -> Self {
        Self {
            base_url: base_url.to_owned(),
            model: model.to_owned(),
            started: Instant::now(),
            working: None,
            lines: Vec::new(),
            end: None,
        }
    }

    #[must_use]
    pub fn running(&self) -> bool {
        self.end.is_none()
    }

    /// Takes in one event of the run; nothing changes once it has ended.
    pub fn apply(&mut self, event: &QualifyEvent) {
        if !self.running() {
            return;
        }
        match event {
            QualifyEvent::Line { line, ok } => self.lines.push((line.clone(), *ok)),
            QualifyEvent::Working { text } => self.working = Some(text.clone()),
            QualifyEvent::Done {
                ok,
                summary,
                advice,
            } => {
                self.working = None;
                self.end = Some(CheckEnd {
                    ok: *ok,
                    summary: summary.clone(),
                    advice: advice.clone(),
                });
            }
        }
    }

    /// As the page reads it.
    #[must_use]
    pub fn to_json(&self) -> Value {
        let end = self.end.as_ref();
        json!({
            "running": self.running(),
            "base_url": self.base_url,
            "model": self.model,
            "elapsed_secs": self.started.elapsed().as_secs(),
            "working": self.working,
            "lines": self.lines.iter().map(|(line, ok)| json!({"line": line, "ok": ok})).collect::<Vec<_>>(),
            "ok": end.map(|e| e.ok),
            "summary": end.map(|e| e.summary.as_str()),
            "advice": end.map(|e| e.advice.clone()).unwrap_or_default(),
        })
    }
}

/// What ending without a verdict looks like, as when the run stopped.
fn stopped_end() -> CheckEnd {
    CheckEnd {
        ok: false,
        summary: "The check stopped before it finished.".into(),
        advice: vec![
            "Check the model again; if it stops again, report it with the add-on's log.".into(),
        ],
    }
}

/// The notification text when a check ends, within what the broker passes on.
#[must_use]
pub fn notice_text(model: &str, end: &CheckEnd) -> String {
    let mut text = format!(
        "The check of the local model {model} has ended. {}",
        end.summary
    );
    if let Some(first) = end.advice.first() {
        text.push_str(" What to do: ");
        text.push_str(first);
    }
    if text.len() > NOTICE_MAX {
        let mut cut = NOTICE_MAX;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
    }
    text
}

impl Default for ProviderHub {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderHub {
    #[must_use]
    pub fn new() -> Self {
        Self {
            tx: broadcast::channel(64).0,
            terminal: Mutex::new(None),
            codex_cancel: Mutex::new(None),
            cache: Mutex::new(None),
            check: Mutex::new(None),
        }
    }

    /// Starts keeping a new check; `false` while another one runs.
    pub fn begin_check(&self, base_url: &str, model: &str) -> bool {
        let mut check = self.check.lock().unwrap_or_else(PoisonError::into_inner);
        if check.as_ref().is_some_and(LocalCheck::running) {
            return false;
        }
        *check = Some(LocalCheck::new(base_url, model));
        true
    }

    /// Takes in one event of the running check.
    pub fn check_event(&self, event: &QualifyEvent) {
        if let Some(check) = self
            .check
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            check.apply(event);
        }
    }

    /// The run's events ended. A check still running then stopped without a verdict, and
    /// that end is returned.
    pub fn check_stopped(&self) -> Option<CheckEnd> {
        let mut guard = self.check.lock().unwrap_or_else(PoisonError::into_inner);
        let check = guard.as_mut().filter(|c| c.running())?;
        let end = stopped_end();
        check.working = None;
        check.end = Some(end.clone());
        Some(end)
    }

    #[must_use]
    pub fn check(&self) -> Option<LocalCheck> {
        self.check
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Forgets an ended check, as clearing the qualification does; a running one stays.
    pub fn forget_check(&self) {
        let mut check = self.check.lock().unwrap_or_else(PoisonError::into_inner);
        if !check.as_ref().is_some_and(LocalCheck::running) {
            *check = None;
        }
    }

    pub fn emit(&self, name: &str, data: Value) {
        // Nobody listening is fine: the sheet reads the status again when it opens.
        let _ = self.tx.send((name.to_owned(), data));
    }

    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<(String, Value)> {
        self.tx.subscribe()
    }

    pub fn forget_status(&self) {
        *self.cache.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    pub fn put_terminal(&self, terminal: Terminal) {
        *self.terminal.lock().unwrap_or_else(PoisonError::into_inner) = Some(terminal);
    }

    pub fn take_terminal(&self) -> Option<Terminal> {
        self.terminal
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

#[must_use]
pub fn claude_auth(core: &Core, api_key: Option<String>) -> ClaudeAuthConfig {
    ClaudeAuthConfig {
        binary: core.cfg.claude_bin.clone(),
        home: core.cfg.agent_home(),
        config_dir: core.cfg.claude_dir(),
        run_as: core.cfg.run_as,
        api_key,
    }
}

#[must_use]
pub fn codex_config(
    core: &Core,
    route: CodexRoute,
    workspace: PathBuf,
    mcp: Option<agents::RunAccess>,
    instructions: String,
    turn_timeout: Duration,
) -> CodexConfig {
    let client_id = core
        .store
        .load_settings()
        .map(|s| s.codex_client_id)
        .unwrap_or_default();
    CodexConfig {
        binary: core.cfg.codex_bin.clone(),
        workspace,
        home: core.cfg.agent_home(),
        codex_home: core.cfg.codex_dir(),
        run_dir: core.cfg.run_dir(),
        route,
        client_id,
        mcp,
        instructions,
        model: None,
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        run_as: core.cfg.run_as,
        turn_timeout,
    }
}

fn entry(id: &str, status: &str, detail: &str) -> Value {
    json!({"id": id, "status": status, "detail": detail})
}

async fn claude_status(core: &Core) -> Value {
    let cfg = claude_auth(core, None);
    match tokio::time::timeout(PROBE_TIMEOUT, claude_auth_status(&cfg)).await {
        Ok(Ok(s)) if s.logged_in => {
            entry("claude", "signed_in", "Signed in with your Claude account.")
        }
        Ok(Ok(_)) => entry(
            "claude",
            "signed_out",
            "Claude is signed out. Sign in again.",
        ),
        Ok(Err(e)) => entry(
            "claude",
            "error",
            &format!("Claude Code could not be checked: {e}"),
        ),
        Err(_) => entry("claude", "error", "Claude Code did not answer in time."),
    }
}

async fn codex_status(core: &Core) -> Value {
    let cfg = codex_config(
        core,
        CodexRoute::ChatGpt,
        core.cfg.agent_home(),
        None,
        String::new(),
        PROBE_TIMEOUT,
    );
    let probe = async {
        let mut login = CodexLogin::start(&cfg).await?;
        let account = login.account().await;
        login.close().await;
        account
    };
    match tokio::time::timeout(PROBE_TIMEOUT, probe).await {
        Ok(Ok(a)) if a.signed_in => {
            entry("codex", "signed_in", "Signed in with your ChatGPT account.")
        }
        Ok(Ok(_)) => entry(
            "codex",
            "signed_out",
            "ChatGPT is signed out. Sign in again.",
        ),
        Ok(Err(e)) => entry(
            "codex",
            "error",
            &format!("Codex could not be checked: {e}"),
        ),
        Err(_) => entry("codex", "error", "Codex did not answer in time."),
    }
}

fn key_entry(core: &Core, id: &str, which: ApiKey, name: &str) -> Value {
    if core.cfg.api_key(which).is_some() {
        entry(
            id,
            "set",
            &format!("The {name} key is set in the add-on options."),
        )
    } else {
        entry(
            id,
            "not_set",
            &format!("Set the {name} key in the add-on options."),
        )
    }
}

fn local_entry(core: &Core) -> Value {
    local_entry_of(&*core.qualifier, core.providers.check().as_ref())
}

/// The local provider: `checking` while a check runs, else what the qualifier holds; the check
/// kept in memory goes with it, running or ended.
#[must_use]
pub fn local_entry_of(qualifier: &dyn Qualifier, check: Option<&LocalCheck>) -> Value {
    let mut value = local_status(qualifier, check);
    if let Some(check) = check {
        value["check"] = check.to_json();
    }
    value
}

fn local_status(qualifier: &dyn Qualifier, check: Option<&LocalCheck>) -> Value {
    if let Some(check) = check.filter(|c| c.running()) {
        let mut v = entry("local", "checking", &format!("Checking {}.", check.model));
        v["base_url"] = json!(check.base_url);
        v["model"] = json!(check.model);
        return v;
    }
    let mut value = if let Some(q) = qualifier.qualified() {
        let mut v = entry("local", "qualified", &q.summary);
        v["base_url"] = json!(q.base_url);
        v["model"] = json!(q.model);
        v
    } else if let Some((base_url, model)) = qualifier.entered() {
        let mut v = match qualifier.refusal() {
            Some(why) => {
                let mut v = entry("local", "refused", &why);
                v["advice"] = json!(qualifier.advice());
                v
            }
            None => entry(
                "local",
                "unqualified",
                "This model has not passed the check yet.",
            ),
        };
        v["base_url"] = json!(base_url);
        v["model"] = json!(model);
        v
    } else {
        entry(
            "local",
            "unqualified",
            "Enter a server and a model, then check it.",
        )
    };
    if value.get("base_url").is_none() {
        value["base_url"] = json!("");
        value["model"] = json!("");
    }
    value
}

/// The status of every provider; the answer is kept for a few seconds.
pub async fn statuses(core: &Core) -> Vec<Value> {
    let kept = core
        .providers
        .cache
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let mut list = match kept {
        Some((at, list)) if at.elapsed() < STATUS_TTL => list,
        _ => {
            let (claude, codex) = tokio::join!(claude_status(core), codex_status(core));
            let list = vec![
                claude,
                codex,
                key_entry(core, "claude_api_key", ApiKey::Anthropic, "Anthropic"),
                key_entry(core, "codex_api_key", ApiKey::OpenAi, "OpenAI"),
            ];
            *core
                .providers
                .cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some((Instant::now(), list.clone()));
            list
        }
    };
    list.push(local_entry(core));
    list
}

/// Whether the chosen provider can run a build now, without a model call.
pub async fn usable(core: &Core, provider: Provider) -> bool {
    let id = provider_id(provider);
    statuses(core).await.iter().any(|p| {
        p["id"] == id
            && matches!(
                p["status"].as_str(),
                Some("signed_in" | "set" | "qualified")
            )
    })
}

#[must_use]
pub fn provider_id(provider: Provider) -> &'static str {
    match provider {
        Provider::Claude => "claude",
        Provider::Codex => "codex",
        Provider::ClaudeApiKey => "claude_api_key",
        Provider::CodexApiKey => "codex_api_key",
        Provider::Local => "local",
    }
}

// ---- sign-in ----

/// Starts `claude auth login` in a terminal the websocket relays.
pub async fn start_claude_login(core: &Core) -> ApiResult<Value> {
    let cfg = claude_auth(core, None);
    let terminal = agents::PtyLogin::start(&cfg, 100, 30).await.map_err(|e| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "login_failed",
            format!("Claude Code could not start its sign-in: {e}"),
        )
        .with_action(Action::op("Try again", "retry"))
    })?;
    core.providers.put_terminal(terminal);
    Ok(json!({"terminal": "api/providers/claude/terminal"}))
}

/// Starts the Codex device-code sign-in and watches it in the background.
pub async fn start_codex_login(core: &std::sync::Arc<Core>) -> ApiResult<Value> {
    let cfg = codex_config(
        core,
        CodexRoute::ChatGpt,
        core.cfg.agent_home(),
        None,
        String::new(),
        PROBE_TIMEOUT,
    );
    let fail = |message: String| {
        ApiError::new(StatusCode::BAD_GATEWAY, "login_failed", message)
            .with_action(Action::op("Try again", "retry"))
    };
    let mut login = CodexLogin::start(&cfg)
        .await
        .map_err(|e| fail(format!("Codex could not start its sign-in: {e}")))?;
    let device = match login.start_device_code().await {
        Ok(device) => device,
        Err(e) => {
            login.close().await;
            return Err(fail(format!(
                "ChatGPT would not start the device-code sign-in: {e} Check that device-code sign-in is on in your ChatGPT security settings."
            )));
        }
    };
    let cancel = CancellationToken::new();
    if let Some(old) = core
        .providers
        .codex_cancel
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .replace(cancel.clone())
    {
        old.cancel();
    }
    let watcher = core.clone();
    tokio::spawn(async move {
        let wait = async {
            while let Some(event) = login.next_event().await {
                match event {
                    LoginEvent::Completed { success, error, .. } => {
                        watcher.providers.emit(
                            "login",
                            json!({"provider": "codex", "success": success, "error": error}),
                        );
                        watcher.providers.forget_status();
                        return;
                    }
                    LoginEvent::Closed => return,
                    LoginEvent::Updated { .. } => {}
                }
            }
        };
        tokio::select! {
            () = cancel.cancelled() => {}
            _ = tokio::time::timeout(LOGIN_LIFETIME, wait) => {}
        }
        login.close().await;
    });
    Ok(json!({"verificationUrl": device.verification_url, "userCode": device.user_code}))
}

pub async fn logout(core: &Core, id: &str) -> ApiResult<()> {
    match id {
        "claude" => {
            claude_logout(&claude_auth(core, None))
                .await
                .map_err(|e| ApiError::internal(format!("Claude Code would not sign out: {e}")))?;
        }
        "codex" => {
            let cfg = codex_config(
                core,
                CodexRoute::ChatGpt,
                core.cfg.agent_home(),
                None,
                String::new(),
                PROBE_TIMEOUT,
            );
            let mut login = CodexLogin::start(&cfg)
                .await
                .map_err(|e| ApiError::internal(format!("Codex could not start: {e}")))?;
            let result = login.logout().await;
            login.close().await;
            result.map_err(|e| ApiError::internal(format!("Codex would not sign out: {e}")))?;
        }
        "local" => {
            core.qualifier.clear();
            core.providers.forget_check();
        }
        _ => {
            return Err(ApiError::bad_request(
                "no_sign_in",
                "Keys are removed in the add-on options.",
            ));
        }
    }
    core.providers.forget_status();
    Ok(())
}

// ---- the sign-in test ----

/// `{ok, message}` from the sign-in test of the provider `id`.
pub async fn test(core: &Core, id: &str) -> ApiResult<Value> {
    let outcome = match id {
        "claude" => claude_signin_test(&claude_auth(core, None), TEST_TIMEOUT)
            .await
            .map(|t| (t.passed, t.detail)),
        "claude_api_key" => {
            let Some(key) = core.cfg.api_key(ApiKey::Anthropic) else {
                return Ok(
                    json!({"ok": false, "message": "No Anthropic key is set in the add-on options."}),
                );
            };
            claude_signin_test(&claude_auth(core, Some(key)), TEST_TIMEOUT)
                .await
                .map(|t| (t.passed, t.detail))
        }
        "codex" | "codex_api_key" => {
            let route = if id == "codex" {
                CodexRoute::ChatGpt
            } else if let Some(key) = core.cfg.api_key(ApiKey::OpenAi) {
                CodexRoute::ApiKey(key)
            } else {
                return Ok(
                    json!({"ok": false, "message": "No OpenAI key is set in the add-on options."}),
                );
            };
            let cfg = codex_config(
                core,
                route,
                core.cfg.agent_home(),
                None,
                String::new(),
                TEST_TIMEOUT,
            );
            codex_signin_test(&cfg).await.map(|t| (t.passed, t.detail))
        }
        "local" => {
            return Ok(match core.qualifier.qualified() {
                Some(q) if core.qualifier.reachable().await => {
                    json!({"ok": true, "message": q.summary})
                }
                Some(_) => json!({"ok": false, "message": "The model server did not answer."}),
                None => json!({"ok": false, "message": "Check the model first."}),
            });
        }
        _ => {
            return Err(ApiError::not_found(
                "no_provider",
                "The builder has no such provider.",
            ));
        }
    };
    core.providers.forget_status();
    let (ok, message) = match outcome {
        Ok((true, _)) => (true, "The sign-in works.".to_owned()),
        Ok((false, detail)) => (false, detail),
        Err(e) => (false, format!("The sign-in test could not run: {e}")),
    };
    if ok {
        mark_first_run_done(core).await;
    }
    Ok(json!({"ok": ok, "message": message}))
}

fn first_run_marker(core: &Core) -> PathBuf {
    core.store.root().join("first-run-done")
}

async fn mark_first_run_done(core: &Core) {
    // Without the marker the first-run sheet opens again, which is harmless.
    let marker = first_run_marker(core);
    let _ = rootfs::blocking::run(move || rootfs::local::write(marker, b"1")).await;
}

pub async fn first_run(core: &Core) -> bool {
    let marker = first_run_marker(core);
    rootfs::blocking::run(move || !rootfs::local::exists(marker))
        .await
        .unwrap_or(false)
}

// ---- local model ----

/// Starts a qualification and returns its id; progress comes over the provider events and is
/// kept for the provider entry. A second check while one runs is refused. When the check ends
/// Home Assistant is notified.
///
/// # Errors
/// The settings cannot be read, or a check is already running.
pub async fn start_qualification(
    core: &std::sync::Arc<Core>,
    base_url: String,
    model: String,
) -> ApiResult<Value> {
    let settings = core.load_settings().await?;
    if !core.providers.begin_check(&base_url, &model) {
        return Err(ApiError::conflict(
            "check_running",
            "A check of the local model is already running. It goes on in the background, and Home Assistant notifies you when it ends.",
        ));
    }
    core.providers.forget_status();
    let dismissing = core.clone();
    // Dismissed apart from the run, and before its own notification can be made.
    let dismissed = tokio::spawn(async move {
        if let Err(e) = dismissing.ha.dismiss(CHECK_NOTICE).await {
            tracing::debug!("the last check's notification could not be dismissed: {e}");
        }
    });
    let shown = model.clone();
    let id = uuid::Uuid::new_v4().to_string();
    let request = QualifyRequest {
        base_url,
        model,
        rounds: settings.rounds,
        api_key: core.cfg.api_key(ApiKey::Local),
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let worker = core.clone();
    tokio::spawn(async move {
        worker.qualifier.qualify(request, tx).await;
    });
    let hub = core.clone();
    tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            hub.providers.check_event(&event);
            match event {
                QualifyEvent::Line { line, ok } => hub
                    .providers
                    .emit("qualify", json!({"line": line, "ok": ok})),
                QualifyEvent::Working { text } => {
                    hub.providers.emit("qualify", json!({"working": text}));
                }
                QualifyEvent::Done {
                    ok,
                    summary,
                    advice,
                } => {
                    let end = CheckEnd {
                        ok,
                        summary,
                        advice,
                    };
                    let _ = dismissed.await;
                    check_ended(&hub, &shown, &end).await;
                    // The verdict is the last event.
                    return;
                }
            }
        }
        // The run ended without a verdict (it panicked): the check is not left running.
        if let Some(end) = hub.providers.check_stopped() {
            let _ = dismissed.await;
            check_ended(&hub, &shown, &end).await;
        }
    });
    Ok(json!({"qualification_id": id}))
}

/// Tells the page and Home Assistant that the check ended. A notification that cannot be made
/// is logged and changes nothing else.
async fn check_ended(core: &Core, model: &str, end: &CheckEnd) {
    core.providers.forget_status();
    core.providers.emit(
        "qualify",
        json!({"done": true, "ok": end.ok, "summary": end.summary, "advice": end.advice, "model": model}),
    );
    if let Err(e) = core.ha.notify(CHECK_NOTICE, &notice_text(model, end)).await {
        tracing::warn!("Home Assistant could not be told that the model check ended: {e}");
    }
}

/// The model Codex runs against, when the local route is chosen and qualified.
#[must_use]
pub fn local_model(core: &Core) -> Option<LocalModel> {
    core.qualifier.qualified().map(|q| LocalModel {
        base_url: q.base_url,
        model: q.model,
        context_window: q.context_window,
        api_key: core.cfg.api_key(ApiKey::Local),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qualifier::LocalStatus;
    use async_trait::async_trait;
    use tokio::sync::mpsc::UnboundedSender;

    /// A qualifier whose last check refused the model.
    struct Refused;

    #[async_trait]
    impl Qualifier for Refused {
        fn qualified(&self) -> Option<LocalStatus> {
            None
        }
        fn entered(&self) -> Option<(String, String)> {
            Some(("http://models.example/v1".into(), "coder:30b".into()))
        }
        fn refusal(&self) -> Option<String> {
            Some("Refused. The server does not have this model.".into())
        }
        fn advice(&self) -> Vec<String> {
            vec!["Enter the model's name exactly as the server lists it.".into()]
        }
        async fn qualify(&self, _: QualifyRequest, _: UnboundedSender<QualifyEvent>) {}
        fn clear(&self) {}
    }

    fn line(text: &str, ok: bool) -> QualifyEvent {
        QualifyEvent::Line {
            line: text.into(),
            ok,
        }
    }

    fn done(summary: &str, advice: &[&str]) -> QualifyEvent {
        QualifyEvent::Done {
            ok: false,
            summary: summary.into(),
            advice: advice.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    #[test]
    fn the_check_is_kept_from_start_through_its_steps_and_lines_to_its_end() {
        let hub = ProviderHub::new();
        assert!(hub.check().is_none(), "no check before one starts");
        assert!(hub.begin_check("http://models.example/v1", "coder:30b"));
        assert!(
            !hub.begin_check("http://other.example/v1", "other"),
            "a second check is refused while one runs"
        );
        hub.check_event(&QualifyEvent::Working {
            text: "Reading the server's context window".into(),
        });
        hub.check_event(&line(
            "pass  context window 65,536 tokens (32,000 needed)",
            true,
        ));
        hub.check_event(&QualifyEvent::Working {
            text: "Tool-call probe 7 of 20".into(),
        });
        let check = hub.check().unwrap();
        assert!(check.running());
        assert_eq!(check.model, "coder:30b");
        assert_eq!(check.working.as_deref(), Some("Tool-call probe 7 of 20"));
        assert_eq!(check.lines.len(), 1);

        hub.check_event(&done(
            "Refused. Unreliable tool calls.",
            &["Choose a model."],
        ));
        let check = hub.check().unwrap();
        assert!(!check.running());
        assert_eq!(check.working, None, "no step shows once it ended");
        let end = check.end.unwrap();
        assert_eq!(end.summary, "Refused. Unreliable tool calls.");
        assert_eq!(end.advice, ["Choose a model."]);

        hub.check_event(&line("late", true));
        assert_eq!(
            hub.check().unwrap().lines.len(),
            1,
            "an ended check is fixed"
        );
        assert!(
            hub.begin_check("http://models.example/v1", "coder:30b"),
            "a new check may start once it ended"
        );
        assert!(hub.check().unwrap().lines.is_empty());
    }

    #[test]
    fn a_run_that_ends_without_a_verdict_is_not_left_running() {
        let hub = ProviderHub::new();
        assert!(hub.check_stopped().is_none());
        hub.begin_check("http://models.example/v1", "coder:30b");
        hub.check_event(&line("pass  Responses API offered", true));
        let end = hub.check_stopped().expect("it was running");
        assert!(!end.ok);
        assert!(!hub.check().unwrap().running());
        assert!(hub.check_stopped().is_none(), "only once");
    }

    #[test]
    fn a_running_check_is_not_forgotten_and_an_ended_one_is() {
        let hub = ProviderHub::new();
        hub.begin_check("http://models.example/v1", "coder:30b");
        hub.forget_check();
        assert!(hub.check().is_some());
        hub.check_event(&done("Refused.", &[]));
        hub.forget_check();
        assert!(hub.check().is_none());
    }

    #[test]
    fn the_local_entry_shows_the_check_while_it_runs_and_its_result_after() {
        let mut check = LocalCheck::new("http://models.example/v1", "coder:30b");
        check.apply(&QualifyEvent::Working {
            text: "Tool-call probe 7 of 20".into(),
        });
        check.apply(&line("pass  Responses API offered", true));
        let running = local_entry_of(&Refused, Some(&check));
        assert_eq!(running["status"], "checking");
        assert_eq!(running["model"], "coder:30b");
        assert_eq!(running["check"]["running"], true);
        assert_eq!(running["check"]["working"], "Tool-call probe 7 of 20");
        assert_eq!(
            running["check"]["lines"][0]["line"],
            "pass  Responses API offered"
        );
        assert_eq!(running["check"]["lines"][0]["ok"], true);
        assert!(running["check"]["elapsed_secs"].is_u64());

        check.apply(&done(
            "Refused. The server does not have this model.",
            &["Enter the model's name exactly as the server lists it."],
        ));
        let ended = local_entry_of(&Refused, Some(&check));
        assert_eq!(ended["status"], "refused");
        assert_eq!(ended["check"]["running"], false);
        assert_eq!(ended["check"]["ok"], false);
        assert_eq!(
            ended["check"]["summary"],
            "Refused. The server does not have this model."
        );
        assert_eq!(
            ended["check"]["advice"][0],
            "Enter the model's name exactly as the server lists it."
        );

        // After a restart no check is kept: the stored refusal shows, with its advice.
        let restarted = local_entry_of(&Refused, None);
        assert_eq!(restarted["status"], "refused");
        assert!(restarted.get("check").is_none());
        assert_eq!(
            restarted["advice"][0],
            "Enter the model's name exactly as the server lists it."
        );
    }

    #[test]
    fn the_notification_names_the_model_the_result_and_the_first_advice() {
        let end = CheckEnd {
            ok: false,
            summary: "Refused. A window this small cannot hold a build.".into(),
            advice: vec![
                "Start vLLM with --max-model-len 32768.".into(),
                "Second.".into(),
            ],
        };
        assert_eq!(
            notice_text("coder:30b", &end),
            "The check of the local model coder:30b has ended. Refused. A window this small cannot hold a build. What to do: Start vLLM with --max-model-len 32768."
        );
        let long = CheckEnd {
            ok: false,
            summary: "é".repeat(3000),
            advice: Vec::new(),
        };
        let text = notice_text("m", &long);
        assert!(text.len() <= NOTICE_MAX && !text.contains("What to do"));
    }
}
