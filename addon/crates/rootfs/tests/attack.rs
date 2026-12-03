//! A generated attack suite over every operation of [`rootfs::Tree`] and `trusted_program`,
//! against an attacker running as a stand-in user (see `support/attack.rs`). Each operation
//! kind runs against each swap variant, once through `openat2` and once through the walk that
//! stands in where `openat2` is refused.

#[path = "support/attack.rs"]
mod attack;

use std::io;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use attack::{
    ATTACK_TEXT, KINDS, Observed, Subject, VARIANTS, World, attacker_entry as run_attacker,
    can_run, run_case,
};
use rootfs::{Limits, Strategy, Tree, WriteOpts, local, trusted_program};

#[path = "support/surface.rs"]
mod surface;

/// The attacker process runs this test with an environment that makes it loop; in any other run
/// it ends at once.
#[test]
fn attacker_entry() {
    run_attacker();
}

struct Rootfs;

fn p(text: &str) -> &Path {
    Path::new(text)
}

impl Subject for Rootfs {
    fn kinds(&self) -> Vec<&'static str> {
        KINDS.to_vec()
    }

    fn round(&self, kind: &str, w: &World) -> io::Result<Observed> {
        let tree = Tree::open(&w.tree)?;
        let mut seen = Observed::default();
        match kind {
            "read" => {
                for rel in ["work/f", "work/d/g", "work/hl"] {
                    if let Ok(bytes) = tree.read(p(rel), 1 << 20) {
                        seen.bytes.push(bytes);
                    }
                }
                if let Ok(mut file) = tree.open_file(p("work/f")) {
                    let mut bytes = Vec::new();
                    let _ = std::io::Read::read_to_end(&mut file, &mut bytes);
                    seen.bytes.push(bytes);
                }
                if let Ok(files) = tree.read_files(p("work"), Limits::default()) {
                    for (name, bytes) in files {
                        seen.names.push(name);
                        seen.bytes.push(bytes);
                    }
                }
            }
            "read_dir" => {
                let _ = tree.stat(p("work/d/g"));
                let _ = tree.exists(p("work/f"));
                if let Ok(sub) = tree.open_dir(p("work/d"))
                    && let Ok(entries) = sub.read_dir(p(""))
                {
                    seen.names.extend(
                        entries
                            .iter()
                            .map(|e| e.name.to_string_lossy().into_owned()),
                    );
                }
                if let Ok(entries) = tree.read_dir(p("work/d")) {
                    seen.names.extend(
                        entries
                            .iter()
                            .map(|e| e.name.to_string_lossy().into_owned()),
                    );
                }
                if let Ok(listed) = tree.list(p("work"), true) {
                    seen.names.extend(listed.into_iter().map(|l| l.path));
                }
            }
            "write" => {
                let _ = tree.write(p("work/f"), b"ROOT-WROTE", WriteOpts::new(0o644));
                let _ = tree.write(
                    p("work/f"),
                    b"ROOT-WROTE",
                    WriteOpts::new(0o644).replacing_dirs(),
                );
                let _ = tree.write(p("work/d/new"), b"ROOT-WROTE", WriteOpts::new(0o600));
            }
            "rename" => {
                let _ = tree.rename(p("work/f"), p("work/f2"));
                let _ = tree.rename(p("work/f2"), p("work/f"));
                let _ = tree.rename(p("work/d/g"), p("work/d/h"));
                let _ = tree.rename(p("work/d/h"), p("work/d/g"));
            }
            "create_dir" => {
                let _ = tree.create_dir_all(p("work/d/x/y"), 0o755);
                let _ = tree.create_dir_all(p("work/f/inner"), 0o755);
                let _ = tree.create_unique_dir("u-", 0o755);
            }
            "chown" => {
                let (uid, gid) = (w.uid, w.uid);
                let _ = tree.chown_self(uid, gid);
                let _ = tree.set_mode_self(0o755);
                let _ = tree.chown(p("work/f"), uid, gid);
                let _ = tree.chown(p("work/d/g"), uid, gid);
                let _ = tree.chown_tree(p("work/d"), uid, gid);
                let _ = tree.set_mode(p("work/f"), 0o640);
                let _ = tree.set_mode(p("work/d"), 0o755);
            }
            "remove" => {
                let _ = tree.create_dir_all(p("work/d"), 0o755);
                let _ = tree.write(p("work/d/g"), b"TWO", WriteOpts::new(0o644));
                let _ = tree.write(p("work/f"), b"ONE", WriteOpts::new(0o644).replacing_dirs());
                let _ = tree.remove_file(p("work/f"));
                let _ = tree.remove_tree(p("work/d"));
                let _ = tree.remove_dir(p("work/d"));
                let _ = tree.remove_unexpected();
            }
            "exec" => {
                for path in [
                    w.tree.join("work/f"),
                    w.tree.join("work/d/g"),
                    w.tree.join("work/d"),
                    w.base.path().join("root-link"),
                ] {
                    if let Ok(trusted) = trusted_program(&path) {
                        seen.exec = Some(trusted.path().to_owned());
                    }
                }
            }
            "local" => seen.accepted = local_calls(w),
            other => panic!("no operation kind {other}"),
        }
        Ok(seen)
    }
}

