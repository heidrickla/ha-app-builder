//! The public surface of this crate, read from its sources, and the reviewed lists that classify
//! it. Two tests use it: `attack.rs` (every item that touches a path has an attack case) and
//! `stall.rs` (every item that blocks refuses to run on an async task).
//!
//! The scan is a superset of what a dependent crate can reach. It takes every `pub` function in
//! every module, wherever the module is declared, every method of every `impl` block whatever
//! way its self type is written, every trait method, every `pub use`, and refuses what it cannot
//! read (a macro that holds items). It does not ask whether a module is itself public, so a
//! function that no one can reach is listed too and has to be classified.

#![allow(dead_code, clippy::disallowed_methods)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use syn::visit::Visit;
use syn::{ImplItem, Item, TraitItem, Type, UseTree, Visibility};

/// The standard types that do file, socket or process work through their own methods. A public
/// signature, field or alias that names one hands out an object whose calls this crate cannot
/// check (a read on it would stall an async task unseen).
const HANDED_OUT: [&str; 17] = [
    "File",
    "DirEntry",
    "ReadDir",
    "OwnedFd",
    "BorrowedFd",
    "RawFd",
    "UnixStream",
    "UnixListener",
    "UnixDatagram",
    "TcpStream",
    "TcpListener",
    "UdpSocket",
    "Child",
    "Stdin",
    "Stdout",
    "Stderr",
    "ChildStdin",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    /// A function or method: it has to be classified.
    Function,
    /// A re-export of an item that this crate does not define.
    ExternalReExport,
    /// A signature, field or alias that names a type from `HANDED_OUT` that is not this crate's.
    HandsOut(String),
    /// A macro that may define items, or a macro exported to dependents.
    Macro,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub key: String,
    pub what: What,
}

struct Scan {
    module: Vec<String>,
    /// The modules of the crate, which a path in 2018 style may start with.
    modules: BTreeSet<String>,
    /// Names this file imports from outside the crate, to their full path.
    imported: BTreeMap<String, Vec<String>>,
    found: Vec<Found>,
}

fn is_public(vis: &Visibility) -> bool {
    matches!(vis, Visibility::Public(_))
}

fn test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("cfg") && a.parse_args::<syn::Ident>().is_ok_and(|i| i == "test")
    })
}

fn leaves(tree: &UseTree, prefix: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
    match tree {
        UseTree::Path(p) => {
            prefix.push(p.ident.to_string());
            leaves(&p.tree, prefix, out);
            prefix.pop();
        }
        UseTree::Name(n) => {
            let mut path = prefix.clone();
            path.push(n.ident.to_string());
            out.push(path);
        }
        UseTree::Rename(r) => {
            let mut path = prefix.clone();
            path.push(format!("{} as {}", r.ident, r.rename));
            out.push(path);
        }
        UseTree::Glob(_) => {
            let mut path = prefix.clone();
            path.push("*".into());
            out.push(path);
        }
        UseTree::Group(g) => {
            for item in &g.items {
                leaves(item, prefix, out);
            }
        }
    }
}

impl Scan {
    /// Whether a path that starts with `first` names something of this crate.
    fn own(&self, first: &str) -> bool {
        matches!(first, "crate" | "self" | "super") || self.modules.contains(first)
    }

    fn key(&self, tail: &str) -> String {
        let mut parts = self.module.clone();
        parts.push(tail.to_owned());
        parts.join("::")
    }

    fn note_imports(&mut self, items: &[Item]) {
        for item in items {
            if let Item::Use(u) = item {
                let mut all = Vec::new();
                leaves(&u.tree, &mut Vec::new(), &mut all);
                for path in all {
                    let Some(last) = path.last() else { continue };
                    let name = last.rsplit(" as ").next().unwrap_or(last).to_owned();
                    if self.own(&path[0]) {
                        self.imported.remove(&name);
                    } else {
                        self.imported.insert(name, path.clone());
                    }
                }
            }
        }
    }

