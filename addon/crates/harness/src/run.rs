//! The browser checks of architecture section 12, run in Chromium against the mock home, and the
//! acceptance runner. Each check yields a `checks::CheckResult` whose diagnostics read as the
//! section 12 output lines.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use checks::{Bundle, CheckResult, Diagnostic, Status};
use manifest_rules::{Access, Catalogue};
use serde_json::Value;

use crate::Error;
use crate::browser::Chrome;
use crate::fixtures::{Acceptance, ExpectCall, Fixtures, Locator, Step, Test, Viewport};
use crate::mock::{CallRecord, Home, MockHome, services_from_catalogue};
use crate::page::compose;
use crate::session::{
    AppMeta, DESKTOP, LEFT_FOR, PHONE, Session, SessionOptions, Viewport as Screen, ready_left,
};

const READY_MS: u64 = 10_000;
const SETTLE_MS: u64 = 600;
const AXE_TAGS: [&str; 4] = ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"];

/// One check of a sample version (architecture section 8) with its targets already mapped to the
/// built app's entity ids.
#[derive(Debug, Clone, Default)]
pub struct SampleCheck {
    pub call: Option<String>,
    pub target: Option<String>,
    pub forbid: Vec<String>,
}

pub struct BrowserInput<'a> {
    pub bundle: &'a Bundle,
    pub catalogue: &'a Catalogue,
    /// The home of the sample the app is built from, which every check other than the app's own
    /// acceptance scenarios renders against: the home its plan and static checks read.
    pub home: Option<&'a Fixtures>,
    /// The checks of the sample the app was built from, for the mapping rule of section 8.
    pub sample_checks: &'a [SampleCheck],
    /// `axe.min.js`; else `AB_AXE`, then `/opt/app-builder/harness/axe.min.js`.
    pub axe: Option<PathBuf>,
    /// Where report screenshots go, one PNG per scenario.
    pub screenshots: Option<PathBuf>,
}

struct Ctx<'a> {
    chrome: &'a Chrome,
    page: String,
    meta: AppMeta,
    access: Access,
    catalogue: &'a Catalogue,
    base: Fixtures,
    acceptance: Option<Acceptance>,
    /// The calls the app's owned automations and scripts make (`checks::owned_calls`).
    owned_calls: Vec<checks::OwnedCall>,
    shots: Option<&'a Path>,
}

fn diag(path: &str, rule: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        path: path.to_string(),
        line: None,
        column: None,
        rule: rule.to_string(),
        message: message.into(),
    }
}

fn result(id: &'static str, diagnostics: Vec<Diagnostic>) -> CheckResult {
    let status = if diagnostics.is_empty() {
        Status::Pass
    } else {
        Status::Fail
    };
    CheckResult {
        id,
        status,
        diagnostics,
    }
}

fn not_run(id: &'static str) -> CheckResult {
    CheckResult {
        id,
        status: Status::NotRun,
        diagnostics: Vec::new(),
    }
}

