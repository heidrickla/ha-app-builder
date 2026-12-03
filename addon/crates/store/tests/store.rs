#![allow(clippy::disallowed_methods)]
use ha::{Access, Grant, OwnedRecord};
use serde_json::json;
use store::{AuditLine, Bundle, Error, PageMode, Rev, Settings, Store, UsageLine, month_totals};

fn bundle(version_marker: &str) -> Bundle {
    let mut b = Bundle::new();
    b.insert(
        "app.json",
        format!(r#"{{"id":"laundry","marker":"{version_marker}"}}"#).into_bytes(),
    )
    .unwrap();
    b.insert(
        "index.html",
        format!("<p>{version_marker}</p>").into_bytes(),
    )
    .unwrap();
    b.insert("lib/util.js", b"export const x = 1;\n".to_vec())
        .unwrap();
    b.insert(
        ".build/page.html",
        format!("page {version_marker}").into_bytes(),
    )
    .unwrap();
    b.insert(".build/checks.json", b"{}".to_vec()).unwrap();
    b
}

fn store() -> (tempfile::TempDir, Store) {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path().join("builder")).unwrap();
    (tmp, store)
}

#[test]
fn versions_are_numbered_by_tags_and_hold_the_whole_bundle() {
    let (_tmp, store) = store();
    let repo = store.create_app("laundry").unwrap();
    assert_eq!(repo.next_version().unwrap(), 1);
    assert!(repo.versions().unwrap().is_empty());

    let v1 = repo
        .commit_version(
            &bundle("one"),
            "A laundry timer\nwith detail",
            &json!({"result": "pass", "checks": 14}),
            PageMode::Widgets,
        )
        .unwrap();
    assert_eq!(v1.n, 1);
    assert_eq!(v1.message, "Version 1: A laundry timer");
    assert_eq!(v1.mode, PageMode::Widgets);
    assert_eq!(v1.summary, json!({"result": "pass", "checks": 14}));
    assert!(v1.at > 1_700_000_000);

    let v2 = repo
        .commit_version(
            &bundle("two"),
            "Add a second timer",
            &json!({"result": "pass"}),
            PageMode::Written,
        )
        .unwrap();
    assert_eq!(v2.n, 2);
    assert_eq!(v2.mode, PageMode::Written);
    assert_eq!(v2.message, "Version 2: Add a second timer");
    assert_ne!(v1.commit, v2.commit);
    let modes: Vec<PageMode> = repo.versions().unwrap().iter().map(|v| v.mode).collect();
    assert_eq!(modes, [PageMode::Widgets, PageMode::Written]);
    assert_eq!(repo.next_version().unwrap(), 3);
    let numbers: Vec<u32> = repo.versions().unwrap().iter().map(|v| v.n).collect();
    assert_eq!(numbers, [1, 2]);
    assert_eq!(repo.bundle_at(&Rev::Version(2)).unwrap(), bundle("two"));
}

