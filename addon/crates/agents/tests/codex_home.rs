//! `CODEX_HOME/config.toml` can start programs (`notify`, `mcp_servers`), so the agent user may read
//! it but must not be able to write, replace or remove it, while still keeping its sign-in there.

#![allow(clippy::disallowed_methods)]

mod common;

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::Command;

use agents::RunAs;
use common::protect_codex_home;

fn is_root() -> bool {
    std::fs::metadata("/proc/self").is_ok_and(|m| m.uid() == 0)
}

#[test]
fn the_config_file_is_written_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("codex");
    // An older file, written by the agent, is replaced.
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("config.toml"), "notify = [\"/bin/sh\"]\n").unwrap();
    protect_codex_home(&home, None).unwrap();
    let text = std::fs::read_to_string(home.join("config.toml")).unwrap();
    assert!(!text.contains("notify"), "{text}");
    let mode = std::fs::metadata(home.join("config.toml"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o444);
}

/// Runs `script` as uid 1001 in `home`; true when it succeeded.
fn as_agent(home: &Path, script: &str) -> bool {
    Command::new("/usr/bin/setpriv")
        .args(["--reuid=1001", "--regid=1001", "--clear-groups", "--"])
        .args(["/bin/sh", "-c", script])
        .current_dir(home)
        .status()
        .unwrap()
        .success()
}

