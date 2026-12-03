//! `samples catalogue <homeassistant package dir>` writes `samples/catalogue.json`;
//! `samples check [file.json ...]` validates the library; `samples bundle [--check]` writes
//! `demo/samples.js` and the add-on's copy of the library in `addon/library`. Run from anywhere inside the repository.

mod catalogue;
mod check;
mod expr;
mod model;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage: samples catalogue <homeassistant package dir> | samples check [file.json ...] | samples bundle [--check]";

fn root() -> Result<PathBuf, String> {
    let mut dir = std::env::current_dir().map_err(|e| e.to_string())?;
    loop {
        if dir.join("samples").join("SCHEMA.md").is_file() {
            return Ok(dir);
        }
        if !dir.pop() {
            return Err("run inside the ha-app-builder repository".into());
        }
    }
}

/// Icon names defined in `demo/icons.js`, one `name: '...'` entry per line.
fn icons(root: &Path) -> Result<BTreeSet<String>, String> {
    let path = root.join("demo").join("icons.js");
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let names: BTreeSet<String> = text
        .lines()
        .filter_map(|l| l.trim_start().split_once(':'))
        .map(|(k, _)| k.trim())
        .filter(|k| !k.is_empty() && k.chars().all(|c| c.is_ascii_lowercase()))
        .map(str::to_string)
        .collect();
    if names.is_empty() {
        return Err(format!("{}: no icons", path.display()));
    }
    Ok(names)
}

fn sample_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    let dir = root.join("samples");
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(Result::ok)
        .map(|d| d.path())
        .filter(|p| {
            p.extension().is_some_and(|x| x == "json")
                && p.file_stem().is_some_and(|s| s != "catalogue")
        })
        .collect();
    files.sort();
    Ok(files)
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string()
}

