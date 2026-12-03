//! `calls`: every `ha.call`, `ha.store.*` and `ha.fetch` site, and every `call` field in an
//! `ha.ui` spec, names something the manifest allows.

use crate::app::App;
use crate::js::{JsFacts, LitKind};
use crate::model::Diagnostic;

pub fn check(app: &App, js: &JsFacts) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for lit in &js.lits {
        let problem = match lit.kind {
            LitKind::CallService | LitKind::SpecCall => (!app.access.calls.contains(&lit.value))
                .then(|| {
                    (
                        "call",
                        format!(
                            "`{}` is not in access.calls; add it to app.json or remove this call",
                            lit.value
                        ),
                    )
                }),
            LitKind::StoreWhat => (!app.access.stores.iter().any(|s| s.what == lit.value)).then(|| {
                (
                    "store",
                    format!(
                        "store `{}` is not in access.stores; add it to app.json or use a listed name",
                        lit.value
                    ),
                )
            }),
            LitKind::FetchUrl => fetch_problem(app, &lit.value).map(|m| ("fetch", m)),
            _ => None,
        };
        if let Some((rule, message)) = problem {
            out.push(Diagnostic::new(&lit.path, rule, message).at(lit.pos));
        }
    }
    out
}

/// The URL must be `https://<host>/...` on the default port, with `host` in `internet`.
fn fetch_problem(app: &App, url: &str) -> Option<String> {
    let Some(rest) = url.strip_prefix("https://") else {
        return Some(format!("`{url}` must start with https://"));
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    if authority.contains('@') {
        return Some(format!(
            "`{url}` carries credentials, which are not allowed"
        ));
    }
    let (host, port) = authority
        .rsplit_once(':')
        .map_or((authority, None), |(h, p)| (h, Some(p)));
    if port.is_some_and(|p| p != "443") {
        return Some(format!("`{url}` uses a port other than 443"));
    }
    let host = host.to_ascii_lowercase();
    (!app.access.internet.contains(&host)).then(|| {
        format!("host `{host}` is not in access.internet; add it to app.json (an admin allows it) or use a listed host")
    })
}
