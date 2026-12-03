//! Sign-in for both providers. The builder never opens a credential file and never prints a
//! token: Claude Code signs in under a terminal whose bytes it only relays, Codex through its
//! app-server's device-code login. State comes from `claude auth status` and `account/read`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt as _;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::approval::Phase;
use crate::claude::build_env;
use crate::codex::{CodexConfig, CodexSession, handshake};
use crate::context::{AppInfo, RunContext, RunSpec};
use crate::error::{Error, Result};
use crate::event::{AgentEvent, TurnStatus};
use crate::rpc::{Incoming, Rpc};
use crate::session::{
    AgentSession, ProcessSpec, RunAs, check_run_as, own_child, spawn_process, supervise_spec,
    tail_stderr, wind_down,
};

const READY_PROMPT: &str = "Reply with the single word ready.";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The result of a sign-in test: whether the agent answered, and a sentence for the person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SignInTest {
    pub passed: bool,
    pub detail: String,
}

// ---- Claude Code ----

#[derive(Debug, Clone)]
pub struct ClaudeAuthConfig {
    pub binary: PathBuf,
    pub home: PathBuf,
    /// `CLAUDE_CONFIG_DIR`.
    pub config_dir: PathBuf,
    pub run_as: Option<RunAs>,
    /// The API key of the key route, given to the sign-in test only; the status and sign-in
    /// commands of a signed-in plan run without it.
    pub api_key: Option<String>,
}

/// `authMethod` of `claude auth status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMethod {
    None,
    ClaudeAi,
    OauthToken,
    ApiKey,
    ApiKeyHelper,
    ThirdParty,
    Other(String),
}

