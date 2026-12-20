//! The class test for "a dependency's function that takes a path" (architecture section 2).
//!
//! `clippy.toml` and the module scan of `root_paths.rs` refuse the standard library's file and
//! process calls. A dependency has its own: `Page::save_screenshot` writes the path it is given,
//! `gix::open` opens it. This test lists, for every crate that ends up in the add-on, the public
//! functions that take a `Path`, `PathBuf`, `OsStr` or `OsString` (or a generic bound on one), and
//! compares the list with the reviewed table in `dependency_paths.txt`. A crate added later, a
//! version bumped, or a function that appears in one fails until someone has classified it.
//!
//! The list is read from the crates' sources, not from rustdoc's JSON: that needs
//! `RUSTC_BOOTSTRAP=1` on the stable toolchain, writes one file per crate name so the 24 names
//! that Cargo.lock holds twice collide, and took 50 to 60 seconds on 16 cores for the whole
//! graph. The scan takes every `pub fn` in every file of a crate (not only the ones reachable),
//! every method of every `impl`, every trait method, and the items inside macro calls that parse
//! as items, so it is a superset of what a caller can reach.
//!
//! A row's fate says why the function is safe. The key `*` stands for every function of the
//! crate that is not listed by name, for the fates that the test can check on its own:
//!
//! - `refused`: `clippy.toml` lists it, or its module is a prefix that `root_paths.rs` refuses;
//! - `unreachable`: no workspace crate depends on the crate and no other shipping crate re-exports
//!   it, so no code of ours can name it;
//! - `named`: only a crate that `root_paths.rs` refuses whole (apart from the names it lists)
//!   re-exports it, so a name that reaches it is refused;
//! - `private`: the function is `pub` in a module its crate does not export; the row says where;
//! - `pure`: it takes a path and does nothing to the file system; the row says what it does.
//!
//! A method called on a value that a crate hands out is not a name, so neither `named` nor
//! `unreachable` covers it; those calls are for code review.

#![allow(clippy::disallowed_methods)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use serde_json::Value;
use syn::visit::Visit;
use syn::{FnArg, ImplItem, Item, TraitItem, Visibility};

/// Types whose presence in a parameter makes the function a path-taking one.
const PATHY: [&str; 4] = ["Path", "PathBuf", "OsStr", "OsString"];

/// The platforms the add-on is built for.
const PLATFORMS: [&str; 3] = [
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
    "x86_64-unknown-linux-gnu",
];

fn addon_dir() -> PathBuf {
    let manifest =
        std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| env!("CARGO_MANIFEST_DIR").into());
    fs::canonicalize(Path::new(&manifest).join("../..")).unwrap()
}

// ---- the crates that end up in the add-on ----

struct Package {
    name: String,
    version: String,
    dir: PathBuf,
    /// The directory of the library target's root file.
    src: PathBuf,
    /// Some crate of the workspace names it in its `[dependencies]`.
    direct: bool,
    /// The crates this one re-exports with `pub use` or `pub extern crate`, as identifiers.
    reexports: BTreeSet<String>,
}

