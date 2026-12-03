//! `services`: the services an app calls from code and from owned configurations exist, take
//! the fields it passes, and accept the entities it targets.

use crate::app::App;
use crate::js::{JsFacts, LitKind};
use crate::model::{Diagnostic, Input};
use crate::owned;
use crate::text::nearest;
use manifest_rules::{parse_entity, service_fields, target_fits};

pub fn check(input: &Input<'_>, app: &App, js: &JsFacts) -> Vec<Diagnostic> {
    let cat = &input.snapshot.catalogue;
    let mut out = Vec::new();
    let unknown = |path: &str, service: &str| {
        let hint = nearest(service, cat.services.keys().map(String::as_str))
            .map_or(String::new(), |n| format!(" Did you mean `{n}`?"));
        Diagnostic::new(
            path,
            "unknown-service",
            format!(
                "`{service}` is not a service in Home Assistant {}.{hint}",
                cat.ha_version
            ),
        )
    };
    for lit in &js.lits {
        match lit.kind {
            // A listed call that does not exist is the manifest check's finding.
            LitKind::CallService | LitKind::SpecCall => {
                if service_fields(cat, &lit.value).is_none()
                    && !app.access.calls.contains(&lit.value)
                {
                    out.push(unknown(&lit.path, &lit.value).at(lit.pos));
                }
            }
            LitKind::DataField => {
                if let Some(svc) = &lit.service
                    && let Some(fields) = service_fields(cat, svc)
                    && !fields.contains(&lit.value)
                {
                    out.push(
                        Diagnostic::new(
                            &lit.path,
                            "service-field",
                            format!("`{svc}` has no field `{}`", lit.value),
                        )
                        .at(lit.pos),
                    );
                }
            }
            LitKind::TargetEntity => {
                if let Some(svc) = &lit.service
                    && let Err(m) = target_fits(cat, svc, &lit.value)
                {
                    out.push(Diagnostic::new(&lit.path, "service-target", m).at(lit.pos));
                }
            }
            _ => {}
        }
    }
    for file in owned::files(input.bundle) {
        for u in owned::service_uses(&file) {
            if u.templated_service || !u.service.contains('.') {
                continue;
            }
            match service_fields(cat, &u.service) {
                None if !app.access.calls.contains(&u.service) => {
                    out.push(unknown(&u.path, &u.service));
                }
                None => {}
                Some(fields) => {
                    for f in &u.data_fields {
                        if !fields.contains(f) {
                            out.push(Diagnostic::new(
                                &u.path,
                                "service-field",
                                format!("`{}` has no field `{f}`", u.service),
                            ));
                        }
                    }
                }
            }
            // An id that is not an entity id is the owned check's finding.
            for e in u.entities.iter().filter(|e| parse_entity(e).is_some()) {
                if let Err(m) = target_fits(cat, &u.service, e) {
                    out.push(Diagnostic::new(&u.path, "service-target", m));
                }
            }
        }
    }
    out
}
