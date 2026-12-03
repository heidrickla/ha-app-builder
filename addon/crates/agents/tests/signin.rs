//! Sign-in for both providers against the fake agents. No model is prompted and no sign-in
//! is started: the fakes answer from fixtures.
#![allow(clippy::disallowed_methods)]

mod common;

use std::time::Duration;

use agents::{
    AuthMethod, ClaudeAuthConfig, CodexConfig, CodexLogin, CodexRoute, LoginEvent,
    claude_auth_status, claude_logout, claude_signin_test, codex_signin_test,
};
use common::{Dirs, fake_claude, fake_codex};
use serde_json::{Value, json};

fn claude_auth(dirs: &Dirs) -> ClaudeAuthConfig {
    ClaudeAuthConfig {
        binary: fake_claude(),
        home: dirs.home.clone(),
        config_dir: dirs.config.clone(),
        run_as: None,
        api_key: None,
    }
}

fn codex(dirs: &Dirs) -> CodexConfig {
    CodexConfig {
        binary: fake_codex(),
        workspace: dirs.workspace.clone(),
        home: dirs.home.clone(),
        codex_home: dirs.config.clone(),
        run_dir: dirs.run.clone(),
        route: CodexRoute::ChatGpt,
        client_id: String::new(),
        mcp: None,
        instructions: String::new(),
        model: None,
        app_version: "0.1.0".into(),
        run_as: None,
        turn_timeout: Duration::from_secs(30),
    }
}

#[tokio::test]
async fn claude_auth_status_reads_the_auth_method() {
    let dirs = Dirs::new();
    for (method, logged_in, expected) in [
        ("claude.ai", true, AuthMethod::ClaudeAi),
        ("api_key", true, AuthMethod::ApiKey),
        ("none", false, AuthMethod::None),
    ] {
        dirs.fixture("fake-claude.json", &json!({"auth_method": method}));
        let status = claude_auth_status(&claude_auth(&dirs)).await.unwrap();
        assert_eq!((status.logged_in, status.method), (logged_in, expected));
    }
}

#[tokio::test]
async fn claude_logout_runs_the_logout_command() {
    let dirs = Dirs::new();
    claude_logout(&claude_auth(&dirs)).await.unwrap();
    assert_eq!(dirs.read("logged-out"), "1");
}

#[tokio::test]
async fn the_claude_signin_test_passes_on_ready_and_fails_otherwise() {
    let dirs = Dirs::new();
    dirs.fixture(
        "fake-claude.json",
        &json!({"signin_result": {"type": "result", "is_error": false, "result": "ready"}}),
    );
    let ok = claude_signin_test(&claude_auth(&dirs), Duration::from_secs(30))
        .await
        .unwrap();
    assert!(ok.passed, "{ok:?}");
    let args: Vec<String> = serde_json::from_str(&dirs.read("args.json")).unwrap();
    assert_eq!(args.last().unwrap(), "Reply with the single word ready.");
    assert!(args.contains(&"--strict-mcp-config".to_owned()));
    let at = args.iter().position(|a| a == "--tools").unwrap();
    assert_eq!(args[at + 1], "", "no tools");

    dirs.fixture(
        "fake-claude.json",
        &json!({"signin_result": {"type": "result", "is_error": true, "result": "Not logged in"}}),
    );
    let bad = claude_signin_test(&claude_auth(&dirs), Duration::from_secs(30))
        .await
        .unwrap();
    assert!(!bad.passed);
}

/// The terminal sign-in relays bytes both ways; the fake prints a URL and reads one line.
#[tokio::test]
async fn the_terminal_signin_relays_bytes_in_both_directions() {
    let dirs = Dirs::new();
    let mut login = agents::PtyLogin::start(&claude_auth(&dirs), 100, 30)
        .await
        .unwrap();
    let mut seen = Vec::new();
    let prompt = tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(chunk) = login.output.recv().await {
            seen.extend_from_slice(&chunk);
            if String::from_utf8_lossy(&seen).contains("Paste code here if prompted") {
                return true;
            }
        }
        false
    })
    .await
    .unwrap();
    assert!(prompt, "{}", String::from_utf8_lossy(&seen));
    assert!(String::from_utf8_lossy(&seen).contains("https://example.test/oauth/authorize"));

    login
        .input
        .send(b"code-from-the-browser\r".to_vec())
        .await
        .unwrap();
    let code = tokio::time::timeout(Duration::from_secs(20), &mut login.done)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(code, Some(0));
    while let Ok(chunk) = login.output.try_recv() {
        seen.extend_from_slice(&chunk);
    }
    while let Some(chunk) = tokio::time::timeout(Duration::from_millis(500), login.output.recv())
        .await
        .ok()
        .flatten()
    {
        seen.extend_from_slice(&chunk);
    }
    assert!(String::from_utf8_lossy(&seen).contains("Login successful"));
    assert_eq!(dirs.read("login-received.txt"), "code-from-the-browser");
}