fn metadata() -> Value {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    command.args(["metadata", "--format-version", "1", "--offline", "--locked"]);
    for platform in PLATFORMS {
        command.args(["--filter-platform", platform]);
    }
    let out = command
        .arg("--manifest-path")
        .arg(addon_dir().join("Cargo.toml"))
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

/// Every non-workspace crate that a normal dependency chain from a workspace crate reaches,
/// without going through a procedural macro (it runs at build time).
fn shipping_packages() -> Vec<Package> {
    let meta = metadata();
    let packages: BTreeMap<&str, &Value> = meta["packages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["id"].as_str().unwrap(), p))
        .collect();
    let members: BTreeSet<&str> = meta["workspace_members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m.as_str().unwrap())
        .collect();
    let nodes: BTreeMap<&str, &Value> = meta["resolve"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| (n["id"].as_str().unwrap(), n))
        .collect();
    let is_proc_macro = |id: &str| {
        packages[id]["targets"].as_array().unwrap().iter().any(|t| {
            t["kind"]
                .as_array()
                .unwrap()
                .iter()
                .any(|k| k == "proc-macro")
        })
    };
    let mut seen: BTreeSet<&str> = members.clone();
    let mut direct: BTreeSet<&str> = BTreeSet::new();
    let mut queue: Vec<&str> = members.iter().copied().collect();
    while let Some(id) = queue.pop() {
        for dep in nodes[id]["deps"].as_array().unwrap() {
            let normal = dep["dep_kinds"]
                .as_array()
                .unwrap()
                .iter()
                .any(|k| k["kind"].is_null());
            let dep_id = dep["pkg"].as_str().unwrap();
            if !normal || is_proc_macro(dep_id) {
                continue;
            }
            if members.contains(id) {
                direct.insert(dep_id);
            }
            if seen.insert(dep_id) {
                queue.push(dep_id);
            }
        }
    }
    let mut found: Vec<Package> =
        seen.difference(&members)
            .map(|id| {
                let p = packages[id];
                let lib = p["targets"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|t| {
                        t["kind"].as_array().unwrap().iter().any(|k| {
                            matches!(k.as_str(), Some("lib" | "rlib" | "cdylib" | "dylib"))
                        })
                    })
                    .unwrap_or_else(|| panic!("{} has no library target", p["name"]));
                Package {
                    name: p["name"].as_str().unwrap().to_owned(),
                    version: p["version"].as_str().unwrap().to_owned(),
                    src: PathBuf::from(lib["src_path"].as_str().unwrap())
                        .parent()
                        .unwrap()
                        .to_path_buf(),
                    dir: PathBuf::from(p["manifest_path"].as_str().unwrap())
                        .parent()
                        .unwrap()
                        .to_path_buf(),
                    direct: direct.contains(id),
                    reexports: BTreeSet::new(),
                }
            })
            .collect();
    found.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    assert!(
        found.len() > 150,
        "cargo metadata lists only {}",
        found.len()
    );
    found
}

// ---- reading a crate's sources ----

/// The names an item's generic parameters are bounded by, for the bounds that name a path type.
fn bounds_of(generics: &syn::Generics, into: &mut BTreeMap<String, BTreeSet<String>>) {
    struct Idents<'a>(&'a mut BTreeSet<String>);
    impl<'ast> Visit<'ast> for Idents<'_> {
        fn visit_ident(&mut self, ident: &'ast syn::Ident) {
            self.0.insert(ident.to_string());
        }
    }
    for param in &generics.params {
        if let syn::GenericParam::Type(t) = param {
            let set = into.entry(t.ident.to_string()).or_default();
            for bound in &t.bounds {
                Idents(set).visit_type_param_bound(bound);
            }
        }
    }
    if let Some(clause) = &generics.where_clause {
        for predicate in &clause.predicates {
            if let syn::WherePredicate::Type(t) = predicate
                && let syn::Type::Path(p) = &t.bounded_ty
                && let Some(ident) = p.path.get_ident()
            {
                let set = into.entry(ident.to_string()).or_default();
                for bound in &t.bounds {
                    Idents(set).visit_type_param_bound(bound);
                }
            }
        }
    }
}

fn takes_path(sig: &syn::Signature, outer: &BTreeMap<String, BTreeSet<String>>) -> bool {
    struct Idents(BTreeSet<String>);
    impl<'ast> Visit<'ast> for Idents {
        fn visit_ident(&mut self, ident: &'ast syn::Ident) {
            self.0.insert(ident.to_string());
        }
    }
    let mut bounds = outer.clone();
    bounds_of(&sig.generics, &mut bounds);
    let mut names = Idents(BTreeSet::new());
    for input in &sig.inputs {
        if let FnArg::Typed(t) = input {
            names.visit_type(&t.ty);
        }
    }
    let mut all = names.0.clone();
    for name in &names.0 {
        if let Some(bound) = bounds.get(name) {
            all.extend(bound.iter().cloned());
        }
    }
    PATHY.iter().any(|p| all.contains(*p))
}

fn is_public(vis: &Visibility) -> bool {
    matches!(vis, Visibility::Public(_))
}

fn test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("cfg") && a.parse_args::<syn::Ident>().is_ok_and(|i| i == "test")
    })
}

struct Scan<'a> {
    file: &'a str,
    found: &'a mut BTreeSet<String>,
}