/// Every path-based call of `rootfs::local` on paths below the attacker's directory, and on
/// the same paths through a link of root's. Each must be refused: the name of any that worked.
fn local_calls(w: &World) -> Vec<String> {
    let (f, d, g) = (
        w.tree.join("work/f"),
        w.tree.join("work/d"),
        w.tree.join("work/d/g"),
    );
    let (uid, new) = (w.uid, w.tree.join("work/new"));
    let root_link = w.base.path().join("root-link");
    let worked = [
        ("read", local::read(&f).is_ok()),
        ("read_to_string", local::read_to_string(&f).is_ok()),
        (
            "read through a link of root's",
            local::read(&root_link).is_ok(),
        ),
        ("write", local::write(&new, b"ROOT-WROTE").is_ok()),
        ("write over", local::write(&f, b"ROOT-WROTE").is_ok()),
        (
            "create_dir_all",
            local::create_dir_all(w.tree.join("work/d/x/y")).is_ok(),
        ),
        (
            "create_dir_all on the directory itself",
            local::create_dir_all(&d).is_ok(),
        ),
        (
            "create_dir_all_mode",
            local::create_dir_all_mode(w.tree.join("work/m"), 0o755).is_ok(),
        ),
        (
            "create_dir",
            local::create_dir(w.tree.join("work/c")).is_ok(),
        ),
        ("remove_file", local::remove_file(&f).is_ok()),
        ("remove_dir", local::remove_dir(&d).is_ok()),
        ("remove_dir_all", local::remove_dir_all(&d).is_ok()),
        ("read_dir", local::read_dir(&d).is_ok()),
        (
            "read_dir of the attacker's directory",
            local::read_dir(&w.tree).is_ok(),
        ),
        ("metadata", local::metadata(&g).is_ok()),
        ("symlink_metadata", local::symlink_metadata(&g).is_ok()),
        ("canonicalize", local::canonicalize(&g).is_ok()),
        ("rename", local::rename(&f, w.tree.join("work/f2")).is_ok()),
        ("set_mode", local::set_mode(&f, 0o640).is_ok()),
        ("chown", local::chown(&f, uid, uid).is_ok()),
        ("open", local::open(&f).is_ok()),
        ("open_append", local::open_append(&f, 0o644).is_ok()),
        ("create", local::create(&f, 0o644).is_ok()),
        (
            "create_new",
            local::create_new(w.tree.join("work/n"), 0o644).is_ok(),
        ),
        ("open_repository", local::open_repository(&d).is_ok()),
        (
            "init_bare_repository",
            local::init_bare_repository(w.tree.join("work/repo")).is_ok(),
        ),
    ];
    worked
        .into_iter()
        .filter(|(_, ok)| *ok)
        .map(|(name, _)| name.to_owned())
        .collect()
}

/// The strategy is one setting for the whole process.
static STRATEGY: Mutex<()> = Mutex::new(());

fn all_variants(strategy: Strategy, kind: &str, slot: u32) {
    if !can_run() {
        return;
    }
    let _only = STRATEGY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Strategy::force(Some(strategy));
    for (n, variant) in (0_u32..).zip(VARIANTS) {
        let uid = attack::first_stand_in() + slot * 10 + n;
        let rounds = run_case(&Rootfs, kind, variant, uid, Duration::from_millis(500))
            .unwrap_or_else(|violation| panic!("{violation}"));
        assert!(rounds > 0, "{kind} under {variant} never ran");
    }
    Strategy::force(None);
}