fn norm(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn screen(v: Viewport) -> Screen {
    match v {
        Viewport::Phone => PHONE,
        Viewport::Desktop => DESKTOP,
    }
}

fn opts(v: Screen, dark: bool) -> SessionOptions {
    SessionOptions {
        viewport: v,
        dark,
        virtual_time: true,
        reduced_motion: false,
    }
}

impl Ctx<'_> {
    async fn open(
        &self,
        fx: &Fixtures,
        v: Screen,
        dark: bool,
        empty: bool,
    ) -> Result<Session, Error> {
        let mut home = Home::new(fx, &self.access, services_from_catalogue(self.catalogue));
        home.empty_queries = empty;
        Session::start(
            self.chrome,
            MockHome::new(home),
            &self.meta,
            &self.page,
            opts(v, dark),
        )
        .await
    }

    async fn shot(&self, s: &Session, name: &str) {
        if let (Some(dir), Ok(png)) = (self.shots, s.screenshot().await) {
            let (dir, file) = (dir.to_path_buf(), format!("{name}.png"));
            let _ = rootfs::blocking::run(move || {
                rootfs::local::create_dir_all(&dir)?;
                rootfs::local::write(dir.join(file), png)
            })
            .await;
        }
    }

    /// The `render_phone` conditions on a loaded session.
    async fn conditions(
        &self,
        s: &mut Session,
        no_error_card: bool,
    ) -> Result<Vec<Diagnostic>, Error> {
        let mut out = Vec::new();
        let p = "index.html";
        let ready = s.wait_ready(READY_MS).await?;
        s.pump(SETTLE_MS).await?;
        let host = s.host_state().await?;
        // A navigation before the page's own load event leaves the load count at one and its frame
        // event can be lost with the frame, so the ready probe's own evidence counts too.
        let left = host["blanked"] == true
            || host["loads"].as_u64().unwrap_or(1) > 1
            || !s.navigations.is_empty()
            || ready_left(&ready);
        if let Err(reason) = &ready
            && !left
        {
            out.push(diag(p, "ready", reason.clone()));
        }
        if let Err(reason) = &ready
            && let Some(url) = reason.strip_prefix(LEFT_FOR)
            && s.navigations.is_empty()
        {
            out.push(diag(p, "navigation", format!("the app navigated to {url}")));
        }
        for m in s.problems() {
            let (rule, text) = match m.split_once(": ") {
                Some(("console.error", t)) => ("console-error", t.to_string()),
                Some(("uncaught", t)) => ("exception", t.to_string()),
                Some(("log", t)) => ("log-error", t.to_string()),
                _ => ("problem", m.clone()),
            };
            out.push(diag(p, rule, text));
        }
        for d in &s.mock().lock().diags {
            if d.level == "error" {
                out.push(diag(p, "diag", d.message.clone()));
            }
        }
        for url in s.blocked_requests() {
            out.push(diag(
                p,
                "request",
                format!("the page requested {url}; only data:, blob: and about: URLs load"),
            ));
        }
        for url in &s.navigations {
            out.push(diag(p, "navigation", format!("the app navigated to {url}")));
        }
        if left {
            out.push(diag(
                p,
                "navigation",
                "the app tried to leave its page and was stopped",
            ));
            return Ok(dedupe(out));
        }
        if out.iter().any(|d| d.rule == "ready") {
            return Ok(dedupe(out));
        }
        let facts = s.eval_iso("__ab.facts()", false).await?;
        let (sw, iw) = (
            facts["scrollWidth"].as_f64().unwrap_or(0.0),
            facts["innerWidth"].as_f64().unwrap_or(0.0),
        );
        if sw > iw {
            out.push(diag(
                p,
                "overflow",
                format!("the page is {sw} px wide in a {iw} px viewport"),
            ));
        }
        if facts["content"] != true {
            out.push(diag(p, "content", "nothing visible is on the page"));
        }
        if no_error_card {
            for c in facts["errorCards"].as_array().into_iter().flatten() {
                out.push(diag(
                    p,
                    "error-card",
                    format!("an error card shows: {}", c.as_str().unwrap_or_default()),
                ));
            }
        }
        Ok(dedupe(out))
    }

    async fn render(
        &self,
        id: &'static str,
        fx: &Fixtures,
        v: Screen,
        dark: bool,
        empty: bool,
        extra: Extra,
    ) -> CheckResult {
        let run = async {
            let mut s = self.open(fx, v, dark, empty).await?;
            let mut d = self.conditions(&mut s, extra != Extra::None).await?;
            if extra == Extra::LongNames && !d.iter().any(|x| x.rule == "ready") {
                for o in s
                    .eval_iso("__ab.overflowing()", false)
                    .await?
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    d.push(diag(
                        "index.html",
                        "long-name-overflow",
                        format!(
                            "`<{}.{}>` is {} px wide in a {} px box: {}",
                            o["tag"].as_str().unwrap_or_default(),
                            o["cls"].as_str().unwrap_or_default(),
                            o["sw"],
                            o["cw"],
                            o["text"].as_str().unwrap_or_default()
                        ),
                    ));
                }
            }
            self.shot(&s, id).await;
            s.close().await;
            Ok::<_, Error>(d)
        };
        match run.await {
            Ok(d) => result(id, d),
            Err(e) => result(id, vec![diag("index.html", "harness", e.to_string())]),
        }
    }

    async fn budget(&self) -> CheckResult {
        let run = async {
            let mut s = self.open(&self.base, PHONE, true, false).await?;
            let mut d = Vec::new();
            let p = "index.html";
            if let Err(reason) = s.wait_ready(READY_MS).await? {
                d.push(diag(p, "ready", reason));
            }
            s.pump(SETTLE_MS).await?;
            let bound = self
                .base
                .states
                .iter()
                .find(|st| s.mock().lock().state_of(&st.entity_id).is_some())
                .map(|st| (st.entity_id.clone(), st.state.clone()));
            for i in 0..10u32 {
                if let Some((id, state)) = &bound {
                    let next = state.parse::<f64>().map_or_else(
                        |_| {
                            if i % 2 == 0 {
                                "on".to_string()
                            } else {
                                "off".to_string()
                            }
                        },
                        |n| (n + f64::from(i) + 1.0).to_string(),
                    );
                    s.set_state(id, &next, None).await?;
                }
                s.pump(1000).await?;
            }
            let ops = s.mock().lock().ops.clone();
            let calls: Vec<CallRecord> = s.mock().lock().log.clone();
            for op in ["subscribe", "entities", "states"] {
                let n = ops.iter().filter(|(o, _)| o == op).count();
                if n > 1 {
                    d.push(diag(
                        p,
                        "budget",
                        format!("`{op}` was sent {n} times; once is the most"),
                    ));
                }
            }
            let mut seen: BTreeMap<&(String, String), usize> = BTreeMap::new();
            for o in &ops {
                if !matches!(o.0.as_str(), "diag" | "unsubscribe") {
                    *seen.entry(o).or_default() += 1;
                }
            }
            for ((op, args), n) in seen {
                if n > 1 {
                    d.push(diag(
                        p,
                        "budget",
                        format!("`{op}` {args} was sent {n} times in 10 s; polling is not allowed"),
                    ));
                }
            }
            for c in calls.iter().filter(|c| !c.reads) {
                d.push(diag(
                    p,
                    "budget",
                    format!("`{}` was called with no input", c.service),
                ));
            }
            self.shot(&s, "render_budget").await;
            s.close().await;
            Ok::<_, Error>(dedupe(d))
        };
        match run.await {
            Ok(d) => result("render_budget", d),
            Err(e) => result(
                "render_budget",
                vec![diag("index.html", "harness", e.to_string())],
            ),
        }
    }

    async fn axe_source(path: Option<&Path>) -> Result<String, String> {
        let p = path
            .map(Path::to_path_buf)
            .or_else(|| std::env::var_os("AB_AXE").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("/opt/app-builder/harness/axe.min.js"));
        rootfs::blocking::run(move || {
            rootfs::local::read_to_string(&p)
                .map_err(|e| format!("axe-core is not at {}: {e}", p.display()))
        })
        .await
        .map_err(|e| e.to_string())?
    }

    async fn accessibility(&self, axe: Option<&Path>) -> CheckResult {
        let id = "accessibility";
        let src = match Self::axe_source(axe).await {
            Ok(s) => s,
            Err(e) => return result(id, vec![diag("index.html", "harness", e)]),
        };
        let run = async {
            let mut out = Vec::new();
            for dark in [false, true] {
                let mut s = self.open(&self.base, PHONE, dark, false).await?;
                if let Err(reason) = s.wait_ready(READY_MS).await? {
                    out.push(diag("index.html", "ready", reason));
                    s.close().await;
                    continue;
                }
                s.pump(SETTLE_MS).await?;
                let theme = if dark { "dark" } else { "light" };
                s.eval_iso(&src, false).await?;
                let tags = serde_json::to_string(&AXE_TAGS).unwrap_or_default();
                let expr = format!(
                    "axe.run(document, {{runOnly: {{type: 'tag', values: {tags}}}, resultTypes: ['violations']}}).then(r => r.violations.filter(v => v.impact === 'serious' || v.impact === 'critical').map(v => ({{id: v.id, impact: v.impact, help: v.help, nodes: v.nodes.slice(0, 5).map(n => ({{target: n.target.join(' '), html: n.html.slice(0, 90)}}))}})))"
                );
                let found = s.eval_iso_pumped(&expr, 30_000).await?;
                match found {
                    None => out.push(diag(
                        "index.html",
                        "axe",
                        "axe-core did not finish within 30 s",
                    )),
                    Some(v) => {
                        for viol in v.as_array().into_iter().flatten() {
                            for n in viol["nodes"].as_array().into_iter().flatten() {
                                out.push(diag(
                                    "index.html",
                                    viol["id"].as_str().unwrap_or("axe"),
                                    format!(
                                        "{} ({}, {theme} theme): {} {}",
                                        viol["help"].as_str().unwrap_or_default(),
                                        viol["impact"].as_str().unwrap_or_default(),
                                        n["target"].as_str().unwrap_or_default(),
                                        n["html"].as_str().unwrap_or_default()
                                    ),
                                ));
                            }
                        }
                    }
                }
                if !dark {
                    out.extend(self.focus_walk(&mut s).await?);
                }
                self.shot(&s, &format!("accessibility-{theme}")).await;
                s.close().await;
            }
            Ok::<_, Error>(dedupe(out))
        };
        match run.await {
            Ok(d) => result(id, d),
            Err(e) => result(id, vec![diag("index.html", "harness", e.to_string())]),
        }
    }

    /// Tab through the page once: every visible focusable element takes focus, in reading order.
    async fn focus_walk(&self, s: &mut Session) -> Result<Vec<Diagnostic>, Error> {
        let mut out = Vec::new();
        for u in s
            .eval_iso("__ab.unfocusable()", false)
            .await?
            .as_array()
            .into_iter()
            .flatten()
        {
            out.push(diag(
                "index.html",
                "focus",
                format!(
                    "`{}` \"{}\" acts as a control but cannot take focus",
                    u["id"].as_str().unwrap_or_default(),
                    u["name"].as_str().unwrap_or_default()
                ),
            ));
        }
        let list = s.eval_iso("__ab.focusables()", false).await?;
        let list = list.as_array().cloned().unwrap_or_default();
        s.eval_iso("__ab.blurAll()", false).await?;
        s.focus_frame().await?;
        s.pump(50).await?;
        let mut visited: Vec<usize> = Vec::new();
        for _ in 0..list.len() + 2 {
            s.press_key("Tab", 9, false).await?;
            s.pump(50).await?;
            let idx = s
                .eval_iso("__ab.activeIndex()", false)
                .await?
                .as_i64()
                .unwrap_or(-1);
            let Ok(idx) = usize::try_from(idx) else { break };
            if visited.contains(&idx) {
                break;
            }
            visited.push(idx);
        }
        for (i, el) in list.iter().enumerate() {
            if !visited.contains(&i) {
                out.push(diag(
                    "index.html",
                    "focus",
                    format!(
                        "`{}` \"{}\" is not reached by Tab",
                        el["id"].as_str().unwrap_or_default(),
                        el["name"].as_str().unwrap_or_default()
                    ),
                ));
            }
        }
        for w in visited.windows(2) {
            let (a, b) = (&list[w[0]], &list[w[1]]);
            let (ta, tb) = (
                a["top"].as_f64().unwrap_or(0.0),
                b["top"].as_f64().unwrap_or(0.0),
            );
            if tb < ta - 8.0 {
                out.push(diag(
                    "index.html",
                    "focus-order",
                    format!(
                        "Tab moves from `{}` \"{}\" to `{}` \"{}\", which is {} px higher",
                        a["id"].as_str().unwrap_or_default(),
                        a["name"].as_str().unwrap_or_default(),
                        b["id"].as_str().unwrap_or_default(),
                        b["name"].as_str().unwrap_or_default(),
                        (ta - tb).round()
                    ),
                ));
            }
        }
        Ok(out)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Extra {
    None,
    NoErrorCard,
    LongNames,
}

fn dedupe(mut v: Vec<Diagnostic>) -> Vec<Diagnostic> {
    let mut seen = std::collections::BTreeSet::new();
    v.retain(|d| seen.insert((d.rule.clone(), d.message.clone())));
    v
}

fn subset(want: &Map, have: &Map) -> bool {
    want.iter()
        .all(|(k, w)| have.get(k).is_some_and(|h| same(w, h)))
}

type Map = serde_json::Map<String, Value>;

fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Object(x), Value::Object(y)) => subset(x, y),
        _ => a == b,
    }
}

