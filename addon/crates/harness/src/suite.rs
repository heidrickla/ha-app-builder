//! The SDK suite (`addon/sdk/test`) in this crate's Chromium: the page is assembled from the SDK
//! sources, the samples and the schema tables, the in-page test app runs against the in-page mock
//! panel under virtual time, and the results print as before. The scenes are screenshotted.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use chromiumoxide::cdp::browser_protocol::emulation::EventVirtualTimeBudgetExpired;
use serde_json::{Map, Value, json};

use crate::Error;
use crate::assets::{HEAD_PREFIX, ICONS_JSON, SDK_CSS, SDK_JS};
use crate::browser::Chrome;
use crate::cdp::{Events, Tab};
use crate::side::Side;

const SLICE_MS: u64 = 10;
const TEST_BUDGET_MS: u64 = 600_000;
const NOPANEL_BUDGET_MS: u64 = 120_000;
/// The feed lifecycle suite waits out its retries and one first-load timeout.
const LIFECYCLE_BUDGET_MS: u64 = 120_000;
const SCENE_BUDGET_MS: u64 = 60_000;

#[derive(Debug, Clone)]
pub struct SuiteOptions {
    /// The repository root (holds `addon/` and `samples/`).
    pub root: PathBuf,
    /// Where the harness page and the screenshots go.
    pub out: PathBuf,
    /// Regenerate `addon/sdk/widgets.json` from the runtime schema before testing.
    pub write_widgets: bool,
    pub screenshots: bool,
}

#[derive(Debug, Default)]
pub struct SuiteReport {
    pub lines: Vec<String>,
    pub passed: bool,
    pub checks: usize,
}

fn read(path: &Path) -> Result<String, Error> {
    rootfs::local::read_to_string(path)
        .map_err(|e| Error::Other(format!("{}: {e}", path.display())))
}

fn json_of(path: &Path) -> Result<Value, Error> {
    serde_json::from_str(&read(path)?).map_err(|e| Error::Other(format!("{}: {e}", path.display())))
}

/// The samples with a preview, as the page lists them.
fn samples(root: &Path) -> Result<Vec<Value>, Error> {
    let mut files: Vec<PathBuf> = rootfs::local::read_dir(root.join("samples"))
        .map_err(|e| Error::Other(format!("samples: {e}")))?
        .into_iter()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    let mut out = Vec::new();
    for f in files {
        let d = json_of(&f)?;
        let Some(list) = d.get("samples").and_then(Value::as_array) else {
            continue;
        };
        for s in list {
            out.push(json!({
                "id": s["id"],
                "category": d["category"]["id"],
                "name": s["name"],
                "access": s.get("access").cloned().unwrap_or_else(|| json!({})),
                "preview": s.get("preview").cloned().unwrap_or_else(|| json!({})),
            }));
        }
    }
    Ok(out)
}