impl Scan<'_> {
    fn items(&mut self, items: &[Item]) {
        for item in items {
            self.item(item);
        }
    }

    fn item(&mut self, item: &Item) {
        match item {
            Item::Fn(f) if is_public(&f.vis) && !test_only(&f.attrs) => {
                if takes_path(&f.sig, &BTreeMap::new()) {
                    self.found.insert(format!("{}:{}", self.file, f.sig.ident));
                }
            }
            Item::Impl(imp) if !test_only(&imp.attrs) => {
                let ty = match &*imp.self_ty {
                    syn::Type::Path(p) => p
                        .path
                        .segments
                        .last()
                        .map_or_else(|| "?".into(), |s| s.ident.to_string()),
                    _ => "?".into(),
                };
                let trait_name = imp
                    .trait_
                    .as_ref()
                    .and_then(|(_, path, _)| path.segments.last().map(|s| s.ident.to_string()));
                let mut outer = BTreeMap::new();
                bounds_of(&imp.generics, &mut outer);
                for member in &imp.items {
                    if let ImplItem::Fn(f) = member
                        && (trait_name.is_some() || is_public(&f.vis))
                        && !test_only(&f.attrs)
                        && takes_path(&f.sig, &outer)
                    {
                        let name = match &trait_name {
                            Some(t) => format!("{ty}::{t}::{}", f.sig.ident),
                            None => format!("{ty}::{}", f.sig.ident),
                        };
                        self.found.insert(format!("{}:{name}", self.file));
                    }
                }
            }
            Item::Trait(t) if is_public(&t.vis) && !test_only(&t.attrs) => {
                let mut outer = BTreeMap::new();
                bounds_of(&t.generics, &mut outer);
                for member in &t.items {
                    if let TraitItem::Fn(f) = member
                        && takes_path(&f.sig, &outer)
                    {
                        self.found
                            .insert(format!("{}:{}::{}", self.file, t.ident, f.sig.ident));
                    }
                }
            }
            Item::Mod(m) if !test_only(&m.attrs) => {
                if let Some((_, content)) = &m.content {
                    self.items(content);
                }
            }
            Item::Macro(m) => {
                if let Ok(file) = syn::parse2::<syn::File>(m.mac.tokens.clone()) {
                    self.items(&file.items);
                }
            }
            _ => {}
        }
    }
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if !matches!(name.as_str(), "tests" | "benches" | "examples" | "target") {
                rust_files(&path, out);
            }
        } else if path.extension().is_some_and(|e| e == "rs") && name != "tests.rs" {
            out.push(path);
        }
    }
}

/// The keys of the path-taking public functions in one source text.
fn keys_in_text(file: &str, text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    if PATHY.iter().any(|p| text.contains(p)) {
        let parsed = syn::parse_file(text).unwrap_or_else(|e| panic!("{file} does not parse: {e}"));
        Scan {
            file,
            found: &mut found,
        }
        .items(&parsed.items);
    }
    found
}

/// The `file:Type::function` keys of a crate's path-taking public functions.
fn path_functions(package: &Package) -> BTreeSet<String> {
    let mut files = Vec::new();
    rust_files(&package.src, &mut files);
    files.sort();
    let mut found = BTreeSet::new();
    for file in files {
        let Ok(text) = fs::read_to_string(&file) else {
            continue;
        };
        let shown = file
            .strip_prefix(&package.dir)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        found.extend(keys_in_text(&shown, &text));
    }
    found
}

/// The crates a crate re-exports: the first segment of each `pub use` and `pub extern crate`.
fn reexports(src: &Path) -> BTreeSet<String> {
    let mut files = Vec::new();
    rust_files(src, &mut files);
    let mut found = BTreeSet::new();
    for file in files {
        let Ok(text) = fs::read_to_string(&file) else {
            continue;
        };
        for line in text.lines() {
            let line = line.trim_start();
            let rest = line
                .strip_prefix("pub use ")
                .or_else(|| line.strip_prefix("pub extern crate "));
            if let Some(rest) = rest {
                let rest = rest.trim_start_matches("::").trim_start_matches('{').trim();
                let first: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !first.is_empty() {
                    found.insert(first);
                }
            }
        }
    }
    found
}

// ---- the reviewed table ----

#[derive(Debug, Clone)]
struct Row {
    fate: String,
    key: String,
    reason: String,
}