fn describe_calls(log: &[CallRecord]) -> String {
    if log.is_empty() {
        return "none".into();
    }
    log.iter()
        .map(|c| format!("{} on {}", c.service, c.entities.join(", ")))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Checks one test's expectations against what happened; returns what failed.
fn judge(test: &Test, s: &Session, allowed_calls: &[String]) -> Vec<String> {
    let home = s.mock().lock();
    let mut why = Vec::new();
    let mut at = 0;
    for want in &test.expect.calls {
        let found = home.log[at..].iter().position(|c| matches_call(want, c));
        match found {
            Some(i) => at += i + 1,
            None => why.push(format!(
                "expected a call to {} on {} with {}",
                want.service,
                want.target.to_vec().join(", "),
                Value::Object(want.data.clone())
            )),
        }
    }
    for f in &test.expect.forbid {
        if home.log.iter().any(|c| &c.service == f) {
            why.push(format!("{f} was called but is forbidden"));
        }
    }
    for (op, e) in &home.refusals {
        if op == "call" {
            why.push(format!("a call was refused ({}): {}", e.code, e.message));
        }
    }
    for c in &home.log {
        if !allowed_calls.is_empty() && !allowed_calls.iter().any(|a| a == &c.service) {
            why.push(format!("{} is outside access.calls", c.service));
        }
        if !c.reads
            && !s
                .inputs
                .iter()
                .any(|t| c.at_ms >= *t && c.at_ms - *t <= 1000)
        {
            why.push(format!(
                "{} at {} ms did not follow an input within 1 s",
                c.service, c.at_ms
            ));
        }
    }
    for v in &home.violations {
        why.push(v.clone());
    }
    why
}

fn matches_call(want: &ExpectCall, c: &CallRecord) -> bool {
    want.service == c.service
        && want.target.to_vec().iter().all(|t| c.entities.contains(t))
        && subset(&want.data, &c.data)
}

impl Ctx<'_> {
    async fn run_test(
        &self,
        fx: &Fixtures,
        test: &Test,
        vp: Viewport,
    ) -> Result<Vec<String>, Error> {
        let mut s = self.open(fx, screen(vp), true, false).await?;
        let mut why = Vec::new();
        if let Err(reason) = s.wait_ready(READY_MS).await? {
            why.push(reason);
            s.close().await;
            return Ok(why);
        }
        s.pump(SETTLE_MS).await?;
        for (n, step) in test.steps.iter().enumerate() {
            if let Err(m) = self.step(&mut s, step).await? {
                why.push(format!("step {}: {m}", n + 1));
                break;
            }
        }
        if why.is_empty() {
            s.pump(200).await?;
            why = judge(test, &s, &self.access.calls);
        }
        let calls = describe_calls(&s.mock().lock().log);
        self.shot(
            &s,
            &format!("acceptance-{}-{}", slug(&test.name), vp.name()),
        )
        .await;
        s.close().await;
        if !why.is_empty() {
            why = vec![format!("{}; calls made: {calls}", why.join("; "))];
        }
        Ok(why)
    }

    async fn step(&self, s: &mut Session, step: &Step) -> Result<Result<(), String>, Error> {
        let lit = |l: &Locator| serde_json::to_string(l).unwrap_or_default();
        match step {
            Step::Click(l) => {
                let t = s
                    .eval_iso(&format!("__ab.target({})", lit(l)), false)
                    .await?;
                if t["found"].as_u64().unwrap_or(0) == 0 {
                    return Ok(Err(format!("no visible element for {}", l.describe())));
                }
                if t["disabled"] == true {
                    return Ok(Err(format!("{} is disabled", l.describe())));
                }
                if t["covered"] == true {
                    return Ok(Err(format!(
                        "{} is covered by {}",
                        l.describe(),
                        t["coveredBy"].as_str().unwrap_or("another element")
                    )));
                }
                s.click_at(
                    t["x"].as_f64().unwrap_or(0.0),
                    t["y"].as_f64().unwrap_or(0.0),
                )
                .await?;
                s.pump(100).await?;
            }
            Step::Fill(l, v) => {
                if s.eval_iso(&format!("__ab.focusOn({})", lit(l)), false)
                    .await?
                    != true
                {
                    return Ok(Err(format!("no field for {}", l.describe())));
                }
                s.press_key("Backspace", 8, false).await?;
                s.insert_text(v).await?;
                s.pump(100).await?;
            }
            Step::Select(l, v) => {
                let r = s
                    .eval_iso(
                        &format!(
                            "__ab.choose({}, {})",
                            lit(l),
                            serde_json::to_string(v).unwrap_or_default()
                        ),
                        false,
                    )
                    .await?;
                if r != "ok" {
                    return Ok(Err(format!(
                        "{}: {}",
                        l.describe(),
                        r.as_str().unwrap_or("not chosen")
                    )));
                }
                s.note_input();
                s.pump(100).await?;
            }
            Step::State(st) => {
                s.set_state(&st.entity_id, &st.state, Some(st.attributes.clone()))
                    .await?;
                s.pump(50).await?;
            }
            Step::Advance(ms) => s.pump(*ms).await?,
            Step::WaitText(t) => {
                let want = norm(t);
                let mut waited = 0;
                loop {
                    if norm(
                        s.eval_iso("__ab.text()", false)
                            .await?
                            .as_str()
                            .unwrap_or_default(),
                    )
                    .contains(&want)
                    {
                        break;
                    }
                    if waited >= 5000 {
                        return Ok(Err(format!("\"{t}\" did not show within 5 s")));
                    }
                    s.pump(100).await?;
                    waited += 100;
                }
            }
            Step::ExpectText(t) => {
                let text = norm(
                    s.eval_iso("__ab.text()", false)
                        .await?
                        .as_str()
                        .unwrap_or_default(),
                );
                if !text.contains(&norm(t)) {
                    return Ok(Err(format!(
                        "\"{t}\" is not shown; the page reads: {}",
                        clip(&text)
                    )));
                }
            }
            Step::ExpectNoText(t) => {
                let text = norm(
                    s.eval_iso("__ab.text()", false)
                        .await?
                        .as_str()
                        .unwrap_or_default(),
                );
                if text.contains(&norm(t)) {
                    return Ok(Err(format!("\"{t}\" is shown but should not be")));
                }
            }
        }
        Ok(Ok(()))
    }

    async fn acceptance(&self, sample: &[SampleCheck]) -> CheckResult {
        let id = "acceptance";
        let p = "tests/acceptance.json";
        let Some(a) = &self.acceptance else {
            return result(
                id,
                vec![diag(p, "missing", "the app has no tests/acceptance.json")],
            );
        };
        let mut out = Vec::new();
        for test in &a.tests {
            for &vp in &test.viewports {
                let rule = format!("test \"{}\" ({})", test.name, vp.name());
                match self.run_test(&a.fixtures, test, vp).await {
                    Ok(why) => out.extend(why.into_iter().map(|w| diag(p, &rule, w))),
                    Err(e) => out.push(diag(p, &rule, format!("the harness failed: {e}"))),
                }
            }
        }
        out.extend(map_sample(a, sample, &self.owned_calls));
        result(id, dedupe(out))
    }
}

