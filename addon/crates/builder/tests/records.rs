//! The class test for "a fault reads as a fault, not as a missing build": every row of the route
//! table that is about one build answers 404 when the build has no record and 500 when its record
//! is there and cannot be read, whoever asks. A read that fails for a reason of its own (a second
//! name on the file, a file that is not a record) once read as "no such build".
#![allow(clippy::disallowed_methods)]

mod support;

use builder::routes::{Access, ROUTES, Route};
use reqwest::StatusCode;
use support::world::{Person, World, become_person, body_for, fill, method, world};

/// The rows that act on one build.
fn build_rows() -> Vec<&'static Route> {
    let rows: Vec<_> = ROUTES
        .iter()
        .filter(|r| matches!(r.access, Access::Owner(_)))
        .collect();
    assert!(
        rows.len() >= 4,
        "the table has too few build rows: {}",
        rows.len()
    );
    rows
}

async fn statuses(w: &mut World, person: Person, build: &str) -> Vec<(String, StatusCode)> {
    become_person(&mut w.env, person);
    let mut out = Vec::new();
    for route in build_rows() {
        let path = fill(route, &w.app, build);
        let body = (route.verb != builder::routes::Verb::Get).then(|| body_for(route, w));
        let (status, _) = w.env.send(method(route.verb), &path, body).await;
        out.push((format!("{} {}", route.verb.name(), route.path), status));
    }
    out
}

fn meta_path(w: &World) -> std::path::PathBuf {
    w.env.core.builds_dir().join(&w.build).join("meta.json")
}

async fn every_build_row_answers(w: &mut World, build: &str, expected: StatusCode, why: &str) {
    for person in [Person::Owner, Person::Admin] {
        for (row, status) in statuses(w, person, build).await {
            assert_eq!(status, expected, "{row} as {person:?}: {why}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_build_with_no_record_is_not_found_and_one_with_an_unreadable_record_is_a_fault() {
    let mut w = world().await;
    every_build_row_answers(
        &mut w,
        "0123456789abcdef0123456789abcdef",
        StatusCode::NOT_FOUND,
        "no record",
    )
    .await;

    let path = meta_path(&w);
    let good = rootfs::local::read(&path).unwrap();

    // Not a record.
    rootfs::local::write(&path, "{ not json").unwrap();
    let build = w.build.clone();
    every_build_row_answers(&mut w, &build, StatusCode::INTERNAL_SERVER_ERROR, "garbage").await;
    rootfs::local::write(&path, "").unwrap();
    every_build_row_answers(&mut w, &build, StatusCode::INTERNAL_SERVER_ERROR, "empty").await;

    // A second name on the record: the read refuses it, and that is not "no such build".
    rootfs::local::write(&path, &good).unwrap();
    let other = path.with_file_name("other-name");
    std::fs::hard_link(&path, &other).unwrap();
    every_build_row_answers(
        &mut w,
        &build,
        StatusCode::INTERNAL_SERVER_ERROR,
        "second name",
    )
    .await;
    std::fs::remove_file(&other).unwrap();

    // The record whole again: the build is found.
    become_person(&mut w.env, Person::Owner);
    w.env.finished(&build).await;
}