/// Top-level field names of a Fields cell: the first backticked word of each comma-separated piece.
fn field_names(cell: &str) -> Vec<String> {
    let mut pieces = Vec::new();
    let (mut depth, mut tick, mut cur) = (0i32, false, String::new());
    for ch in cell.chars() {
        match ch {
            '`' => tick = !tick,
            '(' | '{' | '[' if !tick => depth += 1,
            ')' | '}' | ']' if !tick => depth -= 1,
            ',' if !tick && depth == 0 => {
                pieces.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(ch);
    }
    pieces.push(cur);
    let mut out = Vec::new();
    for p in pieces {
        let Some(rest) = p.trim_start().strip_prefix('`') else {
            continue;
        };
        let Some((name, mut after)) = rest.split_once('`') else {
            continue;
        };
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        out.push(name.to_string());
        after = after.strip_prefix('?').unwrap_or(after);
        if let Some(alt) = after.strip_prefix(" or `").and_then(|a| a.split_once('`'))
            && !alt.0.is_empty()
            && alt.0.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            out.push(alt.0.to_string());
        }
    }
    out
}

/// The type and Fields columns of the widget tables in SCHEMA.md.
fn schema_tables(root: &Path) -> Result<Value, Error> {
    let text = read(&root.join("samples/SCHEMA.md"))?;
    let a = text
        .find("### Widgets")
        .ok_or_else(|| Error::Other("SCHEMA.md has no Widgets section".into()))?;
    let b = text
        .find("### Extensions")
        .ok_or_else(|| Error::Other("SCHEMA.md has no Extensions section".into()))?;
    let mut types = Map::new();
    for line in text[a..b].lines() {
        let Some(rest) = line.strip_prefix("| `") else {
            continue;
        };
        let Some((ty, rest)) = rest.split_once("` | ") else {
            continue;
        };
        if ty.is_empty() || !ty.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let Some(body) = rest.strip_suffix(" |") else {
            continue;
        };
        let Some(cut) = body.rfind(" | ") else {
            continue;
        };
        if body[cut + 3..].is_empty() || body[cut + 3..].contains('|') {
            continue;
        }
        if ty != "type" {
            types.insert(ty.to_string(), json!(field_names(&body[..cut])));
        }
    }
    Ok(Value::Object(types))
}

fn js_json(v: &Value) -> String {
    v.to_string()
        .replace("</", "<\\/")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// The harness page: the data, the in-page panel, and the test app.
///
/// # Errors
/// When a source file cannot be read or parsed.
pub fn build_page(root: &Path) -> Result<String, Error> {
    let dir = root.join("addon/sdk/test");
    let widgets = root.join("addon/sdk/widgets.json");
    let data = json!({
        "head": HEAD_PREFIX,
        "sdk": SDK_JS,
        "css": SDK_CSS,
        "icons": serde_json::from_str::<Value>(ICONS_JSON).map_err(|e| Error::Other(format!("icons: {e}")))?,
        "samples": samples(root)?,
        "schema": schema_tables(root)?,
        "widgets": if rootfs::local::exists(&widgets) { json_of(&widgets)? } else { json!({}) },
        "app": read(&dir.join("app.js"))?,
    });
    let html = read(&dir.join("harness.html"))?;
    Ok(html
        .replace("/*PANEL*/", &read(&dir.join("panel.js"))?)
        .replace("/*DATA*/", &format!("window.AB_DATA = {};", js_json(&data))))
}

struct Run {
    page: Tab,
    side: Arc<Side>,
    budget: Events<EventVirtualTimeBudgetExpired>,
}

impl Run {
    async fn start(chrome: &Chrome, width: i64, height: i64) -> Result<Self, Error> {
        let page = chrome.new_page().await?;
        let budget = page.events::<EventVirtualTimeBudgetExpired>().await?;
        page.send(
            "Emulation.setDeviceMetricsOverride",
            json!({"width": width, "height": height, "deviceScaleFactor": 1, "mobile": false}),
        )
        .await?;
        let target = page.target_id();
        let policy = json!({"policy": "pause", "initialVirtualTime": 1_767_268_800.0});
        let side = Arc::new(
            Side::connect(
                &chrome.ws_url(),
                &target,
                vec![("Emulation.setVirtualTimePolicy".into(), policy.clone())],
            )
            .await?,
        );
        page.send("Emulation.setVirtualTimePolicy", policy).await?;
        Ok(Self { page, side, budget })
    }

    async fn advance(&mut self, ms: u64) -> Result<(), Error> {
        while self.budget.ready().is_some() {}
        #[allow(clippy::cast_precision_loss)]
        let advance = json!({"policy": "advance", "budget": ms as f64});
        let frame = self.side.frame().is_some().then(|| Arc::clone(&self.side));
        let before = frame.as_ref().map_or(0, |s| s.budget_count());
        self.page
            .send("Emulation.setVirtualTimePolicy", advance.clone())
            .await?;
        let frame = match frame {
            Some(f)
                if f.frame_call("Emulation.setVirtualTimePolicy", advance)
                    .await
                    .is_ok() =>
            {
                Some(f)
            }
            _ => None,
        };
        self.budget
            .next_within("virtual time to advance", Duration::from_secs(15))
            .await?;
        if let Some(f) = frame {
            f.wait_budget(before).await?;
        }
        Ok(())
    }

    /// Loads `url` and runs virtual time until the harness page reports `DONE`; returns the result.
    async fn run(&mut self, url: &str, budget_ms: u64) -> Result<Option<Value>, Error> {
        // The navigation needs the renderer to run, so it is sent while time advances.
        let nav = {
            let page = self.page.clone();
            let url = url.to_string();
            tokio::spawn(async move { page.send("Page.navigate", json!({"url": url})).await })
        };
        let mut spent = 0;
        while spent < budget_ms {
            self.advance(SLICE_MS).await?;
            spent += SLICE_MS;
            if nav.is_finished() {
                if let Ok(Err(e)) = nav.await {
                    return Err(e);
                }
                return self.poll_loop(spent, budget_ms).await;
            }
            if spent >= 20_000 {
                nav.abort();
                return Err(Error::Browser(
                    "Page.navigate did not complete in 20 s of virtual time".into(),
                ));
            }
        }
        Ok(None)
    }

    async fn poll_loop(&mut self, mut spent: u64, budget_ms: u64) -> Result<Option<Value>, Error> {
        while spent < budget_ms {
            self.advance(SLICE_MS).await?;
            spent += SLICE_MS;
            if spent.is_multiple_of(100) {
                let r = self.page.send("Runtime.evaluate",
                    json!({"expression": "document.title === 'DONE' ? document.getElementById('abresult').textContent : ''", "returnByValue": true}),
                )
                .await?;
                if let Some(text) = r["result"]["value"].as_str().filter(|t| !t.is_empty()) {
                    return serde_json::from_str(text)
                        .map(Some)
                        .map_err(|e| Error::Other(format!("result: {e}")));
                }
            }
        }
        Ok(None)
    }

    async fn close(self) {
        self.side.close();
        self.page.close().await;
    }
}

fn print_result(res: &Value, lines: &mut Vec<String>) -> (usize, usize) {
    let tests = res["tests"].as_array().cloned().unwrap_or_default();
    let mut failed = 0;
    for t in &tests {
        let ok = t["ok"] == true;
        if !ok {
            failed += 1;
        }
        let mut l = format!(
            "{}{}: {}",
            if ok { "ok   " } else { "FAIL " },
            t["suite"].as_str().unwrap_or(""),
            t["name"].as_str().unwrap_or("")
        );
        if !ok {
            let _ = write!(l, "\n       {}", t["detail"].as_str().unwrap_or(""));
        }
        lines.push(l);
    }
    if let Some(c) = res.get("counts").filter(|c| !c.is_null()) {
        lines.push(format!(
            "samples rendered clean: {} of {} ({} refuse samples have no preview cards)",
            c["clean"],
            c["samples"],
            res["skipped"].as_u64().unwrap_or(0)
        ));
        for p in res["sampleProblems"]
            .as_array()
            .into_iter()
            .flatten()
            .take(40)
        {
            lines.push(format!("  problem: {}", p.as_str().unwrap_or("")));
        }
    }
    if let Some(v) = res["viewport"]
        .as_array()
        .filter(|v| v.first().and_then(Value::as_i64) != Some(390))
    {
        lines.push(format!("FAIL viewport is {v:?}"));
        failed += 1;
    }
    if let Some(d) = res["strayDiags"].as_array().filter(|d| !d.is_empty()) {
        lines.push(format!(
            "FAIL stray diag errors: {:?}",
            d.iter().take(5).collect::<Vec<_>>()
        ));
        failed += 1;
    }
    (tests.len(), failed)
}

fn widgets_json(schemas: &Map<String, Value>) -> Result<String, Error> {
    let mut sorted = Map::new();
    let mut keys: Vec<&String> = schemas.keys().collect();
    keys.sort();
    for k in keys {
        sorted.insert(k.clone(), schemas[k].clone());
    }
    let mut buf = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
    serde::Serialize::serialize(&Value::Object(sorted), &mut ser)
        .map_err(|e| Error::Other(e.to_string()))?;
    buf.push(b'\n');
    String::from_utf8(buf).map_err(|e| Error::Other(e.to_string()))
}

const SCENES: &[(&str, &str, i64)] = &[
    (
        "scene-samples-dark",
        "mode=scene&scene=sample:heating-schedule,night-lights,low-batteries",
        1800,
    ),
    (
        "scene-samples-light",
        "mode=scene&theme=light&scene=sample:heating-schedule,night-lights,low-batteries",
        1800,
    ),
    ("scene-long-names", "mode=scene&scene=long", 1500),
    ("scene-empty-lists", "mode=scene&scene=empty", 844),
    ("scene-unavailable", "mode=scene&scene=unavailable", 844),
    ("scene-error-cards", "mode=scene&scene=error", 420),
    ("scene-dialog", "mode=scene&scene=dialog", 844),
    ("scene-undo-toast", "mode=scene&scene=toast", 420),
];

async fn load_and_run(
    chrome: &Chrome,
    url: &str,
    height: i64,
    budget: u64,
) -> Result<Option<Value>, Error> {
    let mut run = Run::start(chrome, 500, height).await?;
    let res = run.run(url, budget).await;
    run.close().await;
    res
}

/// Runs blocking file work off the async executor.
async fn off<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    rootfs::blocking::run(work)
        .await
        .map_err(|e| Error::Other(format!("file work did not finish: {e}")))?
}

/// Runs the suite and the scenes.
///
/// # Errors
/// When a source cannot be read or Chromium fails; a failing check is a failed report instead.
pub async fn run_suite(chrome: &Chrome, opts: &SuiteOptions) -> Result<SuiteReport, Error> {
    let (out, root) = (opts.out.clone(), opts.root.clone());
    let (out, html) = off(move || {
        rootfs::local::create_dir_all(&out)
            .map_err(|e| Error::Other(format!("{}: {e}", out.display())))?;
        let html = build_page(&root)?;
        rootfs::local::write(out.join("harness.html"), html.as_bytes())
            .map_err(|e| Error::Other(format!("harness.html: {e}")))?;
        let canonical =
            rootfs::local::canonicalize(&out).map_err(|e| Error::Other(e.to_string()))?;
        Ok((canonical, html))
    })
    .await?;
    let url = format!("file://{}/harness.html", out.display());
    let _ = html;
    let mut rep = SuiteReport {
        passed: true,
        ..SuiteReport::default()
    };
    rep.lines
        .push(format!("built {} bytes of SDK", SDK_JS.len()));

    if opts.write_widgets {
        let res = load_and_run(chrome, &format!("{url}#mode=test"), 844, TEST_BUDGET_MS).await?;
        let schemas = res
            .as_ref()
            .and_then(|r| r["schemas"].as_object().cloned())
            .filter(|s| !s.is_empty());
        let Some(schemas) = schemas else {
            rep.lines.push("FAIL no schemas in the result".into());
            rep.passed = false;
            return Ok(rep);
        };
        let (root, out) = (opts.root.clone(), out.clone());
        let widgets = widgets_json(&schemas)?;
        off(move || {
            rootfs::local::write(root.join("addon/sdk/widgets.json"), widgets)
                .map_err(|e| Error::Other(format!("widgets.json: {e}")))?;
            let html = build_page(&root)?;
            rootfs::local::write(out.join("harness.html"), html.as_bytes())
                .map_err(|e| Error::Other(format!("harness.html: {e}")))
        })
        .await?;
        rep.lines.push("addon/sdk/widgets.json written".into());
    }

    // The panel promises no order between a facts subscription's first event and its reply, so the suites
    // that talk to a panel run under each (`ack`, read by sdk/test/panel.js).
    for (hash, budget) in [
        ("mode=test&ack=event", TEST_BUDGET_MS),
        ("mode=test&ack=reply", TEST_BUDGET_MS),
        ("mode=nopanel", NOPANEL_BUDGET_MS),
        ("mode=lifecycle&ack=event", LIFECYCLE_BUDGET_MS),
        ("mode=lifecycle&ack=reply", LIFECYCLE_BUDGET_MS),
    ] {
        let res = load_and_run(chrome, &format!("{url}#{hash}"), 844, budget).await?;
        let Some(res) = res else {
            rep.lines.push(format!(
                "FAIL no result from {hash}: the harness did not finish"
            ));
            rep.passed = false;
            continue;
        };
        let (n, failed) = print_result(&res, &mut rep.lines);
        rep.checks += n;
        if failed > 0 {
            rep.passed = false;
        }
        rep.lines.push(format!(
            "{} of {} checks passed ({hash})",
            n.saturating_sub(failed),
            n
        ));
    }

    if opts.screenshots {
        for (name, hash, height) in SCENES {
            let mut run = Run::start(chrome, 500, *height).await?;
            let done = run
                .run(&format!("{url}#{hash}&h={height}"), SCENE_BUDGET_MS)
                .await;
            let shot = match done {
                Ok(Some(_)) => {
                    let r = run.page.send("Page.captureScreenshot",
                        json!({"format": "png", "clip": {"x": 0, "y": 0, "width": 390, "height": height, "scale": 1}}),
                    )
                    .await;
                    r.map(|r| r["data"].as_str().unwrap_or_default().to_string())
                }
                Ok(None) => Err(Error::Browser("the scene did not finish".into())),
                Err(e) => Err(e),
            };
            run.close().await;
            match shot.map(|d| base64::engine::general_purpose::STANDARD.decode(d)) {
                Ok(Ok(png)) if !png.is_empty() => {
                    let target = out.join(format!("{name}.png"));
                    off(move || {
                        rootfs::local::write(&target, png)
                            .map_err(|e| Error::Other(format!("{}: {e}", target.display())))
                    })
                    .await?;
                    rep.lines.push(format!("screenshot {name}.png"));
                }
                other => {
                    rep.lines.push(format!(
                        "FAIL screenshot {name}: {}",
                        other.map_or_else(|e| e.to_string(), |_| "empty".into())
                    ));
                    rep.passed = false;
                }
            }
        }
    }
    Ok(rep)
}