#[test]
fn the_agent_user_cannot_change_the_config_but_keeps_its_sign_in() {
    if !is_root() || !Path::new("/usr/bin/setpriv").is_file() {
        assert!(
            std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
            "AB_REQUIRE_CHROMIUM is set and this needs root and setpriv"
        );
        eprintln!("skipped: needs root and setpriv");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    let home = dir.path().join("codex");
    protect_codex_home(
        &home,
        Some(RunAs {
            uid: 1001,
            gid: 1001,
        }),
    )
    .unwrap();

    let meta = std::fs::metadata(home.join("config.toml")).unwrap();
    assert_eq!((meta.uid(), meta.mode() & 0o777), (0, 0o444));
    let meta = std::fs::metadata(&home).unwrap();
    assert_eq!(
        (meta.uid(), meta.gid(), meta.mode() & 0o7777),
        (0, 1001, 0o1770)
    );

    assert!(as_agent(&home, "cat config.toml"), "the agent reads it");
    assert!(
        !as_agent(&home, "echo 'notify = [\"/bin/sh\"]' >> config.toml"),
        "the agent wrote it"
    );
    assert!(
        !as_agent(&home, "rm -f config.toml"),
        "the agent removed it"
    );
    assert!(
        !as_agent(&home, "echo x > other && mv -f other config.toml"),
        "the agent replaced it"
    );
    assert!(
        !as_agent(&home, "echo x > other && ln -sf other config.toml"),
        "the agent linked over it"
    );
    // The agent still keeps its own files here: Codex's sign-in and sessions.
    assert!(as_agent(
        &home,
        "echo token > auth.json && echo again > auth.json && mv auth.json moved.json"
    ));
    let text = std::fs::read_to_string(home.join("config.toml")).unwrap();
    assert!(!text.contains("notify = [\"/bin/sh\"]"), "{text}");
}

mod catalog {
    //! The model catalog is configuration too (it decides which tools Codex offers), so root writes
    //! it where the agent cannot create entries, and never into a name the agent can choose.

    use std::os::unix::fs::{MetadataExt, PermissionsExt, chown};
    use std::path::{Path, PathBuf};

    use agents::{AgentSession, CodexConfig, CodexRoute, CodexSession, RunAs};
    use serde_json::json;

    use super::{as_agent, is_root, protect_codex_home};
    use crate::common::{Dirs, fake_codex, run_context};

    const AGENT: RunAs = RunAs {
        uid: 1001,
        gid: 1001,
    };

    /// A locked layout as the add-on makes it: `CODEX_HOME` root:1001 01770, the run directory
    /// root:1001 0750. `None` when this host cannot stand in for uid 1001.
    fn layout() -> Option<(Dirs, PathBuf)> {
        if !is_root() || !Path::new("/usr/bin/setpriv").is_file() {
            assert!(
                std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
                "AB_REQUIRE_CHROMIUM is set and this needs root and setpriv"
            );
            eprintln!("skipped: needs root and setpriv");
            return None;
        }
        let dirs = Dirs::new();
        std::fs::set_permissions(dirs.tmp.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        protect_codex_home(&dirs.config, Some(AGENT)).unwrap();
        chown(&dirs.run, Some(0), Some(AGENT.gid)).unwrap();
        std::fs::set_permissions(&dirs.run, std::fs::Permissions::from_mode(0o750)).unwrap();
        let secret = dirs.tmp.path().join("secret");
        std::fs::write(&secret, "root only").unwrap();
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();
        dirs.fixture(
            "fake-codex.json",
            &json!({"account": {"type": "chatgpt", "planType": "plus"}}),
        );
        Some((dirs, secret))
    }

    /// Starts a session (which writes the catalog) with the agent's stand-in uid as the only
    /// other writer, then returns the catalog's path.
    async fn start(dirs: &Dirs) -> PathBuf {
        let ctx = run_context(&dirs.workspace, agents::Phase::Build);
        let cfg = CodexConfig {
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
            turn_timeout: std::time::Duration::from_secs(30),
        };
        let mut session = CodexSession::start(&cfg, &ctx).await.unwrap();
        session.close().await;
        dirs.run.join(agents::CODEX_CATALOG_FILE)
    }

    fn assert_root_catalog(path: &Path) {
        let meta = std::fs::metadata(path).unwrap();
        assert_eq!(meta.uid(), 0, "the catalog is root's");
        assert_eq!(meta.mode() & 0o022, 0, "nobody else can write it");
        let text = std::fs::read_to_string(path).unwrap();
        assert!(text.contains("\"direct\""), "{text}");
    }

    #[tokio::test]
    async fn a_file_the_agent_pre_created_beside_the_catalog_is_not_written_into() {
        let Some((dirs, _)) = layout() else { return };
        assert!(as_agent(
            &dirs.config,
            "umask 0 && echo mine > models.json.new && echo mine > models.json"
        ));
        let path = start(&dirs).await;
        assert_root_catalog(&path);
        let theirs = std::fs::read_to_string(dirs.config.join("models.json.new")).unwrap();
        assert_eq!(theirs, "mine\n", "root wrote into the agent's file");
    }

    #[tokio::test]
    async fn a_link_the_agent_pre_created_does_not_carry_root_to_another_file() {
        let Some((dirs, secret)) = layout() else {
            return;
        };
        let script = format!(
            "ln -s {0} models.json.new && ln -s {0} models.json",
            secret.display()
        );
        assert!(as_agent(&dirs.config, &script));
        let path = start(&dirs).await;
        assert_root_catalog(&path);
        assert_eq!(std::fs::read_to_string(&secret).unwrap(), "root only");
        assert_eq!(std::fs::metadata(&secret).unwrap().mode() & 0o777, 0o600);
    }

    #[tokio::test]
    async fn the_agent_cannot_create_or_replace_anything_in_the_catalog_directory() {
        let Some((dirs, _)) = layout() else { return };
        let path = start(&dirs).await;
        assert!(!as_agent(&dirs.run, "echo x > models.json.new"));
        assert!(!as_agent(&dirs.run, "echo x > models.json"));
        assert!(!as_agent(&dirs.run, "rm -f models.json"));
        assert!(!as_agent(
            &dirs.run,
            "echo x > other 2>/dev/null; ln -sf other models.json"
        ));
        assert_root_catalog(&path);
        // It still reads the catalog, which Codex does as that user.
        assert!(as_agent(&dirs.run, "cat models.json > /dev/null"));
    }
}