/// The mapping rule of section 8 for a sample's checks. A `call` is made by whoever the app gives
/// it to: a test listing the check expects it of the page, or an owned automation or script
/// makes it, which Home Assistant runs and no page test can see.
fn map_sample(
    a: &Acceptance,
    sample: &[SampleCheck],
    owned_calls: &[checks::OwnedCall],
) -> Vec<Diagnostic> {
    let p = "tests/acceptance.json";
    let mut out = Vec::new();
    for (i, c) in sample.iter().enumerate() {
        let listing: Vec<&Test> = a.tests.iter().filter(|t| t.checks.contains(&i)).collect();
        if listing.is_empty() {
            out.push(diag(p, "sample-check", format!("no test lists check {i}")));
            continue;
        }
        if let Some(svc) = &c.call {
            let on_target =
                |targets: &[String]| c.target.as_ref().is_none_or(|tg| targets.contains(tg));
            let by_page = listing.iter().any(|t| {
                t.expect
                    .calls
                    .iter()
                    .any(|e| &e.service == svc && on_target(&e.target.to_vec()))
            });
            let by_owned = owned_calls
                .iter()
                .any(|call| &call.service == svc && on_target(&call.entities));
            let ok = by_page || by_owned;
            if !ok {
                out.push(diag(
                    p,
                    "sample-check",
                    format!(
                        "no test listing check {i} expects a call to {svc}{}",
                        c.target
                            .as_ref()
                            .map_or(String::new(), |t| format!(" on {t}"))
                    ),
                ));
            }
        }
        for f in &c.forbid {
            if !listing.iter().any(|t| t.expect.forbid.contains(f)) {
                out.push(diag(
                    p,
                    "sample-check",
                    format!("no test listing check {i} forbids {f}"),
                ));
            }
        }
    }
    out
}