fn table() -> BTreeMap<(String, String), Vec<Row>> {
    let text = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dependency_paths.txt"),
    )
    .unwrap();
    let mut rows: BTreeMap<(String, String), Vec<Row>> = BTreeMap::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (body, reason) = line
            .split_once(" # ")
            .map_or((line, ""), |(b, r)| (b, r.trim()));
        let parts: Vec<&str> = body.split_whitespace().collect();
        let [name, version, fate, key] = parts.as_slice() else {
            panic!(
                "dependency_paths.txt line {}: expected `crate version fate key`",
                n + 1
            );
        };
        rows.entry(((*name).to_owned(), (*version).to_owned()))
            .or_default()
            .push(Row {
                fate: (*fate).to_owned(),
                key: (*key).to_owned(),
                reason: reason.to_owned(),
            });
    }
    rows
}

/// The paths `clippy.toml` lists.
fn clippy_paths() -> BTreeSet<String> {
    let text = fs::read_to_string(addon_dir().join("clippy.toml")).unwrap();
    text.lines()
        .filter_map(|line| {
            let rest = line.trim().strip_prefix("{ path = \"")?;
            Some(rest.split('"').next()?.to_owned())
        })
        .collect()
}

/// The module prefixes that `root_paths.rs` refuses and the names it lets through, read from
/// its source so the two tests cannot drift apart.
fn refused_prefixes() -> Vec<Vec<String>> {
    string_rows("REFUSED_PREFIXES")
}

fn harmless_names() -> Vec<Vec<String>> {
    string_rows("HARMLESS")
}

fn string_rows(constant: &str) -> Vec<Vec<String>> {
    let text =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/root_paths.rs"))
            .unwrap();
    let file = syn::parse_file(&text).unwrap();
    for item in &file.items {
        if let Item::Const(c) = item
            && c.ident == constant
        {
            struct Strings(Vec<Vec<String>>);
            impl<'ast> Visit<'ast> for Strings {
                fn visit_expr_array(&mut self, array: &'ast syn::ExprArray) {
                    let row: Vec<String> = array
                        .elems
                        .iter()
                        .filter_map(|e| match e {
                            syn::Expr::Lit(l) => match &l.lit {
                                syn::Lit::Str(s) => Some(s.value()),
                                _ => None,
                            },
                            _ => None,
                        })
                        .collect();
                    if row.len() == array.elems.len() && !row.is_empty() {
                        self.0.push(row);
                    } else {
                        syn::visit::visit_expr_array(self, array);
                    }
                }
            }
            let mut rows = Strings(Vec::new());
            rows.visit_expr(&c.expr);
            assert!(!rows.0.is_empty(), "{constant} has no rows");
            return rows.0;
        }
    }
    panic!("root_paths.rs has no {constant}");
}

/// The module a key's file stands for, as path segments (`src/net/unix/listener.rs` is
/// `net::unix::listener`).
fn module_of(key: &str) -> Vec<String> {
    let file = key.split(':').next().unwrap();
    let mut parts: Vec<String> = file
        .trim_start_matches("src/")
        .trim_end_matches(".rs")
        .split('/')
        .map(str::to_owned)
        .collect();
    if matches!(
        parts.last().map(String::as_str),
        Some("mod" | "lib" | "main")
    ) {
        parts.pop();
    }
    parts
}

/// The `Type::function` (or bare `function`) tail of a key.
fn tail_of(key: &str) -> &str {
    key.split_once(':').map_or(key, |(_, tail)| tail)
}

/// Whether the function is refused: `clippy.toml` lists a path that ends as its tail does under
/// the crate, or its module lies under a prefix `root_paths.rs` refuses.
fn refused(
    krate: &str,
    key: &str,
    clippy: &BTreeSet<String>,
    prefixes: &[Vec<String>],
    harmless: &[Vec<String>],
) -> bool {
    let crate_name = krate.replace('-', "_");
    let tail = tail_of(key);
    let listed = clippy.iter().any(|path| {
        let Some(rest) = path.strip_prefix(&format!("{crate_name}::")) else {
            return false;
        };
        let segments: Vec<&str> = rest.split("::").collect();
        let want: Vec<&str> = tail.split("::").collect();
        segments.last() == want.last()
            && (segments.len() < 2
                || want.len() < 2
                || segments[segments.len() - 2] == want[want.len() - 2])
    });
    let mut full = vec![crate_name.clone()];
    full.extend(module_of(key));
    let under = prefixes.iter().any(|prefix| {
        // A whole crate that lets some names through is refused by name, and a key's file does
        // not give its name.
        let by_name = prefix.len() == 1 && harmless.iter().any(|h| h.first() == prefix.first());
        !by_name
            && prefix.len() <= full.len()
            && prefix.iter().zip(&full).all(|(want, got)| {
                want.strip_suffix('*')
                    .map_or(want == got, |stem| got.starts_with(stem))
            })
    });
    listed || under
}