    /// Looks for a handed-out type in `ty` and records it against `key`.
    fn exposes(&mut self, key: &str, ty: &Type) {
        struct Names<'a>(&'a mut Vec<(Vec<String>, String)>);
        impl<'ast> Visit<'ast> for Names<'_> {
            fn visit_type_path(&mut self, p: &'ast syn::TypePath) {
                let segments: Vec<String> = p
                    .path
                    .segments
                    .iter()
                    .map(|s| s.ident.to_string())
                    .collect();
                if let Some(last) = segments.last() {
                    self.0.push((segments.clone(), last.clone()));
                }
                syn::visit::visit_type_path(self, p);
            }
        }
        let mut names = Vec::new();
        Names(&mut names).visit_type(ty);
        for (segments, last) in names {
            if !HANDED_OUT.contains(&last.as_str()) {
                continue;
            }
            let ours = if segments.len() > 1 {
                self.own(&segments[0])
            } else {
                !self.imported.contains_key(&last)
            };
            if !ours {
                self.found.push(Found {
                    key: format!("{key}: {}", segments.join("::")),
                    what: What::HandsOut(last),
                });
            }
        }
    }

    fn signature(&mut self, key: &str, sig: &syn::Signature) {
        for input in &sig.inputs {
            if let syn::FnArg::Typed(t) = input {
                self.exposes(key, &t.ty);
            }
        }
        if let syn::ReturnType::Type(_, ty) = &sig.output {
            self.exposes(key, ty);
        }
    }

    fn function(&mut self, key: String, sig: &syn::Signature) {
        self.signature(&key, sig);
        self.found.push(Found {
            key,
            what: What::Function,
        });
    }

    fn items(&mut self, items: &[Item]) {
        self.note_imports(items);
        for item in items {
            self.item(item);
        }
    }

    fn item(&mut self, item: &Item) {
        match item {
            Item::Fn(f) if is_public(&f.vis) && !test_only(&f.attrs) => {
                self.function(self.key(&f.sig.ident.to_string()), &f.sig);
            }
            Item::Impl(imp) if !test_only(&imp.attrs) => {
                let ty = match &*imp.self_ty {
                    Type::Path(p) => p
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
                for member in &imp.items {
                    match member {
                        ImplItem::Fn(f)
                            if (trait_name.is_some() || is_public(&f.vis))
                                && !test_only(&f.attrs) =>
                        {
                            let tail = match &trait_name {
                                Some(t) => format!("{ty}::{t}::{}", f.sig.ident),
                                None => format!("{ty}::{}", f.sig.ident),
                            };
                            self.function(self.key(&tail), &f.sig);
                        }
                        ImplItem::Macro(m) => self.found.push(Found {
                            key: self.key(&format!("{ty}: macro {}", path_name(&m.mac.path))),
                            what: What::Macro,
                        }),
                        _ => {}
                    }
                }
            }
            Item::Trait(t) if is_public(&t.vis) && !test_only(&t.attrs) => {
                for member in &t.items {
                    if let TraitItem::Fn(f) = member {
                        self.function(self.key(&format!("{}::{}", t.ident, f.sig.ident)), &f.sig);
                    }
                }
            }
            Item::Use(u) if is_public(&u.vis) => {
                let mut all = Vec::new();
                leaves(&u.tree, &mut Vec::new(), &mut all);
                for path in all {
                    if !self.own(&path[0]) {
                        self.found.push(Found {
                            key: self.key(&format!("use {}", path.join("::"))),
                            what: What::ExternalReExport,
                        });
                    }
                }
            }
            Item::Mod(m) if !test_only(&m.attrs) => {
                if let Some((_, content)) = &m.content {
                    self.module.push(m.ident.to_string());
                    self.items(content);
                    self.module.pop();
                }
            }
            Item::Struct(s) if is_public(&s.vis) => {
                for (i, field) in s.fields.iter().enumerate() {
                    if is_public(&field.vis) {
                        let name = field
                            .ident
                            .as_ref()
                            .map_or_else(|| i.to_string(), ToString::to_string);
                        self.exposes(&self.key(&format!("{}.{name}", s.ident)), &field.ty);
                    }
                }
            }
            Item::Enum(e) if is_public(&e.vis) => {
                for variant in &e.variants {
                    for field in &variant.fields {
                        self.exposes(
                            &self.key(&format!("{}::{}", e.ident, variant.ident)),
                            &field.ty,
                        );
                    }
                }
            }
            Item::Type(t) if is_public(&t.vis) => {
                self.exposes(&self.key(&t.ident.to_string()), &t.ty);
            }
            Item::Macro(m) => {
                let name = path_name(&m.mac.path);
                let exported = m.mac.path.is_ident("macro_rules")
                    && m.attrs.iter().any(|a| a.path().is_ident("macro_export"));
                let benign = matches!(name.as_str(), "compile_error" | "thread_local")
                    || (m.mac.path.is_ident("macro_rules") && !exported);
                if exported || !benign {
                    self.found.push(Found {
                        key: self.key(&format!("macro {name}")),
                        what: What::Macro,
                    });
                }
            }
            _ => {}
        }
    }
}