fn slug(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

fn clip(s: &str) -> String {
    if s.chars().count() > 200 {
        format!("{}...", s.chars().take(200).collect::<String>())
    } else {
        s.to_string()
    }
}

/// Runs the browser checks in the order of `checks::BROWSER_CHECKS`.
///
/// The compose or manifest failing is reported on every check, as the static checks normally
/// stop a run before this point.
pub async fn run_browser_checks(chrome: &Chrome, input: &BrowserInput<'_>) -> Vec<CheckResult> {
    run_some_browser_checks(chrome, input, checks::BROWSER_CHECKS).await
}

/// Runs the named ones of `checks::BROWSER_CHECKS`. Each check opens a page of its own, so what
/// it finds does not depend on the others.
pub async fn run_some_browser_checks(
    chrome: &Chrome,
    input: &BrowserInput<'_>,
    ids: &[&'static str],
) -> Vec<CheckResult> {
    let files = &input.bundle.files;
    let setup = (|| -> Result<(AppMeta, Access, String), String> {
        let app: Value =
            serde_json::from_slice(files.get("app.json").ok_or("app.json is missing")?)
                .map_err(|e| format!("app.json: {e}"))?;
        let access: Access = serde_json::from_value(app["access"].clone())
            .map_err(|e| format!("app.json access: {e}"))?;
        let meta = AppMeta {
            id: app["id"].as_str().unwrap_or("app").to_string(),
            name: app["name"].as_str().unwrap_or("App").to_string(),
            version: u32::try_from(app["version"].as_u64().unwrap_or(1)).unwrap_or(1),
        };
        let page = compose(files).map_err(|e| e.to_string())?;
        Ok((meta, access, page))
    })();
    let (meta, access, page) = match setup {
        Ok(v) => v,
        Err(e) => {
            return ids
                .iter()
                .map(|id| result(id, vec![diag("app.json", "setup", e.clone())]))
                .collect();
        }
    };
    let acceptance = files
        .get("tests/acceptance.json")
        .and_then(|b| Acceptance::parse(b).ok());
    let base = match (input.home, &acceptance) {
        (Some(home), _) => home.clone(),
        (None, Some(a)) => a.fixtures.clone(),
        (None, None) => Fixtures::regression(&access),
    };
    let cx = Ctx {
        chrome,
        page,
        meta,
        access,
        catalogue: input.catalogue,
        base,
        acceptance,
        owned_calls: checks::owned_calls(input.bundle, input.catalogue),
        shots: input.screenshots.as_deref(),
    };
    let mut out = Vec::new();
    for id in ids {
        out.push(match *id {
            "render_phone" => {
                cx.render("render_phone", &cx.base, PHONE, true, false, Extra::None)
                    .await
            }
            "render_desktop" => {
                cx.render(
                    "render_desktop",
                    &cx.base,
                    DESKTOP,
                    true,
                    false,
                    Extra::None,
                )
                .await
            }
            "render_unavailable" => {
                cx.render(
                    "render_unavailable",
                    &cx.base.unavailable(),
                    PHONE,
                    true,
                    false,
                    Extra::NoErrorCard,
                )
                .await
            }
            "render_empty" => {
                cx.render(
                    "render_empty",
                    &cx.base.emptied(),
                    PHONE,
                    true,
                    true,
                    Extra::NoErrorCard,
                )
                .await
            }
            "render_long_names" => {
                cx.render(
                    "render_long_names",
                    &cx.base.long_names(),
                    PHONE,
                    true,
                    false,
                    Extra::LongNames,
                )
                .await
            }
            "render_budget" => cx.budget().await,
            "accessibility" => cx.accessibility(input.axe.as_deref()).await,
            "acceptance" => cx.acceptance(input.sample_checks).await,
            other => not_run(other),
        });
    }
    out
}

/// Summary used by tests: ids of results that failed.
#[must_use]
pub fn failed_ids(results: &[CheckResult]) -> Vec<&'static str> {
    results
        .iter()
        .filter(|r| r.status == Status::Fail)
        .map(|r| r.id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn acceptance(expect_calls: &Value) -> Acceptance {
        serde_json::from_value(json!({"schema": 1, "tests": [
            {"name": "the alert", "checks": [0], "expect": {"calls": expect_calls}},
        ]}))
        .unwrap()
    }

    fn check(call: &str, target: Option<&str>) -> Vec<SampleCheck> {
        vec![SampleCheck {
            call: Some(call.into()),
            target: target.map(Into::into),
            forbid: Vec::new(),
        }]
    }

    /// The calls of an app whose one owned automation runs `actions`.
    fn owned(actions: &Value) -> Vec<checks::OwnedCall> {
        owned_config(json!({"actions": actions}))
    }

    fn owned_config(mut config: Value) -> Vec<checks::OwnedCall> {
        config["alias"] = json!("Alert");
        config["triggers"] = json!([{"trigger": "time", "at": "00:00:00"}]);
        let doc = json!({"entity_id": "automation.ab_app_alert", "config": config});
        let bundle = Bundle::new(BTreeMap::from([(
            "owned/automation.ab_app_alert.json".to_owned(),
            doc.to_string().into_bytes(),
        )]));
        let catalogue = Catalogue {
            ha_version: String::new(),
            platforms: Vec::new(),
            device_classes: BTreeMap::new(),
            services: BTreeMap::new(),
        };
        checks::owned_calls(&bundle, &catalogue)
    }

    #[test]
    fn a_call_check_is_met_by_the_page_or_by_an_owned_automation() {
        let alert = check("notify.mobile_app_phone", None);
        let by_page = acceptance(&json!([{"service": "notify.mobile_app_phone"}]));
        assert!(map_sample(&by_page, &alert, &[]).is_empty());
        let none = acceptance(&json!([]));
        let notify =
            owned(&json!([{"action": "notify.mobile_app_phone", "data": {"message": "Done"}}]));
        assert!(map_sample(&none, &alert, &notify).is_empty());
        assert_eq!(map_sample(&none, &alert, &[]).len(), 1);
        // An owned call on another target does not meet a check with a target.
        let kitchen = check("light.turn_off", Some("light.kitchen"));
        let porch =
            owned(&json!([{"action": "light.turn_off", "target": {"entity_id": "light.porch"}}]));
        assert_eq!(map_sample(&none, &kitchen, &porch).len(), 1);
        let ok =
            owned(&json!([{"action": "light.turn_off", "target": {"entity_id": "light.kitchen"}}]));
        assert!(map_sample(&none, &kitchen, &ok).is_empty());
    }

    /// Credit comes from the call Home Assistant makes: no disabled step, no target a template
    /// picks, and the target that wins over legacy `data`.
    #[test]
    fn an_owned_call_counts_only_as_home_assistant_would_make_it() {
        let none = acceptance(&json!([]));
        let kitchen = check("light.turn_off", Some("light.kitchen"));
        let unmet = [
            json!([{"action": "light.turn_off", "enabled": false, "target": {"entity_id": "light.kitchen"}}]),
            json!([{"choose": [{"conditions": [], "sequence": [
                {"action": "light.turn_off", "target": {"entity_id": "light.kitchen"}},
            ]}], "enabled": false}]),
            json!([{"action": "light.turn_off", "target": {"entity_id": "light.porch"}, "data": {"entity_id": "light.kitchen"}}]),
            json!([{"action": "light.turn_off", "target": {"entity_id": "{{ trigger.entity_id }}"}, "data": {"entity_id": "light.kitchen"}}]),
            json!([{"action": "light.turn_off", "enabled": "{{ is_state('sun.sun', 'below_horizon') }}", "target": {"entity_id": "light.kitchen"}}]),
        ];
        for actions in unmet {
            assert_eq!(
                map_sample(&none, &kitchen, &owned(&actions)).len(),
                1,
                "{actions}"
            );
        }
        // An automation that starts off makes no call.
        let off = owned_config(json!({"initial_state": false, "actions": [
            {"action": "light.turn_off", "target": {"entity_id": "light.kitchen"}},
        ]}));
        assert_eq!(map_sample(&none, &kitchen, &off).len(), 1);
        let met = [
            json!([{"action": "light.turn_off", "entity_id": "light.kitchen", "target": {"entity_id": "light.porch"}}]),
            json!([{"if": [], "then": [{"action": "light.turn_off", "data": {"entity_id": "light.kitchen"}}]}]),
            json!([{"repeat": {"count": 2, "sequence": [{"action": "light.turn_off", "target": {"entity_id": ["light.kitchen"]}}]}}]),
        ];
        for actions in met {
            assert!(
                map_sample(&none, &kitchen, &owned(&actions)).is_empty(),
                "{actions}"
            );
        }
    }
}