static SCANNED: OnceLock<Vec<(Package, BTreeSet<String>)>> = OnceLock::new();

fn scanned() -> &'static Vec<(Package, BTreeSet<String>)> {
    SCANNED.get_or_init(|| {
        shipping_packages()
            .into_iter()
            .map(|mut p| {
                let keys = path_functions(&p);
                p.reexports = reexports(&p.src);
                (p, keys)
            })
            .collect()
    })
}

/// The workspace's direct dependencies from which `name` can be reached by a chain of re-exports
/// (the crate itself, when a workspace crate depends on it).
fn reached_through(name: &str) -> BTreeSet<String> {
    let ident = |n: &str| n.replace('-', "_");
    let packages = scanned();
    let mut reached = BTreeSet::new();
    let mut seen = BTreeSet::from([ident(name)]);
    let mut queue = vec![ident(name)];
    while let Some(current) = queue.pop() {
        for (package, _) in packages {
            let package_ident = ident(&package.name);
            if package_ident == current && package.direct {
                reached.insert(package_ident.clone());
            }
            if package.reexports.contains(&current) && seen.insert(package_ident.clone()) {
                queue.push(package_ident);
            }
        }
    }
    reached
}

/// Why a row's fate does not hold for the function, or `None` when it does.
fn fate_problem(
    package: &Package,
    key: &str,
    row: &Row,
    clippy: &BTreeSet<String>,
    prefixes: &[Vec<String>],
    harmless: &[Vec<String>],
) -> Option<String> {
    let ident = package.name.replace('-', "_");
    match row.fate.as_str() {
        "refused" => (!refused(&package.name, key, clippy, prefixes, harmless)).then(|| {
            "it is marked refused, but clippy.toml does not list it and no refused module prefix covers it".to_owned()
        }),
        "unreachable" => {
            let reached = reached_through(&package.name);
            (package.direct || !reached.is_empty()).then(|| {
                format!(
                    "it is marked unreachable, but code of ours can reach the crate through {reached:?}{}",
                    if package.direct { " and a workspace crate depends on it" } else { "" }
                )
            })
        }
        "named" => {
            let reached = reached_through(&package.name);
            let loose: Vec<_> = reached
                .iter()
                .filter(|r| !prefixes.iter().any(|p| p.len() == 1 && p[0] == **r))
                .collect();
            (reached.is_empty() || !loose.is_empty()).then(|| {
                format!(
                    "it is marked named, but {ident} is not re-exported by a crate that root_paths.rs refuses whole (reached through {reached:?})"
                )
            })
        }
        "private" | "pure" => row
            .reason
            .is_empty()
            .then(|| format!("it is marked {} with no reason after ` # `", row.fate)),
        other => Some(format!(
            "the fate {other:?} is not one of refused, unreachable, named, private, pure"
        )),
    }
}