fn path_name(path: &syn::Path) -> String {
    path.segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect::<Vec<_>>()
        .join("::")
}

/// The surface of one source text; `module` is where the file stands (`""` for the crate root).
///
/// # Panics
/// The text does not parse.
pub fn surface_of_text(module: &str, modules: &[&str], source: &str) -> Vec<Found> {
    let file = syn::parse_file(source).unwrap_or_else(|e| panic!("{module}: {e}"));
    let mut scan = Scan {
        module: vec![if module.is_empty() {
            "crate".into()
        } else {
            module.to_owned()
        }],
        modules: modules.iter().map(|m| (*m).to_owned()).collect(),
        imported: BTreeMap::new(),
        found: Vec::new(),
    };
    scan.items(&file.items);
    scan.found
}

/// The surface of every source file below `src`, each as the module its file name gives.
///
/// # Panics
/// A file cannot be read or parsed.
pub fn surface(src: &Path) -> Vec<Found> {
    let mut found = Vec::new();
    let mut files: Vec<_> = std::fs::read_dir(src)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "rs"))
        .collect();
    files.sort();
    let stems: Vec<String> = files
        .iter()
        .map(|f| f.file_stem().unwrap().to_string_lossy().into_owned())
        .collect();
    let modules: Vec<&str> = stems.iter().map(String::as_str).collect();
    for (file, stem) in files.iter().zip(&stems) {
        let module = if stem == "lib" { "" } else { stem };
        found.extend(surface_of_text(
            module,
            &modules,
            &std::fs::read_to_string(file).unwrap(),
        ));
    }
    found
}

/// Items that touch a path: each has a call in an attack round of `attack.rs`, in the kind named
/// here, and refuses to run on an async task (`stall.rs`).
pub const ATTACKED: &[(&str, &str)] = &[
    ("tree::Tree::open", "read"),
    ("tree::Tree::stat", "read_dir"),
    ("tree::Tree::exists", "read_dir"),
    ("tree::Tree::read_dir", "read_dir"),
    ("tree::Tree::open_dir", "read_dir"),
    ("tree::Tree::open_file", "read"),
    ("tree::Tree::read", "read"),
    ("tree::Tree::read_files", "read"),
    ("tree::Tree::list", "read_dir"),
    ("tree::Tree::create_dir_all", "create_dir"),
    ("tree::Tree::create_unique_dir", "create_dir"),
    ("tree::Tree::write", "write"),
    ("tree::Tree::rename", "rename"),
    ("tree::Tree::remove_file", "remove"),
    ("tree::Tree::remove_dir", "remove"),
    ("tree::Tree::remove_tree", "remove"),
    ("tree::Tree::remove_unexpected", "remove"),
    ("tree::Tree::chown", "chown"),
    ("tree::Tree::chown_self", "chown"),
    ("tree::Tree::chown_tree", "chown"),
    ("tree::Tree::set_mode", "chown"),
    ("tree::Tree::set_mode_self", "chown"),
    ("trusted::trusted_program", "exec"),
    ("local::read", "local"),
    ("local::read_to_string", "local"),
    ("local::write", "local"),
    ("local::create_dir_all", "local"),
    ("local::create_dir_all_mode", "local"),
    ("local::create_dir", "local"),
    ("local::remove_file", "local"),
    ("local::remove_dir", "local"),
    ("local::remove_dir_all", "local"),
    ("local::read_dir", "local"),
    ("local::metadata", "local"),
    ("local::symlink_metadata", "local"),
    ("local::canonicalize", "local"),
    ("local::rename", "local"),
    ("local::set_mode", "local"),
    ("local::chown", "local"),
    ("local::open", "local"),
    ("local::open_append", "local"),
    ("local::create", "local"),
    ("local::create_new", "local"),
    ("local::open_repository", "local"),
    ("local::init_bare_repository", "local"),
];