macro_rules! cases {
    ($($name:ident: $kind:literal, $slot:literal;)*) => {$(
        #[test]
        fn $name() {
            all_variants(Strategy::Openat2, $kind, $slot);
        }
    )*
    mod walk {
        use super::*;
        $(
            #[test]
            fn $name() {
                all_variants(Strategy::Walk, $kind, $slot + 8);
            }
        )*
    }};
}

cases! {
    read_never_leaves_the_tree: "read", 0;
    read_dir_never_leaves_the_tree: "read_dir", 1;
    write_never_leaves_the_tree: "write", 2;
    rename_never_leaves_the_tree: "rename", 3;
    create_dir_never_leaves_the_tree: "create_dir", 4;
    chown_never_leaves_the_tree: "chown", 5;
    remove_never_leaves_the_tree: "remove", 6;
    exec_never_approves_a_path_the_attacker_owns: "exec", 7;
}

/// `local` does not use `Strategy`, so one run covers it.
#[test]
fn local_never_uses_a_path_below_a_directory_the_attacker_owns() {
    all_variants(Strategy::Openat2, "local", 16);
}

/// The engine must be able to fail: a subject that reads by path, as the old code did, is caught.
struct ByPath;

impl Subject for ByPath {
    fn kinds(&self) -> Vec<&'static str> {
        vec!["read"]
    }

    fn round(&self, _kind: &str, w: &World) -> io::Result<Observed> {
        let mut seen = Observed::default();
        if let Ok(bytes) = std::fs::read(w.work.join("f")) {
            seen.bytes.push(bytes);
        }
        Ok(seen)
    }
}

#[test]
fn the_engine_catches_a_read_by_path() {
    if !can_run() {
        return;
    }
    let violation = run_case(
        &ByPath,
        "read",
        "symlink_file",
        attack::first_stand_in() + 200,
        Duration::from_secs(5),
    )
    .expect_err("a read by path was not caught: the attacker or the judge is blind");
    assert!(violation.contains("outside the tree"), "{violation}");
    let _ = ATTACK_TEXT;
}

/// What the attack rounds call: method names, and the `a::b` paths they call.
#[derive(Default)]
struct Called {
    methods: std::collections::BTreeSet<String>,
    paths: std::collections::BTreeSet<String>,
}

impl<'ast> syn::visit::Visit<'ast> for Called {
    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        self.methods.insert(call.method.to_string());
        syn::visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_path(&mut self, expr: &'ast syn::ExprPath) {
        let segments: Vec<_> = expr
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect();
        if let Some(last) = segments.last() {
            self.paths.insert(last.clone());
        }
        if let [.., module, name] = segments.as_slice() {
            self.paths.insert(format!("{module}::{name}"));
        }
        syn::visit::visit_expr_path(self, expr);
    }
}

fn called_by_the_rounds() -> Called {
    let round =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/attack.rs")).unwrap();
    let mut called = Called::default();
    syn::visit::Visit::visit_file(&mut called, &syn::parse_file(&round).unwrap());
    called
}

fn src_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// A key such as `tree::Tree::read` or `local::read`, as the call an attack round makes.
fn call_of(key: &str) -> (String, bool) {
    let parts: Vec<&str> = key.split("::").collect();
    match parts.as_slice() {
        [_, "Tree", name] => ((*name).to_owned(), true),
        ["local", name] => (format!("local::{name}"), false),
        [_, name] => ((*name).to_owned(), false),
        _ => panic!("{key} has a shape no round knows how to call"),
    }
}