#[test]
fn every_dependency_function_that_takes_a_path_is_classified() {
    let table = table();
    let clippy = clippy_paths();
    let prefixes = refused_prefixes();
    let harmless = harmless_names();
    let mut problems = Vec::new();
    let mut suggestions = String::new();
    let mut with_functions = BTreeSet::new();
    for (package, keys) in scanned() {
        if keys.is_empty() {
            continue;
        }
        let id = (package.name.clone(), package.version.clone());
        with_functions.insert(id.clone());
        let rows = table.get(&id).cloned().unwrap_or_default();
        let star = rows.iter().find(|r| r.key == "*");
        let named: BTreeMap<&str, &Row> = rows
            .iter()
            .filter(|r| r.key != "*")
            .map(|r| (r.key.as_str(), r))
            .collect();
        if let Some(star) = star
            && !matches!(star.fate.as_str(), "refused" | "unreachable" | "named")
        {
            problems.push(format!(
                "{} {}: `*` may stand for refused, unreachable or named only, not {}",
                package.name, package.version, star.fate
            ));
        }
        for key in keys {
            let Some(row) = named.get(key.as_str()).copied().or(star) else {
                problems.push(format!(
                    "{} {} has a path function that is not in dependency_paths.txt: {key}",
                    package.name, package.version
                ));
                let _ = writeln!(suggestions, "{} {} ? {key}", package.name, package.version);
                continue;
            };
            if let Some(why) = fate_problem(package, key, row, &clippy, &prefixes, &harmless) {
                problems.push(format!("{} {} {key}: {why}", package.name, package.version));
            }
        }
        for key in named.keys() {
            if !keys.contains(*key) {
                problems.push(format!(
                    "{} {} lists {key}, which the crate no longer has",
                    package.name, package.version
                ));
            }
        }
    }
    for (name, version) in table.keys() {
        if !with_functions.contains(&(name.clone(), version.clone())) {
            problems.push(format!(
                "dependency_paths.txt has {name} {version}, which is not a shipping dependency with path functions"
            ));
        }
    }
    if std::env::var_os("AB_PRINT_PATH_FUNCTIONS").is_some() {
        println!("{suggestions}");
    }
    assert!(
        problems.is_empty(),
        "{}\n\nclassify each in tests/dependency_paths.txt (lines `crate version fate key`):\n{suggestions}",
        problems.join("\n")
    );
}

#[test]
fn the_scan_finds_each_shape_of_path_function_and_the_closure_is_the_real_one() {
    let found = |text: &str| keys_in_text("f.rs", text);
    let has = |text: &str, key: &str| {
        let keys = found(text);
        assert!(keys.contains(key), "{key} not found in {keys:?} for {text}");
    };
    has("pub fn a(p: &Path) {}", "f.rs:a");
    has(
        "pub async fn a(p: impl AsRef<std::path::Path>) {}",
        "f.rs:a",
    );
    has("pub fn a<P: AsRef<Path>>(p: P) {}", "f.rs:a");
    has("pub fn a<P>(p: P) where P: Into<PathBuf> {}", "f.rs:a");
    has("pub fn a(p: &OsStr) {}", "f.rs:a");
    has("impl T { pub fn open(&self, p: &Path) {} }", "f.rs:T::open");
    has(
        "impl<P: AsRef<Path>> T<P> { pub fn open(&self, p: P) {} }",
        "f.rs:T::open",
    );
    has(
        "impl Tr for T { fn open(&self, p: &Path) {} }",
        "f.rs:T::Tr::open",
    );
    has(
        "pub trait Tr { fn open(&self, p: &Path); }",
        "f.rs:Tr::open",
    );
    has("mod m { pub fn a(p: &Path) {} }", "f.rs:a");
    has("cfg_fs! { pub fn a(p: &Path) {} }", "f.rs:a");
    assert!(found("fn private(p: &Path) {}").is_empty());
    assert!(found("pub(crate) fn crate_only(p: &Path) {}").is_empty());
    assert!(found("pub fn no_path(p: &str) {}").is_empty());
    assert!(found("#[cfg(test)] mod tests { pub fn a(p: &Path) {} }").is_empty());
    // The real graph: the crates that the add-on's own code names are in it.
    // The classification test scans every dependency. This check needs the complete graph
    // and one example of a path function from a real dependency.
    let packages = shipping_packages();
    let names: BTreeSet<&str> = packages.iter().map(|p| p.name.as_str()).collect();
    for expected in [
        "gix",
        "tokio",
        "chromiumoxide",
        "reqwest",
        "axum",
        "serde_json",
    ] {
        assert!(
            names.contains(expected),
            "{expected} is not in the closure: {names:?}"
        );
    }
    assert!(
        !names.contains("thiserror-impl") && !names.contains("serde_derive"),
        "a procedural macro is in the closure"
    );
    let gix = packages.iter().find(|p| p.name == "gix").unwrap();
    let keys = path_functions(gix);
    assert!(gix.direct && keys.contains("src/lib.rs:open"), "{keys:?}");
}
