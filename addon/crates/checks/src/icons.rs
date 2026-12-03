//! `icons`: every icon name in a spec or an `ha.ui.icon` call is in the icon set.

use crate::js::{JsFacts, LitKind};
use crate::model::{Diagnostic, Input};
use crate::text::nearest;

pub fn check(input: &Input<'_>, js: &JsFacts) -> Vec<Diagnostic> {
    js.lits
        .iter()
        .filter(|l| matches!(l.kind, LitKind::SpecIcon | LitKind::IconCall))
        .filter(|l| !input.icons.contains(&l.value))
        .map(|l| {
            let hint = nearest(&l.value, input.icons.iter().map(String::as_str))
                .map_or(String::new(), |n| format!(" Use `{n}`?"));
            Diagnostic::new(
                &l.path,
                "unknown-icon",
                format!("icon `{}` is not in the icon set.{hint}", l.value),
            )
            .at(l.pos)
        })
        .collect()
}