#[test]
fn rollback_reads_an_earlier_version_and_drops_later_files() {
    let (tmp, store) = store();
    let repo = store.create_app("laundry").unwrap();
    repo.commit_version(&bundle("one"), "first", &json!({}), PageMode::Widgets)
        .unwrap();
    let mut second = bundle("two");
    second
        .insert("extra.js", b"// only in two\n".to_vec())
        .unwrap();
    repo.commit_version(&second, "second", &json!({}), PageMode::Widgets)
        .unwrap();

    let dest = tmp.path().join("work").join("rollback");
    std::fs::create_dir_all(&dest).unwrap();
    let tree = rootfs::Tree::open(&dest).unwrap();
    repo.checkout(&Rev::Version(1), &tree).unwrap();
    assert_eq!(Bundle::from_tree(&tree).unwrap(), bundle("one"));
    assert!(!dest.join("extra.js").exists());
    assert_eq!(
        repo.read_file(&Rev::Version(1), "app.json")
            .unwrap()
            .unwrap(),
        bundle("one").get("app.json").unwrap()
    );
    assert_eq!(repo.read_file(&Rev::Version(1), "extra.js").unwrap(), None);
    assert!(matches!(
        repo.bundle_at(&Rev::Version(9)),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn readback_commits_move_main_without_a_tag() {
    let (_tmp, store) = store();
    let repo = store.create_app("laundry").unwrap();
    repo.commit_version(&bundle("one"), "first", &json!({}), PageMode::Widgets)
        .unwrap();
    let mut changed = bundle("one");
    changed
        .insert("owned/timer.ab_laundry_x.json", b"{\"config\":{}}".to_vec())
        .unwrap();
    repo.commit_readback(&changed, "Owned entities read back from Home Assistant")
        .unwrap();

    assert_eq!(repo.versions().unwrap().len(), 1, "no new tag");
    assert_eq!(repo.next_version().unwrap(), 2);
    assert_eq!(repo.bundle_at(&Rev::Main).unwrap(), changed);
    assert_eq!(repo.bundle_at(&Rev::Version(1)).unwrap(), bundle("one"));

    let v2 = repo
        .commit_version(&changed, "next", &json!({}), PageMode::Widgets)
        .unwrap();
    assert_eq!(v2.n, 2);
}

#[test]
fn a_cancelled_build_is_kept_as_a_draft_branch() {
    let (_tmp, store) = store();
    let repo = store.create_app("laundry").unwrap();
    repo.commit_version(&bundle("one"), "first", &json!({}), PageMode::Widgets)
        .unwrap();

    let wip = bundle("half-done");
    repo.save_draft(
        "b-20261026-1",
        &wip,
        "Draft: cancelled build",
        Some(1),
        PageMode::Written,
    )
    .unwrap();
    assert_eq!(repo.draft_mode("b-20261026-1").unwrap(), PageMode::Written);
    assert!(matches!(repo.draft_mode("nope"), Err(Error::NotFound(_))));
    assert_eq!(repo.drafts().unwrap(), ["b-20261026-1"]);
    assert_eq!(
        repo.bundle_at(&Rev::Draft("b-20261026-1".into())).unwrap(),
        wip
    );
    assert_eq!(
        repo.bundle_at(&Rev::Main).unwrap(),
        bundle("one"),
        "main is untouched"
    );
    assert_eq!(repo.versions().unwrap().len(), 1);

    repo.delete_draft("b-20261026-1").unwrap();
    assert!(repo.drafts().unwrap().is_empty());
    assert!(matches!(
        repo.bundle_at(&Rev::Draft("b-20261026-1".into())),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn a_draft_of_a_new_app_has_no_parent_and_ref_names_are_safe() {
    let (_tmp, store) = store();
    let repo = store.create_app("fresh").unwrap();
    repo.save_draft("b1", &bundle("x"), "Draft", None, PageMode::Widgets)
        .unwrap();
    assert_eq!(repo.drafts().unwrap(), ["b1"]);
    assert!(
        repo.save_draft("../escape", &bundle("x"), "Draft", None, PageMode::Widgets)
            .is_err()
    );
    assert!(
        repo.save_draft("a b", &bundle("x"), "Draft", None, PageMode::Widgets)
            .is_err()
    );
}

#[test]
fn repositories_persist_and_ids_are_checked() {
    let (tmp, store) = store();
    store
        .create_app("laundry")
        .unwrap()
        .commit_version(&bundle("one"), "first", &json!({}), PageMode::Widgets)
        .unwrap();
    assert!(matches!(store.create_app("laundry"), Err(Error::Exists(_))));
    assert!(store.create_app("../etc").is_err());
    assert!(store.create_app("Upper").is_err());
    assert!(matches!(store.app("missing"), Err(Error::NotFound(_))));

    let reopened = Store::open(tmp.path().join("builder")).unwrap();
    assert_eq!(reopened.app_ids().unwrap(), ["laundry"]);
    assert_eq!(
        reopened.app("laundry").unwrap().versions().unwrap().len(),
        1
    );
    reopened.delete_app("laundry").unwrap();
    assert!(reopened.app_ids().unwrap().is_empty());
}

#[test]
fn state_round_trips_and_defaults_when_absent() {
    let (_tmp, store) = store();
    store.create_app("laundry").unwrap();
    let fresh = store.load_state("laundry").unwrap();
    assert_eq!(fresh.live_version, None);
    assert_eq!(fresh.access, Access::Admins);

    let mut state = fresh;
    state.live_version = Some(2);
    state.access = Access::Users;
    state.users = vec!["u-1".into()];
    state.grants = vec![Grant {
        item: "cover.garage".into(),
        by: "u-0".into(),
        at: "2026-10-26T10:00:00Z".into(),
        users: None,
    }];
    state.owned = vec![OwnedRecord {
        entity_id: "timer.ab_laundry_washer".into(),
        kind: "timer".into(),
        unique_id: "washer".into(),
        item_id: "ab_laundry_washer".into(),
        instance: None,
    }];
    state.baselines.insert(
        "timer.ab_laundry_washer".into(),
        json!({"name": "Washer", "duration": "0:45:00"}),
    );
    store.save_state("laundry", &state).unwrap();
    assert_eq!(store.load_state("laundry").unwrap(), state);

    let dir = store.app_dir("laundry").unwrap();
    let leftovers: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.contains(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn settings_default_validate_and_persist() {
    let (_tmp, store) = store();
    let defaults = store.load_settings().unwrap();
    assert_eq!(defaults, Settings::default());
    assert_eq!(defaults.rounds, 5);

    let mut changed = defaults.clone();
    changed.rounds = 20;
    changed.caps.month_cost = Some(25.0);
    store.save_settings(&changed).unwrap();
    assert_eq!(store.load_settings().unwrap(), changed);

    changed.rounds = 21;
    assert!(matches!(
        store.save_settings(&changed),
        Err(Error::Invalid(_))
    ));
    assert_eq!(
        store.load_settings().unwrap().rounds,
        20,
        "a refused save changes nothing"
    );

    std::fs::write(store.root().join("settings.json"), br#"{"rounds": 99}"#).unwrap();
    assert!(
        store.reload_settings().is_err(),
        "a stored value out of range is refused"
    );
}

#[test]
fn usage_and_audit_are_append_only_lines() {
    let (_tmp, store) = store();
    let line = |at: &str, tokens: u64| UsageLine {
        build_id: "b".into(),
        app_id: "laundry".into(),
        at: at.into(),
        provider: "claude".into(),
        model: "m".into(),
        input_tokens: tokens,
        output_tokens: 1,
        cost: None,
        currency: None,
    };
    store
        .append_usage(&line("2026-10-01T00:00:00Z", 10))
        .unwrap();
    store
        .append_usage(&line("2026-11-01T00:00:00Z", 20))
        .unwrap();
    let usage = store.read_usage().unwrap();
    assert_eq!(usage.len(), 2);
    assert_eq!(month_totals(&usage, "2026-10").tokens_in, 10);

    let audit = AuditLine {
        at: "2026-10-26T10:00:00Z".into(),
        user_id: "u-0".into(),
        name: "Alex".into(),
        action: "publish".into(),
        app_id: Some("laundry".into()),
        detail: json!({"version": 2}),
    };
    store.append_audit(&audit).unwrap();
    store.append_audit(&audit).unwrap();
    assert_eq!(store.read_audit().unwrap(), [audit.clone(), audit]);

    let raw = std::fs::read_to_string(store.root().join("usage.jsonl")).unwrap();
    assert_eq!(raw.lines().count(), 2);
}

#[test]
fn the_repository_is_plain_git() {
    let (tmp, store) = store();
    let repo = store.create_app("laundry").unwrap();
    repo.commit_version(
        &bundle("one"),
        "first",
        &json!({"result": "pass"}),
        PageMode::Widgets,
    )
    .unwrap();
    repo.save_draft("b1", &bundle("wip"), "Draft", Some(1), PageMode::Widgets)
        .unwrap();
    let git_dir = store.app_dir("laundry").unwrap().join("repo.git");
    let run = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("--git-dir")
            .arg(&git_dir)
            .args(args)
            .output();
        out.ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    };
    // git is optional on the test host; when present it must agree with gix.
    if let Some(head) = run(&["rev-parse", "--abbrev-ref", "HEAD"]) {
        assert_eq!(head.trim(), "main");
        assert!(run(&["fsck", "--strict"]).is_some());
        assert_eq!(run(&["cat-file", "-t", "v1"]).unwrap().trim(), "tag");
        assert!(run(&["rev-parse", "drafts/b1"]).is_some());
    }
    drop(tmp);
}

#[test]
fn an_app_id_whose_owned_prefix_starts_another_apps_is_refused() {
    let (_tmp, store) = store();
    store.create_app("kitchen-run").unwrap();
    assert!(matches!(
        store.create_app("kitchen"),
        Err(Error::Invalid(_))
    ));
    store.create_app("bath").unwrap();
    store.delete_app("kitchen-run").unwrap();
    store.create_app("kitchen").unwrap();
    assert!(matches!(
        store.create_app("kitchen-run"),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn the_other_apps_owned_ids_come_from_their_records_and_live_version() {
    let (_tmp, store) = store();
    store.create_app("bath").unwrap();
    let mut state = store.load_state("bath").unwrap();
    state.owned.push(ha::OwnedRecord {
        entity_id: "script.ab_bath_fan".into(),
        kind: "script".into(),
        unique_id: "u".into(),
        item_id: "ab_bath_fan".into(),
        instance: None,
    });
    store.save_state("bath", &state).unwrap();
    store.create_app("hall").unwrap();
    let others = store.other_apps_owned("hall").unwrap();
    assert_eq!(others["bath"], ["script.ab_bath_fan"]);
    assert!(!others.contains_key("hall"));
}
