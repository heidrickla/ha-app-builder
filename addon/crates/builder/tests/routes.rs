//! The class test for "a route shows one person what belongs to another" (architecture section
//! 15, "Who sees what").
//!
//! Every route of the API is a row of `builder::routes::ROUTES`, with the class of person it is
//! for, and the guard that stands in front of every handler enforces the class of the row a
//! request matched. This test is generated from the rows and written from the classes alone:
//!
//! - every row is called as every kind of person (nobody, a member who may not build, a builder
//!   who owns nothing, the owner of the build and the app, an admin), by its own verb with a body
//!   its handler accepts (the owner's rows act on a build that waits for its plan) and, for a
//!   read, by HEAD as well, and must be refused or answered as its class says, whatever the
//!   handler does; every write row of the builder and owner classes must answer 2xx at least once,
//!   so the search cannot pass by never reaching a handler;
//! - every method the table has no row for is refused, whoever asks;
//! - a route that the router holds but the table does not (the review's `nest_service`, a second
//!   method on a row's path, a fallback, a merged router) is refused, whoever asks;
//! - every text field of the owner's data holds a token made at random for the run, and so does
//!   every field of the fake Home Assistant that the builder can proxy (its users, entities,
//!   areas, devices, floors, labels, services, helpers, automations and scripts). Every answer
//!   that anyone but the owner and an admin receives is searched for the owner's, and every
//!   answer a non-admin receives for Home Assistant's, and for the names of the other people.
//!   Tokens a person is shown by design must turn up at least once, so the search is not empty;
//! - the sockets the process receives on (TCP, UDP, Unix stream and datagram, raw and packet) are
//!   read from the kernel before and after every call and by a thread that reads them all the
//!   while, so a socket a handler binds for one request is seen too, and each is the builder's,
//!   a declared listener's or a fixture's;
//! - every other listener is called without its credential.
#![allow(clippy::disallowed_methods)]

mod support;

/// Whether this process holds `CAP_NET_RAW` (bit 13), which root under the warden does not.
fn may_make_raw_sockets() -> bool {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("CapEff:"))
                .and_then(|v| u64::from_str_radix(v.trim(), 16).ok())
        })
        .is_some_and(|caps| caps & (1 << 13) != 0)
}

use std::collections::{BTreeMap, BTreeSet};

use axum::Router;
use axum::routing::get;
use builder::routes::{
    Access, LISTENERS, ListenerAccess, ROUTES, Route, Verb, guarded, route_of, table_router,
};
use ha::Mode;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use support::Env;
use support::listeners;
use support::world::{
    PEOPLE, Person, World, arm, become_person, body_for, expected, fill, fill_for, method, name_of,
    settle, side_effects, world, world_as,
};

/// One answer: the status, the error code when it has one, and the text of the body.
struct Answer {
    status: StatusCode,
    code: Option<String>,
    text: String,
}

/// Calls the row as `person`, as a HEAD when `head` is set, on the build `build` when the row is
/// about one. A write goes with a body the handler accepts. A stream (the build's events, the
/// providers' events) is read for a moment and then dropped, since it would otherwise never end.
async fn call(w: &mut World, person: Person, route: &Route, head: bool, build: &str) -> Answer {
    become_person(&mut w.env, person);
    let path = fill_for(route, &w.app, build, "no-such-provider");
    let body = (route.verb != Verb::Get).then(|| body_for(route, w));
    let verb = if head {
        Method::HEAD
    } else {
        method(route.verb)
    };
    let mut request = w.env.http.request(verb, format!("{}{path}", w.env.base));
    for (name, value) in &w.env.headers {
        request = request.header(*name, value);
    }
    if let Some(body) = body {
        request = request.json(&body);
    }
    answer(request.send().await.unwrap()).await
}

async fn answer(mut response: reqwest::Response) -> Answer {
    let status = response.status();
    let mut text = String::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(1500);
    while let Ok(Ok(Some(chunk))) = tokio::time::timeout_at(deadline, response.chunk()).await {
        text.push_str(&String::from_utf8_lossy(&chunk));
    }
    let code = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|body| body["error"]["code"].as_str().map(str::to_owned));
    Answer { status, code, text }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_route_is_refused_or_answered_as_its_class_says_to_every_kind_of_person() {
    oracle(None).await;
}