#[tokio::test]
async fn the_device_code_sign_in_gives_the_url_and_code_and_reports_completion() {
    let dirs = Dirs::new();
    dirs.fixture("fake-codex.json", &json!({
        "account": null,
        "device_code": {"loginId": "login-1", "verificationUrl": "https://example.test/device", "userCode": "ABCD-EFGH"},
        "login_succeeds": true
    }));
    let mut login = CodexLogin::start(&codex(&dirs)).await.unwrap();
    assert!(!login.account().await.unwrap().signed_in);
    let code = login.start_device_code().await.unwrap();
    assert_eq!(
        (
            code.login_id.as_str(),
            code.verification_url.as_str(),
            code.user_code.as_str()
        ),
        ("login-1", "https://example.test/device", "ABCD-EFGH")
    );
    assert_eq!(
        dirs.read_lines("login.jsonl")[0],
        json!({"type": "chatgptDeviceCode"})
    );
    let first = login.next_event().await.unwrap();
    assert_eq!(
        first,
        LoginEvent::Completed {
            login_id: "login-1".into(),
            success: true,
            error: None
        }
    );
    let second = login.next_event().await.unwrap();
    assert_eq!(
        second,
        LoginEvent::Updated {
            auth_mode: Some("chatgpt".into()),
            plan: Some("plus".into())
        }
    );
    let account = login.account().await.unwrap();
    assert!(account.signed_in);
    assert_eq!(
        (account.kind.as_deref(), account.plan.as_deref()),
        (Some("chatgpt"), Some("plus"))
    );

    login.logout().await.unwrap();
    assert!(!login.account().await.unwrap().signed_in);
    login.close().await;
    assert_eq!(login.next_event().await, Some(LoginEvent::Closed));
}

#[tokio::test]
async fn a_failed_device_code_sign_in_says_why() {
    let dirs = Dirs::new();
    dirs.fixture("fake-codex.json", &json!({
        "account": null,
        "device_code": {"loginId": "l2", "verificationUrl": "https://example.test/device", "userCode": "X"},
        "login_succeeds": false
    }));
    let mut login = CodexLogin::start(&codex(&dirs)).await.unwrap();
    login.start_device_code().await.unwrap();
    let event = login.next_event().await.unwrap();
    assert_eq!(
        event,
        LoginEvent::Completed {
            login_id: "l2".into(),
            success: false,
            error: Some("device code expired".into())
        }
    );
    login.close().await;
}

#[tokio::test]
async fn the_login_session_carries_no_builder_server() {
    let dirs = Dirs::new();
    dirs.fixture("fake-codex.json", &json!({"account": null}));
    let mut login = CodexLogin::start(&codex(&dirs)).await.unwrap();
    login.close().await;
    let args = dirs.read("args.json");
    assert!(!args.contains("mcp_servers"));
    assert!(args.contains("features.shell_tool=false"));
}

#[tokio::test]
async fn the_codex_signin_test_passes_on_ready() {
    let dirs = Dirs::new();
    let turn_done = json!({"notify": {"method": "turn/completed", "params": {"turn": {"id": "turn_1", "status": "completed"}}}});
    let said = |text: &str| json!({"notify": {"method": "item/completed", "params": {"item": {"type": "agentMessage", "id": "m", "text": text}}}});
    let fixture = |text: &str| -> Value {
        json!({"account": {"type": "chatgpt", "planType": "plus"}, "turns": [[said(text), turn_done.clone()]]})
    };
    dirs.fixture("fake-codex.json", &fixture("Ready."));
    let ok = codex_signin_test(&codex(&dirs)).await.unwrap();
    assert!(ok.passed, "{ok:?}");
    let thread = &dirs.read_lines("thread-params.jsonl")[0];
    assert_eq!(thread["ephemeral"], true);
    assert!(
        !dirs.read("args.json").contains("mcp_servers"),
        "no builder server in the test"
    );
    let turn = &dirs.read_lines("turns.jsonl")[0];
    assert_eq!(
        turn["input"][0]["text"],
        "Reply with the single word ready."
    );

    dirs.fixture("fake-codex.json", &fixture("Hello"));
    let bad = codex_signin_test(&codex(&dirs)).await.unwrap();
    assert!(!bad.passed);
}