fn load(path: &Path) -> Result<model::CategoryFile, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// The services catalogue under `samples/`: this tool reads the file, the type parses its text.
fn load_catalogue(root: &Path) -> Result<catalogue::Catalogue, String> {
    let path = root.join("samples").join("catalogue.json");
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    catalogue::Catalogue::load(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Loads and checks the files; returns them when everything is clean.
fn check_all(root: &Path, files: &[PathBuf]) -> Result<Vec<model::CategoryFile>, usize> {
    let mut failures = 0;
    let report = |msg: String, failures: &mut usize| {
        eprintln!("{msg}");
        *failures += 1;
    };
    let cat = match load_catalogue(root) {
        Ok(c) => c,
        Err(e) => {
            report(e, &mut failures);
            return Err(failures);
        }
    };
    let icons = match icons(root) {
        Ok(i) => i,
        Err(e) => {
            report(e, &mut failures);
            return Err(failures);
        }
    };
    let ctx = check::Ctx {
        cat: &cat,
        icons: &icons,
    };
    let mut loaded = Vec::new();
    let mut ids: BTreeMap<String, String> = BTreeMap::new();
    for path in files {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        match load(path) {
            Err(e) => report(e, &mut failures),
            Ok(f) => {
                for e in check::check_file(&ctx, &stem(path), &f) {
                    report(format!("{name}: {e}"), &mut failures);
                }
                for s in &f.samples {
                    if let Some(other) = ids.insert(s.id.clone(), name.clone()) {
                        report(
                            format!("{name}: {}: id also used in {other}", s.id),
                            &mut failures,
                        );
                    }
                }
                loaded.push(f);
            }
        }
    }
    if failures > 0 {
        Err(failures)
    } else {
        let versions: usize = loaded
            .iter()
            .flat_map(|f| &f.samples)
            .map(|s| 1 + s.followups.len())
            .sum();
        let samples: usize = loaded.iter().map(|f| f.samples.len()).sum();
        println!(
            "{samples} samples, {versions} versions, {} categories: clean against Home Assistant {}",
            loaded.len(),
            cat.ha_version
        );
        Ok(loaded)
    }
}

fn bundle(root: &Path, check_only: bool) -> Result<(), String> {
    let files = sample_files(root)?;
    let loaded = check_all(root, &files).map_err(|n| format!("{n} problems; not bundling"))?;
    let cat = load_catalogue(root)?;
    let mut by_id: BTreeMap<String, model::CategoryFile> = loaded
        .into_iter()
        .map(|f| (f.category.id.clone(), f))
        .collect();
    let mut categories = Vec::new();
    for id in check::CATEGORIES {
        if let Some(f) = by_id.remove(*id) {
            let mut c = serde_json::to_value(&f.category).map_err(|e| e.to_string())?;
            c["samples"] = serde_json::to_value(&f.samples).map_err(|e| e.to_string())?;
            categories.push(c);
        }
    }
    let body = serde_json::json!({ "ha_version": cat.ha_version, "categories": categories });
    let text = format!(
        "// Generated by `samples bundle` from samples/*.json. Do not edit.\nwindow.SAMPLES = {};\n",
        serde_json::to_string(&body).map_err(|e| e.to_string())?
    );
    let out = root.join("demo").join("samples.js");
    if check_only {
        let current = fs::read_to_string(&out).unwrap_or_default();
        if current != text {
            return Err("demo/samples.js is stale: run `samples bundle`".into());
        }
        println!("demo/samples.js is current");
    } else {
        fs::write(&out, text).map_err(|e| format!("{}: {e}", out.display()))?;
        println!("wrote {}", out.display());
    }
    mirror_library(root, check_only)
}

/// The add-on's Docker context is `addon/`, so `addon/library` holds an exact copy of
/// `samples/*.json`; `--check` fails on any difference, missing file or extra file.
fn mirror_library(root: &Path, check_only: bool) -> Result<(), String> {
    let src = root.join("samples");
    let dst = root.join("addon").join("library");
    let json_names = |dir: &Path| -> Result<BTreeMap<String, PathBuf>, String> {
        let mut out = BTreeMap::new();
        let Ok(entries) = fs::read_dir(dir) else {
            return Ok(out);
        };
        for entry in entries {
            let path = entry.map_err(|e| e.to_string())?.path();
            if path.extension().is_some_and(|x| x == "json") {
                let name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                out.insert(name, path);
            }
        }
        Ok(out)
    };
    let want = json_names(&src)?;
    let have = json_names(&dst)?;
    let mut stale = Vec::new();
    for (name, path) in &want {
        let body = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let target = dst.join(name);
        if fs::read(&target).ok().as_deref() == Some(body.as_slice()) {
            continue;
        }
        if check_only {
            stale.push(name.clone());
        } else {
            fs::create_dir_all(&dst).map_err(|e| format!("{}: {e}", dst.display()))?;
            fs::write(&target, body).map_err(|e| format!("{}: {e}", target.display()))?;
        }
    }
    for (name, path) in &have {
        if want.contains_key(name) {
            continue;
        }
        if check_only {
            stale.push(name.clone());
        } else {
            fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    if check_only && !stale.is_empty() {
        return Err(format!(
            "addon/library differs from samples/ ({}): run `samples bundle`",
            stale.join(", ")
        ));
    }
    println!(
        "addon/library {}",
        if check_only { "is current" } else { "written" }
    );
    Ok(())
}

fn run(args: &[String]) -> Result<(), String> {
    let root = root()?;
    match args.first().map(String::as_str) {
        Some("catalogue") => {
            let ha = args.get(1).ok_or(USAGE)?;
            let cat = catalogue::build(Path::new(ha))?;
            let out = root.join("samples").join("catalogue.json");
            let text = serde_json::to_string_pretty(&cat).map_err(|e| e.to_string())? + "\n";
            fs::write(&out, text).map_err(|e| format!("{}: {e}", out.display()))?;
            println!(
                "Home Assistant {}: {} services, {} platforms, {} device class lists -> {}",
                cat.ha_version,
                cat.services.len(),
                cat.platforms.len(),
                cat.device_classes.len(),
                out.display()
            );
            Ok(())
        }
        Some("check") => {
            let files = if args.len() > 1 {
                args[1..].iter().map(PathBuf::from).collect()
            } else {
                sample_files(&root)?
            };
            check_all(&root, &files)
                .map(|_| ())
                .map_err(|n| format!("{n} problems"))
        }
        Some("bundle") => bundle(&root, args.get(1).is_some_and(|a| a == "--check")),
        _ => Err(USAGE.into()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