impl AuthMethod {
    fn parse(text: &str) -> Self {
        match text {
            "none" => Self::None,
            "claude.ai" => Self::ClaudeAi,
            "oauth_token" => Self::OauthToken,
            "api_key" => Self::ApiKey,
            "api_key_helper" => Self::ApiKeyHelper,
            "third_party" => Self::ThirdParty,
            other => Self::Other(other.to_owned()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClaudeAuthStatus {
    pub logged_in: bool,
    pub method: AuthMethod,
}

fn auth_spec(cfg: &ClaudeAuthConfig, args: &[&str]) -> ProcessSpec {
    ProcessSpec {
        program: cfg.binary.clone(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        env: build_env(&cfg.home, &cfg.config_dir, cfg.api_key.as_deref()),
        cwd: cfg.home.clone(),
        run_as: cfg.run_as,
    }
}

/// Runs a short CLI command with its input closed; returns the exit code and stdout.
pub(crate) async fn run_to_end(
    spec: &ProcessSpec,
    timeout: Duration,
) -> Result<(Option<i32>, String)> {
    let mut child = spawn_process(spec).await?;
    drop(child.stdin.take());
    let mut stdout = child.stdout.take().ok_or(Error::Closed)?;
    let _tail = tail_stderr(child.stderr.take().ok_or(Error::Closed)?);
    let work = async {
        let mut out = String::new();
        stdout.read_to_string(&mut out).await?;
        let status = child.wait().await?;
        Ok::<_, Error>((status.code(), out))
    };
    tokio::time::timeout(timeout, work)
        .await
        .map_err(|_| Error::Timeout(timeout))?
}

/// `claude auth status`: only whether it is signed in and by which method is kept.
///
/// # Errors
/// The CLI cannot be run or its answer is not JSON.
pub async fn claude_auth_status(cfg: &ClaudeAuthConfig) -> Result<ClaudeAuthStatus> {
    let (code, out) = run_to_end(&auth_spec(cfg, &["auth", "status"]), REQUEST_TIMEOUT).await?;
    let value: Value = serde_json::from_str(out.trim())
        .map_err(|_| Error::Protocol("claude auth status did not answer with JSON".into()))?;
    let method = AuthMethod::parse(
        value
            .get("authMethod")
            .and_then(Value::as_str)
            .unwrap_or("none"),
    );
    Ok(ClaudeAuthStatus {
        logged_in: code == Some(0) && method != AuthMethod::None,
        method,
    })
}

/// `claude auth logout`.
///
/// # Errors
/// The CLI cannot be run or exits with an error.
pub async fn claude_logout(cfg: &ClaudeAuthConfig) -> Result<()> {
    let (code, _) = run_to_end(&auth_spec(cfg, &["auth", "logout"]), REQUEST_TIMEOUT).await?;
    if code == Some(0) {
        Ok(())
    } else {
        Err(Error::Unavailable(
            "claude auth logout did not succeed".into(),
        ))
    }
}

/// The sign-in test of section 10: no tools, no MCP; passes when `result` contains `ready`
/// and `is_error` is false. It sends one model prompt, the one the test specifies.
///
/// # Errors
/// The CLI cannot be run or times out.
pub async fn claude_signin_test(cfg: &ClaudeAuthConfig, timeout: Duration) -> Result<SignInTest> {
    let args = signin_test_args();
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let (_, out) = run_to_end(&auth_spec(cfg, &refs), timeout).await?;
    Ok(judge_claude_test(&out))
}

/// The command line of Claude Code's sign-in test.
#[must_use]
pub fn signin_test_args() -> Vec<String> {
    [
        "-p",
        "--output-format",
        "json",
        "--tools",
        "",
        "--strict-mcp-config",
        "--no-session-persistence",
        READY_PROMPT,
    ]
    .map(str::to_owned)
    .to_vec()
}

fn judge_claude_test(out: &str) -> SignInTest {
    let parsed: Option<Value> = serde_json::from_str(out.trim()).ok();
    let result = match &parsed {
        Some(Value::Array(items)) => items.iter().rev().find(|i| i["type"] == "result").cloned(),
        other => other.clone(),
    };
    let Some(result) = result else {
        return SignInTest {
            passed: false,
            detail: "Claude Code gave no answer.".into(),
        };
    };
    let is_error = result
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let said = result
        .get("result")
        .and_then(Value::as_str)
        .is_some_and(|r| r.to_lowercase().contains("ready"));
    if !is_error && said {
        SignInTest {
            passed: true,
            detail: "Claude Code answered.".into(),
        }
    } else {
        SignInTest {
            passed: false,
            detail: "Claude Code did not answer as expected.".into(),
        }
    }
}

/// The process `claude auth login --claudeai` runs as: the user and the sweep are the agent
/// row's in the programs table, as for every other agent process.
///
/// # Errors
/// The configuration names a user other than the table's agent.
pub fn login_spec(cfg: &ClaudeAuthConfig) -> Result<supervise::Spec> {
    let mut process = ProcessSpec {
        args: ["auth", "login", "--claudeai"].map(str::to_owned).to_vec(),
        env: build_env(&cfg.home, &cfg.config_dir, None),
        ..auth_spec(cfg, &[])
    };
    process.env.push(("TERM".into(), "xterm-256color".into()));
    check_run_as(&process)?;
    Ok(supervise_spec(&process))
}

/// A terminal sign-in: bytes of the terminal go out through `output`, the person's keystrokes
/// come in through `input`. Nothing that passes is logged or parsed here.
pub struct PtyLogin {
    pub input: mpsc::Sender<Vec<u8>>,
    pub output: mpsc::Receiver<Vec<u8>>,
    /// The exit code, when the CLI ends.
    pub done: oneshot::Receiver<Option<i32>>,
    master: Box<dyn supervise::MasterPty + Send>,
    killer: supervise::Killer,
}

impl PtyLogin {
    /// Starts `claude auth login --claudeai` in a terminal of this size.
    ///
    /// # Errors
    /// The terminal or the CLI cannot be started.
    pub async fn start(cfg: &ClaudeAuthConfig, cols: u16, rows: u16) -> Result<Self> {
        let spec = login_spec(cfg)?;
        let supervise::Pty { master, mut child } = supervise::spawn_pty(&spec, cols, rows)
            .await
            .map_err(|source| Error::Spawn {
                program: cfg.binary.display().to_string(),
                source,
            })?;
        let killer = child.killer();
        let mut reader = master
            .try_clone_reader()
            .map_err(|e| Error::Unavailable(format!("could not read the terminal: {e}")))?;
        let mut writer = master
            .take_writer()
            .map_err(|e| Error::Unavailable(format!("could not write the terminal: {e}")))?;

        let (out_tx, output) = mpsc::channel::<Vec<u8>>(64);
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = std::io::Read::read(&mut reader, &mut buf) {
                if n == 0 || out_tx.blocking_send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let (input, mut in_rx) = mpsc::channel::<Vec<u8>>(64);
        std::thread::spawn(move || {
            while let Some(bytes) = in_rx.blocking_recv() {
                if std::io::Write::write_all(&mut writer, &bytes).is_err()
                    || std::io::Write::flush(&mut writer).is_err()
                {
                    break;
                }
            }
        });
        let (done_tx, done) = oneshot::channel();
        std::thread::spawn(move || {
            let code = child.wait().ok().flatten();
            let _ = done_tx.send(code);
            // The program has ended: whatever it left running goes too.
            child.end_blocking();
        });
        Ok(Self {
            input,
            output,
            done,
            master,
            killer,
        })
    }

    /// Tells the terminal its new size.
    pub fn resize(&self, cols: u16, rows: u16) {
        let _ = self.master.resize(supervise::PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        });
    }

    /// Ends the sign-in.
    pub fn cancel(&mut self) {
        self.killer.kill();
    }
}

impl Drop for PtyLogin {
    fn drop(&mut self) {
        self.killer.kill();
    }
}

// ---- Codex ----

/// What the person does to finish a Codex sign-in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeviceCode {
    pub login_id: String,
    pub verification_url: String,
    pub user_code: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CodexAccount {
    pub signed_in: bool,
    /// `chatgpt` or `apiKey` when signed in.
    pub kind: Option<String>,
    pub plan: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LoginEvent {
    Completed {
        login_id: String,
        success: bool,
        error: Option<String>,
    },
    Updated {
        auth_mode: Option<String>,
        plan: Option<String>,
    },
    Closed,
}

/// An app-server kept only for signing in and out.
pub struct CodexLogin {
    rpc: Arc<Rpc>,
    events: mpsc::UnboundedReceiver<LoginEvent>,
    kill: Option<oneshot::Sender<()>>,
    owner: JoinHandle<()>,
}

impl CodexLogin {
    /// Starts the app-server for `cfg` (which carries no builder server) and handshakes.
    ///
    /// # Errors
    /// The program cannot be started or does not answer.
    pub async fn start(cfg: &CodexConfig) -> Result<Self> {
        let mut spec = crate::features::limited_spec(cfg).await?;
        spec.cwd.clone_from(&cfg.home);
        let mut child = spawn_process(&spec).await?;
        let stdin = child.stdin.take().ok_or(Error::Closed)?;
        let stdout = child.stdout.take().ok_or(Error::Closed)?;
        let _tail = tail_stderr(child.stderr.take().ok_or(Error::Closed)?);
        let rpc = Rpc::new(stdin);
        let (tx, events) = mpsc::unbounded_channel();
        let (line_rpc, close_rpc, close_tx) = (rpc.clone(), rpc.clone(), tx.clone());
        let (owner, kill) = own_child(
            child,
            stdout,
            move |line| {
                if let Some(Incoming::Notification { method, params }) = line_rpc.dispatch(&line)
                    && let Some(event) = login_event(&method, &params)
                {
                    let _ = tx.send(event);
                }
            },
            move |_| {
                close_rpc.fail_pending();
                let _ = close_tx.send(LoginEvent::Closed);
            },
        );
        let mut login = Self {
            rpc,
            events,
            kill: Some(kill),
            owner,
        };
        if let Err(error) = handshake(&login.rpc, &cfg.app_version).await {
            login.close().await;
            return Err(error);
        }
        Ok(login)
    }

    /// `account/read`: whether Codex is signed in. The email is not kept.
    ///
    /// # Errors
    /// The app-server does not answer.
    pub async fn account(&self) -> Result<CodexAccount> {
        let reply = self
            .rpc
            .request("account/read", json!({}), REQUEST_TIMEOUT)
            .await?;
        let account = reply.get("account").filter(|a| !a.is_null());
        Ok(CodexAccount {
            signed_in: account.is_some(),
            kind: account
                .and_then(|a| a.get("type"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            plan: account
                .and_then(|a| a.get("planType"))
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }

    /// Begins the device-code sign-in.
    ///
    /// # Errors
    /// Codex refuses, such as when device-code sign-in is off in the person's `ChatGPT`
    /// security settings.
    pub async fn start_device_code(&self) -> Result<DeviceCode> {
        let reply = self
            .rpc
            .request(
                "account/login/start",
                json!({"type": "chatgptDeviceCode"}),
                REQUEST_TIMEOUT,
            )
            .await?;
        let field = |key: &str| {
            reply
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| Error::Protocol(format!("the device code reply has no {key}")))
        };
        Ok(DeviceCode {
            login_id: field("loginId")?,
            verification_url: field("verificationUrl")?,
            user_code: field("userCode")?,
        })
    }

    /// The next login notification; `Closed` is the last.
    pub async fn next_event(&mut self) -> Option<LoginEvent> {
        self.events.recv().await
    }

    /// `account/logout`.
    ///
    /// # Errors
    /// The app-server does not answer.
    pub async fn logout(&self) -> Result<()> {
        self.rpc
            .request("account/logout", json!({}), REQUEST_TIMEOUT)
            .await?;
        Ok(())
    }

    pub async fn close(&mut self) {
        self.rpc.close_input().await;
        wind_down(&mut self.owner, &mut self.kill, Duration::from_secs(5)).await;
    }
}

fn login_event(method: &str, params: &Value) -> Option<LoginEvent> {
    let text = |key: &str| params.get(key).and_then(Value::as_str).map(str::to_owned);
    match method {
        "account/login/completed" => Some(LoginEvent::Completed {
            login_id: text("loginId").unwrap_or_default(),
            success: params
                .get("success")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            error: text("error"),
        }),
        "account/updated" => Some(LoginEvent::Updated {
            auth_mode: text("authMode"),
            plan: text("planType"),
        }),
        _ => None,
    }
}

/// The sign-in test for Codex: an ephemeral thread with no builder server, one turn asking
/// for the word `ready`. It sends the one model prompt the test specifies.
///
/// # Errors
/// The app-server cannot be started or refuses a request.
pub async fn codex_signin_test(cfg: &CodexConfig) -> Result<SignInTest> {
    let mut cfg = cfg.clone();
    cfg.mcp = None;
    // The agent's home is the agent's: the builder never opens it, only starts Codex in it.
    let ctx = RunContext::new(RunSpec {
        tree: std::sync::Arc::new(crate::context::Unopened::new(cfg.workspace.clone())),
        phase: Phase::Plan,
        app: AppInfo::default(),
        checks: None,
    });
    let mut session = CodexSession::start(&cfg, &ctx).await?;
    let outcome = async {
        session.send_round(READY_PROMPT).await?;
        let mut said = false;
        while let Some(event) = session.next_event().await {
            match event {
                AgentEvent::Text { text } => said |= text.to_lowercase().contains("ready"),
                AgentEvent::TurnEnded(end) => {
                    return Ok(end.status == TurnStatus::Completed && said);
                }
                _ => {}
            }
        }
        Ok::<bool, Error>(false)
    }
    .await;
    session.close().await;
    let passed = outcome?;
    Ok(SignInTest {
        passed,
        detail: if passed {
            "Codex answered.".into()
        } else {
            "Codex did not answer as expected.".into()
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_signin_test_command_has_no_tools_and_no_mcp() {
        let args = signin_test_args();
        let at = args.iter().position(|a| a == "--tools").unwrap();
        assert_eq!(args[at + 1], "");
        assert!(args.contains(&"--strict-mcp-config".to_owned()));
        assert!(!args.iter().any(|a| a == "--mcp-config"));
        assert_eq!(args.last().unwrap(), READY_PROMPT);
    }

    #[test]
    fn judges_the_claude_test_answer() {
        let ok = r#"{"type":"result","is_error":false,"result":"Ready."}"#;
        assert!(judge_claude_test(ok).passed);
        let array = r#"[{"type":"system"},{"type":"result","is_error":false,"result":"ready"}]"#;
        assert!(judge_claude_test(array).passed);
        for bad in [
            r#"{"type":"result","is_error":true,"result":"ready"}"#,
            r#"{"type":"result","is_error":false,"result":"no"}"#,
            "not json",
        ] {
            assert!(!judge_claude_test(bad).passed, "{bad}");
        }
    }

    #[test]
    fn parses_auth_methods() {
        assert_eq!(AuthMethod::parse("claude.ai"), AuthMethod::ClaudeAi);
        assert_eq!(AuthMethod::parse("none"), AuthMethod::None);
        assert_eq!(AuthMethod::parse("zzz"), AuthMethod::Other("zzz".into()));
    }

    #[test]
    fn the_login_events_are_the_documented_notifications() {
        let done = login_event(
            "account/login/completed",
            &json!({"loginId": "l", "success": true, "error": null}),
        );
        assert_eq!(
            done,
            Some(LoginEvent::Completed {
                login_id: "l".into(),
                success: true,
                error: None
            })
        );
        let updated = login_event(
            "account/updated",
            &json!({"authMode": "chatgpt", "planType": "plus"}),
        );
        assert_eq!(
            updated,
            Some(LoginEvent::Updated {
                auth_mode: Some("chatgpt".into()),
                plan: Some("plus".into())
            })
        );
        assert_eq!(login_event("turn/started", &json!({})), None);
    }
}