/// The same run with the builder configured to run the agent as a lower user, as it does in
/// service, so the handlers take the paths that drop privileges.
#[tokio::test(flavor = "multi_thread")]
async fn every_route_is_answered_as_its_class_says_with_the_agent_as_a_lower_user() {
    if !rootfs::is_root() {
        assert!(
            std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
            "AB_REQUIRE_CHROMIUM is set and this case needs root to act for the agent's user"
        );
        eprintln!("skipped: needs root");
        return;
    }
    oracle(Some(support::stand_in_agent())).await;
}

async fn oracle(run_as: Option<agents::RunAs>) {
    let _quiet = listeners::QUIET.lock().await;
    let mut w = world_as(run_as).await;
    let sampler = listeners::Sampler::start();
    let mut failures = Vec::new();
    // Which person was shown which token, for the checks that the search is not empty.
    let mut shown: BTreeMap<(Person, String), BTreeSet<&str>> = BTreeMap::new();
    // The write rows of the builder and owner classes that answered 2xx to someone.
    let mut wrote: BTreeSet<(&str, &str)> = BTreeSet::new();
    for route in ROUTES {
        for person in PEOPLE {
            let expect = expected(route.access, person);
            let permitted = expect.status().is_none();
            if permitted && side_effects(route) {
                continue;
            }
            // A build waits for its plan for the rows that act on one.
            let armed = if matches!(route.access, Access::Owner(_)) {
                Some(arm(&mut w).await)
            } else {
                None
            };
            let build = armed.clone().unwrap_or_else(|| w.build.clone());
            let heads: &[bool] = if route.verb == Verb::Get {
                &[false, true]
            } else {
                &[false]
            };
            for &head in heads {
                let label = format!(
                    "{} {} as {person:?} ({:?}){}",
                    route.verb.name(),
                    route.path,
                    route.access,
                    if head { ", by HEAD" } else { "" }
                );
                sampler.note();
                let got = call(&mut w, person, route, head, &build).await;
                sampler.note();
                if got.status.is_success() && route.verb != Verb::Get {
                    wrote.insert((route.verb.name(), route.path));
                }
                if let Some(status) = expect.status() {
                    // A HEAD answer has no body, so only its status can be compared.
                    let code_differs = !head && got.code.as_deref() != expect.code();
                    if got.status != status || code_differs {
                        failures.push(format!(
                            "{label}: expected {status} {:?}, got {} {:?}",
                            expect.code(),
                            got.status,
                            got.code
                        ));
                    }
                } else {
                    // The guard's refusals; a handler may answer a HEAD with its own 405.
                    let refused = if head {
                        matches!(got.status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
                    } else {
                        matches!(
                            got.code.as_deref(),
                            Some(
                                "not_allowed"
                                    | "not_your_build"
                                    | "admin_only"
                                    | "unauthorized"
                                    | "method_not_allowed"
                            )
                        ) || matches!(
                            got.status,
                            StatusCode::UNAUTHORIZED | StatusCode::METHOD_NOT_ALLOWED
                        )
                    };
                    if refused {
                        failures.push(format!(
                            "{label}: refused, but the class lets this person in: {} {:?}",
                            got.status, got.code
                        ));
                    }
                }
                for seed in w.seeds.forbidden_to(person) {
                    if got.text.contains(&seed.token) {
                        failures.push(format!(
                            "{label}: shows {} ({}): {}",
                            seed.field, seed.token, got.text
                        ));
                    }
                }
                for seed in seen_by_design(&w) {
                    if got.text.contains(&seed.token) {
                        shown
                            .entry((person, seed.field.to_owned()))
                            .or_default()
                            .insert(route.path);
                    }
                }
                // A build the call started runs to its end before the next call starts one.
                if got.status.is_success()
                    && let Some(id) = serde_json::from_str::<Value>(&got.text)
                        .ok()
                        .and_then(|body| body["build_id"].as_str().map(str::to_owned))
                {
                    become_person(&mut w.env, person);
                    w.env.finished(&id).await;
                }
            }
            if let Some(id) = armed {
                settle(&mut w, &id).await;
            }
        }
    }
    let must_write: Vec<&Route> = ROUTES
        .iter()
        .filter(|r| r.verb != Verb::Get && matches!(r.access, Access::Builder | Access::Owner(_)))
        .collect();
    assert!(
        must_write.len() >= 4,
        "the table has only {} write rows of the builder and owner classes",
        must_write.len()
    );
    for route in must_write {
        assert!(
            wrote.contains(&(route.verb.name(), route.path)),
            "{} {} never answered 2xx to anyone, so the search never reached its success path",
            route.verb.name(),
            route.path
        );
    }
    assert!(
        failures.is_empty(),
        "{} problems:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // The search above is only worth something if the same tokens are found where they belong:
    // an admin may see every word of the owner's, the owner the words of their own build.
    let saw = |who: Person| -> BTreeSet<&str> {
        shown
            .keys()
            .filter(|(person, _)| *person == who)
            .map(|(_, field)| field.as_str())
            .collect()
    };
    for seed in seen_by_design(&w) {
        assert!(
            saw(Person::Admin).contains(seed.field),
            "an admin was never shown the {}; they saw {:?}",
            seed.field,
            saw(Person::Admin)
        );
    }
    assert!(
        saw(Person::Owner).contains("prompt"),
        "the owner was shown only {:?} of their own words",
        saw(Person::Owner)
    );
    assert!(
        shown.contains_key(&(Person::Builder, "app name".to_owned())),
        "a builder was not shown the public app name, so a token could not be found by the search"
    );
    for field in ["entity name", "entity friendly name", "area name"] {
        assert!(
            shown.contains_key(&(Person::Builder, field.to_owned())),
            "a builder was not shown the {field} of Home Assistant, so a token could not be found there"
        );
    }
    let (seen, reads) = sampler.finish();
    assert!(
        reads > 20,
        "the sampler read the socket tables only {reads} times"
    );
    assert_only_declared_listeners(&seen).await;
}

/// The tokens that someone is shown by design, so the search can be shown to find them.
fn seen_by_design(w: &World) -> Vec<support::world::Seed> {
    let seeds = &w.seeds;
    seeds
        .private
        .iter()
        .chain(&seeds.public)
        .chain(&seeds.admin)
        .cloned()
        .collect()
}

/// A method for every verb that is not in the table: the table has no row for it on any path.
const OTHER_METHODS: [Method; 4] = [
    Method::DELETE,
    Method::PATCH,
    Method::OPTIONS,
    Method::TRACE,
];

#[tokio::test(flavor = "multi_thread")]
async fn a_method_the_table_has_no_row_for_is_refused_to_everyone() {
    let mut w = world().await;
    let mut failures = Vec::new();
    let paths: BTreeSet<&str> = ROUTES.iter().map(|r| r.path).collect();
    for path in paths {
        let sample = ROUTES.iter().find(|r| r.path == path).unwrap();
        let concrete = fill(sample, &w.app, &w.build);
        let mut methods = OTHER_METHODS.to_vec();
        for verb in [Method::GET, Method::HEAD, Method::POST, Method::PUT] {
            if route_of(&verb, Some(path)).is_none() {
                methods.push(verb);
            }
        }
        for person in PEOPLE {
            become_person(&mut w.env, person);
            for verb in &methods {
                let (status, body) = w.env.send(verb.clone(), &concrete, Some(json!({}))).await;
                let code = body["error"]["code"].as_str();
                // A HEAD answer has no body to carry the code.
                let coded = *verb == Method::HEAD || code == Some("method_not_allowed");
                if status != StatusCode::METHOD_NOT_ALLOWED || !coded {
                    failures.push(format!(
                        "{verb} {concrete} as {person:?}: answered {status} {code:?}, not 405"
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// What an off-table route answers if it is ever reached.
const REACHED: &str = "an off-table route was reached";

/// Routes of every shape that can be added to a router, none of them a row of the table.
fn with_extra_routes(
    router: Router<std::sync::Arc<builder::Core>>,
) -> Router<std::sync::Arc<builder::Core>> {
    let reached = || async { REACHED };
    let nested = Router::new().route("/inner", get(reached));
    let merged = Router::new().route("/api/merged", get(reached));
    router
        .nest_service("/api/x", get(reached))
        .nest("/api/nested", nested)
        .route("/api/y", get(reached))
        .route("/api/health", axum::routing::delete(reached))
        .route_service("/api/service", get(reached))
        .merge(merged)
        .fallback(reached)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_route_the_router_holds_and_the_table_does_not_is_refused_to_everyone() {
    let mut env = Env::start_routed(
        Mode::Supervisor,
        builder::peer::SUPERVISOR_PEER.into(),
        None,
        |_| {},
        |core| guarded(with_extra_routes(table_router()), core),
    )
    .await;
    let mut failures = Vec::new();
    let off_table = [
        (Method::GET, "/api/x"),
        (Method::GET, "/api/x/anything"),
        (Method::POST, "/api/x/anything"),
        (Method::GET, "/api/nested/inner"),
        (Method::GET, "/api/y"),
        (Method::POST, "/api/y"),
        (Method::DELETE, "/api/health"),
        (Method::GET, "/api/service"),
        (Method::GET, "/api/merged"),
        (Method::PUT, "/api/merged"),
    ];
    for person in PEOPLE {
        become_person(&mut env, person);
        for (verb, path) in &off_table {
            let (status, body) = env.send(verb.clone(), path, Some(json!({}))).await;
            if body.to_string().contains(REACHED) || status.is_success() {
                failures.push(format!(
                    "{verb} {path} as {person:?}: answered {status} {body}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Fails when this process listens on a socket that no test started on purpose: not the
/// builder's, not a declared listener's, not a fixture's. Read from the kernel, so it does not
/// matter how the source bound it.
async fn assert_only_declared_listeners(seen: &[listeners::Socket]) {
    let stray = listeners::unaccounted(seen).await;
    assert!(
        stray.is_empty(),
        "the builder listens where no listener is declared in routes::LISTENERS: {stray:#?}"
    );
    // The reading finds the sockets it is meant to: each registered one is in the kernel's table.
    let found = listeners::listening_sockets();
    for (addr, kind) in listeners::REGISTRY.lock().await.iter() {
        assert!(
            found
                .iter()
                .any(|s| s.kind == "tcp" && s.name == addr.to_string())
                || !matches!(
                    kind,
                    listeners::Kind::Builder | listeners::Kind::Declared(_)
                ),
            "{kind:?} at {addr} is not among the listening sockets {found:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_process_listens_only_where_the_builder_and_the_declared_listeners_do() {
    let _quiet = listeners::QUIET.lock().await;
    let mut w = world().await;
    let sampler = listeners::Sampler::start();
    // A build ran and a handler or two were reached, as they are in service.
    let (status, _) = w.env.get("/api/entities").await;
    assert_eq!(status, StatusCode::OK);
    become_person(&mut w.env, Person::Admin);
    let (seen, _) = sampler.finish();
    assert_only_declared_listeners(&seen).await;
}

/// The reading sees every way a socket is made to listen or to receive, the review's
/// `TcpSocket::new_v4()?.bind(..)` and `listen(16)` among them, a Unix datagram socket and, when
/// this process may make them, a raw and a packet socket. The quiet lock is held so no other
/// test's check sees these.
#[tokio::test(flavor = "multi_thread")]
async fn the_kernel_reading_sees_each_way_a_socket_is_made_to_listen() {
    let _quiet = listeners::QUIET.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let bound = socket.local_addr().unwrap().to_string();
    // Bound, not yet listening: a TCP socket that accepts nothing is not a listener.
    assert!(
        !listeners::listening_sockets()
            .iter()
            .any(|s| s.kind == "tcp" && s.name == bound),
        "a socket that has not called listen is counted"
    );
    let listening = socket.listen(16).unwrap();
    let on_tcp = listening.local_addr().unwrap().to_string();
    let unix_path = dir.path().join("probe.sock");
    let on_unix = tokio::net::UnixListener::bind(&unix_path).unwrap();
    let datagram_path = dir.path().join("probe-dgram.sock");
    let on_datagram = tokio::net::UnixDatagram::bind(&datagram_path).unwrap();
    let datagrams = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let on_udp = datagrams.local_addr().unwrap().to_string();
    let v6 = tokio::net::TcpListener::bind("[::1]:0").await.ok();
    let found = listeners::listening_sockets();
    let has = |kind: &str, name: &str| found.iter().any(|s| s.kind == kind && s.name == name);
    assert!(
        has("tcp", &on_tcp),
        "TcpSocket::listen was not seen: {found:?}"
    );
    assert!(
        has("unix", &unix_path.to_string_lossy()),
        "a Unix listener was not seen: {found:?}"
    );
    assert!(
        has("unix", &datagram_path.to_string_lossy()),
        "a bound Unix datagram socket was not seen: {found:?}"
    );
    assert!(
        has("udp", &on_udp),
        "a bound UDP socket was not seen: {found:?}"
    );
    if let Some(v6) = &v6 {
        assert!(
            has("tcp", &v6.local_addr().unwrap().to_string()),
            "an IPv6 listener was not seen: {found:?}"
        );
    }
    drop((listening, on_unix, on_datagram, datagrams, v6));
    // A raw and a packet socket, which only a process with net_raw may make.
    if may_make_raw_sockets() {
        let raw = rustix::net::socket(
            rustix::net::AddressFamily::INET,
            rustix::net::SocketType::RAW,
            Some(rustix::net::ipproto::UDP),
        )
        .unwrap();
        let packet = rustix::net::socket(
            rustix::net::AddressFamily::PACKET,
            rustix::net::SocketType::DGRAM,
            None,
        )
        .unwrap();
        let found = listeners::listening_sockets();
        assert!(
            found.iter().any(|s| s.kind == "raw"),
            "a raw socket was not seen: {found:?}"
        );
        assert!(
            found.iter().any(|s| s.kind == "packet"),
            "a packet socket was not seen: {found:?}"
        );
        drop((raw, packet));
    }
}

/// A socket that a handler binds for one request and drops again is not in the table at the end
/// of the run. The sampler reads the tables while it lives, so it has the socket anyway.
#[tokio::test(flavor = "multi_thread")]
async fn a_socket_that_lives_only_while_a_request_runs_is_seen_by_the_sampler() {
    let _quiet = listeners::QUIET.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let sampler = listeners::Sampler::start();
    let (tcp, udp, unix_path) = (
        std::sync::Mutex::new(String::new()),
        std::sync::Mutex::new(String::new()),
        dir.path().join("brief.sock"),
    );
    {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        *tcp.lock().unwrap() = listener.local_addr().unwrap().to_string();
        let datagrams = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        *udp.lock().unwrap() = datagrams.local_addr().unwrap().to_string();
        let unix = tokio::net::UnixDatagram::bind(&unix_path).unwrap();
        let raw = may_make_raw_sockets().then(|| {
            rustix::net::socket(
                rustix::net::AddressFamily::INET,
                rustix::net::SocketType::RAW,
                Some(rustix::net::ipproto::UDP),
            )
            .unwrap()
        });
        // The request: long enough for a reading, as a handler's work is.
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        drop((listener, datagrams, unix, raw));
    }
    assert!(
        listeners::listening_sockets()
            .iter()
            .all(|s| s.name != *tcp.lock().unwrap()),
        "the sockets are still open"
    );
    let (seen, _) = sampler.finish();
    let has = |kind: &str, name: &str| seen.iter().any(|s| s.kind == kind && s.name == name);
    assert!(has("tcp", &tcp.lock().unwrap()), "{seen:?}");
    assert!(has("udp", &udp.lock().unwrap()), "{seen:?}");
    assert!(has("unix", &unix_path.to_string_lossy()), "{seen:?}");
    if may_make_raw_sockets() {
        assert!(seen.iter().any(|s| s.kind == "raw"), "{seen:?}");
    }
}

/// Any slice of an owner's text that goes beyond the words shown by design holds a token, so a
/// handler that returns the first words of a request, or the last, or any span, is caught by
/// the search. Every private seed is a word of one such text.
#[tokio::test(flavor = "multi_thread")]
async fn every_slice_of_the_owners_text_beyond_the_shown_words_holds_a_token() {
    let w = world().await;
    let tokens: BTreeSet<&str> = w.seeds.private.iter().map(|s| s.token.as_str()).collect();
    let mut used = BTreeSet::new();
    assert!(w.seeds.texts.len() >= 6, "the world seeds too few texts");
    for text in &w.seeds.texts {
        let shown = text.shown.split_whitespace().count();
        // The first three words of a request are the app's title, so they are all that may be shown.
        assert!(shown <= 3, "{}: shows {shown} words", text.field);
        let words: Vec<&str> = text.text.split_whitespace().collect();
        assert_eq!(
            words.len(),
            shown + support::world::TEXT_WORDS,
            "{}",
            text.field
        );
        for (at, word) in words.iter().enumerate() {
            if at >= shown {
                assert!(
                    tokens.contains(word),
                    "{}: word {at} ({word}) is not a token, so a slice could return it",
                    text.field
                );
                assert!(used.insert(*word), "{word} is in two texts");
            }
        }
    }
    assert_eq!(used, tokens, "a private seed is in no text");
}

#[test]
fn the_kernels_address_text_is_read() {
    assert_eq!(
        listeners::parse_addr("0100007F:1F90"),
        Some("127.0.0.1:8080".parse().unwrap())
    );
    assert_eq!(
        listeners::parse_addr("00000000000000000000000001000000:0050"),
        Some("[::1]:80".parse().unwrap())
    );
    assert_eq!(listeners::parse_addr("nonsense"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_declared_listener_refuses_a_caller_without_its_credential() {
    let w = world().await;
    assert!(!LISTENERS.is_empty());
    for listener in LISTENERS {
        assert_eq!(
            listener.access,
            ListenerAccess::RunToken,
            "{}",
            listener.name
        );
        let base = format!("http://{}", w.env.core.mcp.local_addr());
        for verb in [
            Method::GET,
            Method::HEAD,
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::PATCH,
        ] {
            for path in ["/", "/mcp", "/api/apps", "/anything/else"] {
                for header in [None, Some("Bearer not-a-run-token"), Some("not-bearer")] {
                    let mut request = w.env.http.request(verb.clone(), format!("{base}{path}"));
                    if let Some(value) = header {
                        request = request.header("authorization", value);
                    }
                    let got = request.send().await.unwrap();
                    assert_eq!(
                        got.status(),
                        StatusCode::UNAUTHORIZED,
                        "{}: {verb} {path} with {header:?}",
                        listener.name
                    );
                }
            }
        }
    }
}

#[test]
fn the_table_has_one_row_per_verb_and_path_and_the_public_and_person_rows_are_the_few_that_must_be()
{
    let mut seen = BTreeSet::new();
    for route in ROUTES {
        assert!(
            seen.insert((route.verb.name(), route.path)),
            "{} {} is in the table twice",
            route.verb.name(),
            route.path
        );
        if let Access::Owner(of) = route.access {
            assert!(
                route.path.contains(&format!("{{{}}}", of.param())),
                "{} is an owner row of {of:?} and does not name {}",
                route.path,
                of.param()
            );
        }
        if route.path.starts_with("/api/") {
            assert!(
                route.access != Access::Public || route.path == "/api/health",
                "{} is public",
                route.path
            );
        }
    }
    let of = |class: fn(Access) -> bool| -> BTreeSet<&str> {
        ROUTES
            .iter()
            .filter(|r| class(r.access))
            .map(|r| r.path)
            .collect()
    };
    assert_eq!(
        of(|a| a == Access::Public),
        BTreeSet::from([
            "/",
            "/api/health",
            "/auth/callback",
            "/auth/login",
            "/{*file}"
        ])
    );
    assert_eq!(
        of(|a| a == Access::Person),
        BTreeSet::from(["/api/session"])
    );
    assert!(
        ROUTES
            .iter()
            .all(|r| r.verb == Verb::Get || r.access != Access::Public)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_list_of_builds_in_the_usage_is_each_persons_own() {
    let mut w = world().await;
    for (person, expected) in [(Person::Owner, 1), (Person::Admin, 1), (Person::Builder, 0)] {
        become_person(&mut w.env, person);
        let (status, body) = w.env.get("/api/usage").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["builds"].as_array().unwrap().len(),
            expected,
            "{person:?}: {body}"
        );
    }
    let _ = name_of(Person::Owner);
}
