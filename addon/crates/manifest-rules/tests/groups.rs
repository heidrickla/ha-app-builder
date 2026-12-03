//! A call that reaches entities through groups is decided on everything it reaches, up to a
//! bound.
#![allow(clippy::disallowed_methods)]

use manifest_rules::{MAX_EXPANDED, expand_members, no_members};
use std::collections::BTreeSet;

#[test]
fn groups_that_reach_too_many_entities_are_refused() {
    let members = |id: &str| -> Vec<String> {
        let n: usize = id.trim_start_matches("light.n").parse().unwrap_or(0);
        vec![format!("light.n{}", n + 1)]
    };
    let start: BTreeSet<String> = BTreeSet::from(["light.n0".to_string()]);
    let err = expand_members(&start, &members).expect_err("a chain without end is refused");
    assert!(err.contains(&MAX_EXPANDED.to_string()));
    assert!(expand_members(&start, &no_members).is_ok());
}