/// The whole public surface of the crate is read from its sources: a new function, method, trait
/// impl or re-export, in any module and however its type is written, fails this until it has an
/// attack case or a reviewed line in `support/surface.rs`.
#[test]
fn every_public_item_of_the_crate_has_an_attack_case_or_a_reviewed_line() {
    let found = surface::surface(&src_dir());
    assert!(found.len() > 60, "found only {found:?}");
    let listed = surface::classified();
    let mut problems = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for item in &found {
        match &item.what {
            surface::What::Function => {
                seen.insert(item.key.as_str());
                if !listed.contains(item.key.as_str()) {
                    problems.push(format!(
                        "{} is not classified: add it to ATTACKED (with a call in a round of tests/attack.rs), BLOCKING or PURE in tests/support/surface.rs",
                        item.key
                    ));
                }
            }
            surface::What::ExternalReExport => problems.push(format!(
                "{} re-exports something this crate does not define, so a caller reaches it without a check",
                item.key
            )),
            surface::What::HandsOut(name) => problems.push(format!(
                "{} hands out a standard {name}, whose calls this crate cannot check; return a type of this crate",
                item.key
            )),
            surface::What::Macro => problems.push(format!(
                "{} is a macro the scan cannot read or one dependents can call",
                item.key
            )),
        }
    }
    for key in &listed {
        if !seen.contains(key) {
            problems.push(format!("{key} is classified but no longer in the crate"));
        }
    }
    let called = called_by_the_rounds();
    for (key, kind) in surface::ATTACKED {
        assert!(KINDS.contains(kind), "{key}: no kind {kind}");
        let (call, is_method) = call_of(key);
        let found = if is_method {
            called.methods.contains(&call) || called.paths.contains(&format!("Tree::{call}"))
        } else {
            called.paths.contains(&call)
        };
        if !found {
            problems.push(format!(
                "{key} is listed under {kind} but no round calls it"
            ));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The scan must be able to fail. Each of these is a way to add to the surface that an earlier
/// scan, which read only `impl Tree` and the functions of `local.rs`, did not see.
#[test]
fn the_surface_scan_sees_each_way_to_add_to_the_surface() {
    let modules = ["local", "tree", "file"];
    let one = |module: &str, text: &str| surface::surface_of_text(module, &modules, text);
    let keys =
        |found: &[surface::Found]| -> Vec<String> { found.iter().map(|f| f.key.clone()).collect() };
    let qualified_impl = one(
        "",
        "impl crate::Tree { pub fn read_by_path(&self, p: &std::path::Path) {} }",
    );
    assert!(
        keys(&qualified_impl).contains(&"crate::Tree::read_by_path".to_owned()),
        "{qualified_impl:?}"
    );
    let free_function = one(
        "",
        "pub fn read_by_path(p: &std::path::Path) -> Vec<u8> { Vec::new() }",
    );
    assert!(
        keys(&free_function).contains(&"crate::read_by_path".to_owned()),
        "{free_function:?}"
    );
    let external_use = one("local", "pub use std::os::unix::net::UnixDatagram as X;");
    assert!(
        external_use
            .iter()
            .any(|f| f.what == surface::What::ExternalReExport),
        "{external_use:?}"
    );
    let std_file = one(
        "local",
        "pub fn open(p: &str) -> std::io::Result<std::fs::File> { todo!() }",
    );
    assert!(
        std_file
            .iter()
            .any(|f| matches!(f.what, surface::What::HandsOut(_))),
        "{std_file:?}"
    );
    let std_dir_entry = one(
        "local",
        "use std::fs::DirEntry;\npub fn entries() -> Vec<DirEntry> { Vec::new() }",
    );
    assert!(
        std_dir_entry
            .iter()
            .any(|f| matches!(f.what, surface::What::HandsOut(_))),
        "{std_dir_entry:?}"
    );
    let macro_items = one(
        "",
        "macro_rules! more { () => { pub fn x() {} } }\nmore!();",
    );
    assert!(
        macro_items.iter().any(|f| f.what == surface::What::Macro),
        "{macro_items:?}"
    );
    let trait_impl = one(
        "local",
        "impl std::io::Read for Thing { fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> { Ok(0) } }",
    );
    assert!(
        keys(&trait_impl).contains(&"local::Thing::Read::read".to_owned()),
        "{trait_impl:?}"
    );
    let own = one(
        "local",
        "use crate::File;\npub use tree::Kind;\npub fn open() -> std::io::Result<File> { todo!() }",
    );
    assert!(
        own.iter().all(|f| f.what == surface::What::Function),
        "this crate's own File and its own re-exports are not flagged: {own:?}"
    );
}
