//! `manifest`: the access rules of `manifest-rules` against the live services.

use crate::app::App;
use crate::model::{Diagnostic, Input};
use crate::owned;
use manifest_rules::{Devices, access_errors_needing, grant_errors, requires_errors};

pub fn check(input: &Input<'_>, app: &App) -> Vec<Diagnostic> {
    let cat = &input.snapshot.catalogue;
    let d = |rule: &str, m: String| Diagnostic::new("app.json", rule, m);
    let class_of = |id: &str| {
        input
            .snapshot
            .entity(id)
            .and_then(|e| e.device_class.clone())
    };
    let members = |id: &str| input.snapshot.members_of(id);
    let siblings = |id: &str| input.snapshot.siblings_of(id);
    let entities = |domain: &str| input.snapshot.entities_in(domain);
    let devices = Devices {
        siblings: &siblings,
        entities: &entities,
    };
    // What only an owned automation or script needs is not reported as unneeded.
    let needed: Vec<String> = owned::files(input.bundle)
        .iter()
        .flat_map(|f| owned::needs(f, cat))
        .collect();
    let mut out: Vec<Diagnostic> = access_errors_needing(
        cat,
        &app.access,
        &app.requires,
        &class_of,
        &members,
        devices,
        &needed,
    )
    .into_iter()
    .map(|m| d("access", m))
    .collect();
    out.extend(
        grant_errors(&app.access, app.grant.as_ref())
            .into_iter()
            .map(|m| d("grant", m)),
    );
    out.extend(
        requires_errors(cat, &app.requires)
            .into_iter()
            .map(|m| d("requires", m)),
    );
    out
}
