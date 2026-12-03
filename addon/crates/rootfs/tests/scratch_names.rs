//! Every name this crate makes on a file system, a scratch file or a derived name included, is
//! made so that a name that is already there makes the call fail: `O_EXCL` beneath an open
//! directory, or `mkdir`. The names root chooses itself are random, so a squatter cannot be
//! planted at them, and the property is read from the source: a function that creates a file
//! with `O_CREAT` and no `O_EXCL`, or with `std::fs::write` or `File::create`, is refused unless
//! it is listed here with the reason it names no file of its own choosing.
//!
//! The scan must be able to fail: the second test runs it on text that breaks the rule.
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeSet;
use std::path::Path;

use syn::visit::Visit;

/// The functions that create a file under a name their caller chose, walked and not derived.
const CALLER_NAMED: [(&str, &str); 2] = [("local.rs", "open_append"), ("local.rs", "create")];

#[derive(Default)]
struct Creations {
    function: Vec<String>,
    /// Per function: whether it names `O_CREAT`, `O_EXCL` or creates through the std API.
    creat: BTreeSet<String>,
    excl: BTreeSet<String>,
    std_create: BTreeSet<String>,
}

fn test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("cfg") && a.parse_args::<syn::Ident>().is_ok_and(|i| i == "test")
    })
}

impl Creations {
    fn here(&self) -> String {
        self.function.join("::")
    }
}

impl<'ast> Visit<'ast> for Creations {
    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        if !test_only(&m.attrs) {
            syn::visit::visit_item_mod(self, m);
        }
    }

    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        if test_only(&f.attrs) {
            return;
        }
        self.function.push(f.sig.ident.to_string());
        syn::visit::visit_item_fn(self, f);
        self.function.pop();
    }

    fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
        if test_only(&f.attrs) {
            return;
        }
        self.function.push(f.sig.ident.to_string());
        syn::visit::visit_impl_item_fn(self, f);
        self.function.pop();
    }

    fn visit_expr_path(&mut self, e: &'ast syn::ExprPath) {
        let parts: Vec<String> = e
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect();
        let tail: Vec<&str> = parts.iter().rev().take(2).map(String::as_str).collect();
        match tail.as_slice() {
            ["CREATE", "OFlags"] => {
                self.creat.insert(self.here());
            }
            ["EXCL", "OFlags"] => {
                self.excl.insert(self.here());
            }
            ["write" | "copy", "fs"] | ["create", "File"] => {
                self.std_create.insert(self.here());
            }
            _ => {}
        }
        syn::visit::visit_expr_path(self, e);
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if call.method == "create" || call.method == "create_new" {
            let literal_true = call
                .args
                .first()
                .is_some_and(|a| matches!(a, syn::Expr::Lit(l) if matches!(&l.lit, syn::Lit::Bool(b) if b.value)));
            if call.method == "create" && literal_true {
                self.std_create.insert(self.here());
            }
        }
        syn::visit::visit_expr_method_call(self, call);
    }
}

/// The functions of `text` that can create a file without `O_EXCL`.
fn offenders(text: &str) -> BTreeSet<String> {
    let mut found = Creations::default();
    found.visit_file(&syn::parse_file(text).unwrap());
    let mut out: BTreeSet<String> = found.std_create.clone();
    out.extend(found.creat.difference(&found.excl).cloned());
    out
}

#[test]
fn every_file_this_crate_creates_is_made_with_o_excl_or_is_named_by_its_caller() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut unlisted = Vec::new();
    let mut seen = BTreeSet::new();
    let mut files: Vec<_> = std::fs::read_dir(&src)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "rs"))
        .collect();
    files.sort();
    for file in files {
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        for function in offenders(&std::fs::read_to_string(&file).unwrap()) {
            let last = function.rsplit("::").next().unwrap().to_owned();
            if CALLER_NAMED.contains(&(name.as_str(), last.as_str())) {
                seen.insert((name.clone(), last));
            } else {
                unlisted.push(format!("{name}: {function}"));
            }
        }
    }
    assert!(
        unlisted.is_empty(),
        "these create a file without O_EXCL: {unlisted:?}"
    );
    let listed: BTreeSet<_> = CALLER_NAMED
        .iter()
        .map(|(f, n)| ((*f).to_owned(), (*n).to_owned()))
        .collect();
    assert_eq!(seen, listed, "a listed function no longer creates a file");
}

#[test]
fn the_scan_sees_each_way_to_create_a_file_without_o_excl() {
    let cases = [
        "fn scratch() { rustix::fs::openat(d, n, OFlags::WRONLY | OFlags::CREATE, m); }",
        "fn scratch() { std::fs::write(&p, b); }",
        "fn scratch() { fs::File::create(&p); }",
        "fn scratch() { OpenOptions::new().create(true).open(p); }",
        "impl T { fn scratch(&self) { fs::copy(a, b); } }",
    ];
    for text in cases {
        assert_eq!(
            offenders(text).len(),
            1,
            "the scan missed a creation without O_EXCL in: {text}"
        );
    }
    for text in [
        "fn scratch() { openat(d, n, OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL, m); }",
        "fn scratch() { OpenOptions::new().create_new(true).open(p); }",
        "#[cfg(test)] fn scratch() { std::fs::write(&p, b); }",
    ] {
        assert!(offenders(text).is_empty(), "false alarm on: {text}");
    }
}
