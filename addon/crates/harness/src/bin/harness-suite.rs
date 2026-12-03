//! Runs the SDK suite (`addon/sdk/test`) in Chromium. Exit 0 only if every check passes.
//!
//! `harness-suite [--root DIR] [--out DIR] [--write-widgets] [--no-screenshots]`
#![deny(clippy::disallowed_methods)]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use harness::browser::{Chrome, ChromeConfig};
use harness::suite::{SuiteOptions, run_suite};

fn find_root() -> Option<PathBuf> {
    let mut dir = std::env::current_dir().ok()?;
    loop {
        if rootfs::local::is_file(dir.join("addon/sdk/src/ORDER")) {
            return Some(dir);
        }
        if !dir.pop() {
            return None;
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let mut root = None;
    let mut out = None;
    let mut write_widgets = false;
    let mut screenshots = true;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--root" => root = args.next().map(PathBuf::from),
            "--out" => out = args.next().map(PathBuf::from),
            "--write-widgets" => write_widgets = true,
            "--no-screenshots" => screenshots = false,
            other => {
                eprintln!("unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(root) = root.or_else(find_root) else {
        eprintln!("no repository root found; pass --root");
        return ExitCode::from(2);
    };
    let out = out.unwrap_or_else(|| Path::new(&root).join("addon/sdk/test/out"));
    let chrome = match Chrome::launch(&ChromeConfig::default()).await {
        Ok(c) => c,
        Err(e) => {
            eprintln!("FAIL {e}");
            return ExitCode::FAILURE;
        }
    };
    let result = run_suite(
        &chrome,
        &SuiteOptions {
            root,
            out,
            write_widgets,
            screenshots,
        },
    )
    .await;
    chrome.close().await;
    match result {
        Ok(rep) => {
            for l in &rep.lines {
                println!("{l}");
            }
            if rep.passed {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(e) => {
            eprintln!("FAIL {e}");
            ExitCode::FAILURE
        }
    }
}