/// Items that do disk work on something already open, or only report whether a name is there:
/// each refuses to run on an async task (`stall.rs`).
pub const BLOCKING: &[(&str, &str)] = &[
    ("file::File::sync_all", "flushes an open file"),
    ("file::File::sync_data", "flushes an open file"),
    ("file::File::Read::read", "reads an open file"),
    ("file::File::Read::read_vectored", "reads an open file"),
    ("file::File::Read::read_to_end", "reads an open file"),
    ("file::File::Read::read_to_string", "reads an open file"),
    ("file::File::Write::write", "writes an open file"),
    ("file::File::Write::write_vectored", "writes an open file"),
    ("file::File::Write::flush", "writes an open file"),
    ("file::File::Seek::seek", "seeks an open file"),
    (
        "local::private_dir",
        "makes one fixed directory and takes no path",
    ),
    (
        "local::exists",
        "answers presence and opens nothing (its documentation says so)",
    ),
    (
        "local::is_file",
        "answers presence and opens nothing (its documentation says so)",
    ),
    (
        "local::is_dir",
        "answers presence and opens nothing (its documentation says so)",
    ),
    (
        "local::free_bytes",
        "asks the file system for its free blocks and opens nothing",
    ),
    (
        "tree::Tree::inherited",
        "dups and fstats the standard output, already open, and refuses root",
    ),
    (
        "tree::Dir::stat",
        "the trait of Tree::stat, which is attacked",
    ),
    (
        "tree::Dir::read_dir",
        "the trait of Tree::read_dir, which is attacked",
    ),
    (
        "tree::Dir::read",
        "the trait of Tree::read, which is attacked",
    ),
    (
        "tree::Dir::read_files",
        "the trait of Tree::read_files, which is attacked",
    ),
    (
        "tree::Dir::list",
        "the trait of Tree::list, which is attacked",
    ),
    (
        "tree::Dir::create_dir_all",
        "the trait of Tree::create_dir_all, which is attacked",
    ),
    (
        "tree::Dir::write",
        "the trait of Tree::write, which is attacked",
    ),
    (
        "tree::Dir::remove_file",
        "the trait of Tree::remove_file, which is attacked",
    ),
    (
        "tree::Dir::remove_tree",
        "the trait of Tree::remove_tree, which is attacked",
    ),
    (
        "tree::Dir::remove_unexpected",
        "the trait of Tree::remove_unexpected, which is attacked",
    ),
    ("tree::Tree::Dir::stat", "calls Tree::stat"),
    ("tree::Tree::Dir::read_dir", "calls Tree::read_dir"),
    ("tree::Tree::Dir::read", "calls Tree::read"),
    ("tree::Tree::Dir::read_files", "calls Tree::read_files"),
    ("tree::Tree::Dir::list", "calls Tree::list"),
    (
        "tree::Tree::Dir::create_dir_all",
        "calls Tree::create_dir_all",
    ),
    ("tree::Tree::Dir::write", "calls Tree::write"),
    ("tree::Tree::Dir::remove_file", "calls Tree::remove_file"),
    ("tree::Tree::Dir::remove_tree", "calls Tree::remove_tree"),
    (
        "tree::Tree::Dir::remove_unexpected",
        "calls Tree::remove_unexpected",
    ),
];

/// Items that do no file system work at all, and why.
pub const PURE: &[(&str, &str)] = &[
    ("blocking::Mark::Drop::drop", "a counter on the thread"),
    ("blocking::run", "the bridge itself"),
    ("blocking::allow_here", "the bridge itself"),
    ("blocking::detach", "the bridge itself"),
    ("blocking::check", "the check itself"),
    ("local::Entry::path", "a name already read"),
    ("local::Entry::file_name", "a name already read"),
    ("local::Entry::kind", "a kind already read"),
    ("local::RepositoryError::Display::fmt", "formats a message"),
    ("local::RepositoryError::Error::source", "returns a field"),
    ("tree::Strategy::force", "sets a flag"),
    ("tree::Limits::Default::default", "numbers"),
    ("tree::WriteOpts::new", "builds an options value"),
    ("tree::WriteOpts::replacing_dirs", "builds an options value"),
    ("tree::WriteOpts::syncing_dir", "builds an options value"),
    (
        "tree::Tree::path",
        "returns the path the tree was opened at",
    ),
    (
        "tree::Tree::try_clone",
        "duplicates a descriptor, no disk work",
    ),
    (
        "tree::Tree::meta",
        "fstat of an open descriptor, no disk work",
    ),
    ("tree::Dir::path", "returns the path"),
    (
        "tree::Tree::Dir::path",
        "returns the path the tree was opened at",
    ),
    ("trusted::is_root", "geteuid"),
    ("trusted::is_trusted_owner", "compares a uid"),
    ("trusted::Trusted::path", "returns a field"),
];

/// Every key of the three lists, to its list.
pub fn classified() -> BTreeSet<&'static str> {
    ATTACKED
        .iter()
        .chain(BLOCKING)
        .chain(PURE)
        .map(|(key, _)| *key)
        .collect()
}
