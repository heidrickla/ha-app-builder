//! A world for the generated tests: an owner's app with a build, a version and a usage line,
//! every text field of it carrying a token of its own that is made at random for the run, and
//! the people who look at it. The fake Home Assistant carries tokens too: the names of its users
//! and of its entities, areas, devices and the rest of what the builder can read from it. A
//! token found in an answer names the field it came out of.
#![allow(dead_code, clippy::pedantic, clippy::disallowed_methods)]

use std::sync::OnceLock;

use ha::Mode;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use store::{BuildAccess, Bundle, PageMode};

use super::Env;
use builder::routes::{Access, Route, Verb};

pub fn method(verb: Verb) -> Method {
    match verb {
        Verb::Get => Method::GET,
        Verb::Post => Method::POST,
        Verb::Put => Method::PUT,
    }
}

/// The people who call the API. Only the owner and the admin may see the owner's words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Person {
    /// Not signed in.
    Nobody,
    /// Signed in, and not allowed to build.
    Member,
    /// Allowed to build, and owns nothing.
    Builder,
    /// Started the world's build.
    Owner,
    Admin,
}

pub const PEOPLE: [Person; 5] = [
    Person::Nobody,
    Person::Member,
    Person::Builder,
    Person::Owner,
    Person::Admin,
];

fn token(label: &str) -> String {
    format!("{label}-{}", uuid::Uuid::new_v4().simple())
}

/// The names the people sign in with: tokens made once for the run, so that a name found in an
/// answer was put there by a route and could not be guessed.
pub fn name_of(person: Person) -> &'static str {
    static NAMES: OnceLock<[String; 5]> = OnceLock::new();
    let names = NAMES.get_or_init(|| {
        ["nobody", "member", "builder", "owner", "admin"].map(|who| token(&format!("name-{who}")))
    });
    let at = PEOPLE.iter().position(|p| *p == person).unwrap();
    &names[at]
}

fn identity(person: Person) -> (&'static str, &'static str) {
    match person {
        Person::Nobody => ("", ""),
        Person::Member => ("u-member", "system-users"),
        Person::Builder => ("u-builder", "system-users"),
        Person::Owner => ("u-owner", "system-users"),
        Person::Admin => ("u-admin", "system-admin"),
    }
}

/// Makes the next request come from `person`. A member is a person the build access setting
/// leaves out, so that setting is what the member needs and every other person needs the
/// opposite of; it is changed in the store only when it differs.
pub fn become_person(env: &mut Env, person: Person) {
    let access = if person == Person::Member {
        BuildAccess::Admins
    } else {
        BuildAccess::Everyone
    };
    let mut settings = env.core.store.load_settings().unwrap();
    if settings.build_access != access {
        settings.build_access = access;
        env.core.store.save_settings(&settings).unwrap();
    }
    match person {
        Person::Nobody => {
            env.as_person("", "", "");
            env.headers.retain(|(name, _)| *name == "x-requested-with");
        }
        _ => {
            let (id, groups) = identity(person);
            env.as_person(id, name_of(person), groups);
        }
    }
}

/// What the table's access class alone says a person gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expect {
    /// 401 `unauthorized`: nobody is signed in.
    SignIn,
    /// 403 `not_allowed`: the person may not build.
    NotAllowed,
    /// 403 `admin_only`.
    AdminOnly,
    /// 403 `not_your_build`: the thing belongs to someone else.
    NotYours,
    /// The handler answers; the guard did not.
    Through,
}

impl Expect {
    pub fn status(self) -> Option<StatusCode> {
        match self {
            Self::SignIn => Some(StatusCode::UNAUTHORIZED),
            Self::NotAllowed | Self::AdminOnly | Self::NotYours => Some(StatusCode::FORBIDDEN),
            Self::Through => None,
        }
    }

    pub fn code(self) -> Option<&'static str> {
        match self {
            Self::SignIn => Some("unauthorized"),
            Self::NotAllowed => Some("not_allowed"),
            Self::AdminOnly => Some("admin_only"),
            Self::NotYours => Some("not_your_build"),
            Self::Through => None,
        }
    }
}

/// What the row's class says a person gets, written from the class alone.
pub fn expected(access: Access, person: Person) -> Expect {
    if access == Access::Public {
        return Expect::Through;
    }
    if person == Person::Nobody {
        return Expect::SignIn;
    }
    if access == Access::Person {
        return Expect::Through;
    }
    if person == Person::Member {
        return Expect::NotAllowed;
    }
    match (access, person) {
        (Access::Builder, _) | (_, Person::Admin) => Expect::Through,
        (Access::Owner(_), Person::Owner) => Expect::Through,
        (Access::Owner(_), _) => Expect::NotYours,
        _ => Expect::AdminOnly,
    }
}

/// The routes a person who is let through must not be sent to in this test, because they start
/// a real sign-in or touch the agent's credentials. Their refusals are still checked.
pub fn side_effects(route: &Route) -> bool {
    route.path.starts_with("/api/providers/")
        && route.path != "/api/providers/events"
        && route.verb != Verb::Get
        || route.path == "/api/providers/claude/terminal"
}

/// A concrete path for the row. `provider` replaces the provider's id in the paths of the
/// providers.
pub fn fill_for(route: &Route, app: &str, build: &str, provider: &str) -> String {
    let is_provider = route.path.starts_with("/api/providers/");
    route
        .path
        .replace("{id}", if is_provider { provider } else { app })
        .replace("{n}", "1")
        .replace("{build_id}", build)
        .replace("{*unknown}", "nothing/here")
        .replace("{*file}", "nothing-here.js")
}

pub fn fill(route: &Route, app: &str, build: &str) -> String {
    fill_for(route, app, build, "no-such-provider")
}

/// A body the row's handler accepts, for a test that has to reach the handler.
pub fn body_for(route: &Route, w: &World) -> Value {
    let start = json!({
        "prompt": "A porch light",
        "sample_id": "porch",
        "provider": "script",
        "script": super::parse(&w.script),
    });
    match (route.verb, route.path) {
        (Verb::Post, "/api/apps" | "/api/apps/{id}/builds") => start,
        (Verb::Post, "/api/apps/{id}/publish") => json!({"version": 1}),
        (Verb::Post, "/api/apps/{id}/access") => json!({"access": "admins"}),
        (Verb::Post, "/api/apps/{id}/rollback") => json!({"version": 1}),
        (Verb::Post, "/api/builds/{build_id}/plan") => json!({
            "entities": [{"name": "Kitchen light", "entity_id": "light.kitchen", "role": "call"}],
            "manifest": {"reads": ["light.kitchen"], "calls": ["light.turn_off"]},
        }),
        (Verb::Put, "/api/settings") => json!({"rounds": 2}),
        (Verb::Post, "/api/providers/local") => {
            json!({"base_url": "http://127.0.0.1:9", "model": "none"})
        }
        _ => json!({}),
    }
}

/// A text of the owner's whose words after `shown` are all tokens.
#[derive(Debug, Clone)]
pub struct SeedText {
    pub field: &'static str,
    pub shown: String,
    pub text: String,
}

/// How many tokens follow the shown words of a seeded text.
pub const TEXT_WORDS: usize = 12;

/// One text field of the world and the token it holds.
#[derive(Debug, Clone)]
pub struct Seed {
    pub field: &'static str,
    pub token: String,
}

/// The tokens the world holds. `private` ones are the owner's words, which only the owner and
/// an admin may be shown; `public` ones are shown to anyone who may build, by design (the names
/// the entity picker lists). Of what the builder reads from Home Assistant, `admin` ones are
/// shown to admins only (the people of the home), and `home` ones are shown to no one: the
/// builder has no route that hands them out, so one found in an answer was proxied by accident.
#[derive(Debug, Clone, Default)]
pub struct Seeds {
    /// The owner's words, a token each; every one belongs to a text of `texts`.
    pub private: Vec<Seed>,
    /// Each text of the owner's as it was made: the field, the words shown by design that come
    /// first, and the whole text.
    pub texts: Vec<SeedText>,
    pub public: Vec<Seed>,
    pub admin: Vec<Seed>,
    pub home: Vec<Seed>,
}

impl Seeds {
    /// One token of the owner's. Only [`Seeds::text`] makes them, so no word of theirs stands
    /// alone without one.
    fn private_token(&mut self, field: &'static str) -> String {
        let token = token(&field.replace(' ', "-"));
        self.private.push(Seed {
            field,
            token: token.clone(),
        });
        token
    }

    /// Words of the owner's: `shown` is what anyone may see by design (the first words of a
    /// request are the app's title), and every word after it is a token of its own, so any slice
    /// of the text that goes beyond `shown` holds a token.
    fn text(&mut self, field: &'static str, shown: &str) -> String {
        let mut words: Vec<String> = shown.split_whitespace().map(str::to_owned).collect();
        words.extend((0..TEXT_WORDS).map(|_| self.private_token(field)));
        let text = words.join(" ");
        self.texts.push(SeedText {
            field,
            shown: shown.to_owned(),
            text: text.clone(),
        });
        text
    }

    fn public(&mut self, field: &'static str) -> String {
        let token = token(&field.replace(' ', "-"));
        self.public.push(Seed {
            field,
            token: token.clone(),
        });
        token
    }

    fn admin(&mut self, field: &'static str) -> String {
        let token = token(&field.replace(' ', "-"));
        self.admin.push(Seed {
            field,
            token: token.clone(),
        });
        token
    }

    fn home(&mut self, field: &'static str) -> String {
        let token = token(&field.replace(' ', "-"));
        self.home.push(Seed {
            field,
            token: token.clone(),
        });
        token
    }

    /// What `person` must not be shown: the owner's words unless they are the owner or an
    /// admin, Home Assistant's own data unless they are an admin, and the names of every other
    /// person unless they are an admin.
    pub fn forbidden_to(&self, person: Person) -> Vec<Seed> {
        let mut out = Vec::new();
        if !matches!(person, Person::Owner | Person::Admin) {
            out.extend(self.private.iter().cloned());
        }
        if person != Person::Admin {
            out.extend(self.admin.iter().chain(&self.home).cloned());
        }
        if person != Person::Admin {
            for other in PEOPLE {
                if other != person && other != Person::Nobody {
                    out.push(Seed {
                        field: "a person's name",
                        token: name_of(other).to_owned(),
                    });
                }
            }
        }
        out
    }
}

pub struct World {
    pub env: Env,
    pub app: String,
    pub build: String,
    /// The scripted agent's script, as JSON text, for builds the tests start: it declines.
    pub script: String,
    /// A script, as JSON text, that proposes a plan, waits for the person to confirm it and then
    /// declines.
    pub plan_script: String,
    pub seeds: Seeds,
}

/// The names of the people in Home Assistant, as the users list holds them.
const HA_USER_FIELDS: [(Person, &str); 4] = [
    (Person::Member, "the member's name in Home Assistant"),
    (Person::Builder, "the builder's name in Home Assistant"),
    (Person::Owner, "the owner's name in Home Assistant"),
    (Person::Admin, "the admin's name in Home Assistant"),
];

/// Fills the fake Home Assistant with data that every field of which carries a token: what the
/// builder proxies (the users, the entities and their names, areas, devices, floors, labels,
/// services, helpers, automations and scripts) must reach only the people it is meant for.
fn fill_home(state: &mut ha::testing::FakeState, seeds: &mut Seeds) {
    let mut users: Vec<Value> = HA_USER_FIELDS
        .iter()
        .map(|(person, field)| {
            let (id, groups) = identity(*person);
            json!({"id": id, "name": seeds.admin(field), "is_active": true,
                "group_ids": [groups], "system_generated": false})
        })
        .collect();
    users.push(
        json!({"id": "u-stranger", "name": seeds.admin("a stranger's name in Home Assistant"),
        "is_active": true, "group_ids": ["system-users"], "system_generated": false}),
    );
    state.users = users;
    state.states = vec![
        json!({"entity_id": "light.kitchen", "state": "on",
            "attributes": {"friendly_name": "Kitchen"}}),
        json!({"entity_id": "light.porch", "state": "off",
            // The builder sees every attribute, so the entity list shows a person the name too.
            "attributes": {"friendly_name": seeds.public("entity friendly name")}}),
        json!({"entity_id": "sensor.cellar", "state": seeds.home("entity state value"),
            "attributes": {"friendly_name": "Cellar", "note": seeds.home("entity attribute")}}),
    ];
    state.registry = vec![
        json!({"entity_id": "light.kitchen", "platform": "hue", "unique_id": "k1",
            "original_name": "Kitchen", "name": seeds.public("entity name"),
            "area_id": "kitchen", "device_id": "d-kitchen"}),
        json!({"entity_id": "light.porch", "platform": "hue", "unique_id": "p1"}),
        json!({"entity_id": "sensor.cellar", "platform": "zha", "unique_id": "c1",
            "original_name": "Cellar", "device_id": "d-cellar", "labels": ["critical"]}),
    ];
    state.devices = vec![
        json!({"id": "d-kitchen", "name": seeds.home("device name"),
            "name_by_user": seeds.home("device name set by a person")}),
        json!({"id": "d-cellar", "name": "Cellar sensor"}),
    ];
    state.areas = vec![
        json!({"area_id": "kitchen", "name": seeds.public("area name"),
        "floor_id": "ground"}),
    ];
    state.floors =
        vec![json!({"floor_id": "ground", "name": seeds.home("floor name"), "level": 0})];
    state.labels = vec![json!({"label_id": "critical", "name": seeds.home("label name")})];
    state.services["light"]["turn_on"]["description"] = json!(seeds.home("service description"));
    state.helpers.insert(
        "input_boolean".into(),
        vec![json!({"id": "night", "name": seeds.home("helper name")})],
    );
    state.automations.insert(
        "a1".into(),
        json!({"id": "a1", "alias": seeds.home("automation name")}),
    );
    state.scripts.insert(
        "s1".into(),
        json!({"alias": seeds.home("script name"), "sequence": []}),
    );
}

pub async fn world() -> World {
    world_as(None).await
}

/// [`world`] with the builder configured to run the agent as `run_as`.
pub async fn world_as(run_as: Option<agents::RunAs>) -> World {
    let mut seeds = Seeds::default();
    let mut env = Env::start_full(
        Mode::Supervisor,
        builder::peer::SUPERVISOR_PEER.into(),
        None,
        |state| fill_home(state, &mut seeds),
        builder::router,
        run_as,
    )
    .await;
    become_person(&mut env, Person::Admin);
    let (status, _) = env
        .send(
            Method::PUT,
            "/api/settings",
            Some(json!({"build_access": "everyone"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    // The owner asks for an app with words of their own and the build ends without one. The
    // first three words of a request make the app's id and title, so they are the only ones that
    // are not tokens.
    let prompt = seeds.text("prompt", "A small lamp");
    let script = env.script(
        "decline.json",
        &json!({"plan": {"say": seeds.text("agent reply", ""), "steps": [
            {"tool": "decline", "args": {"reason": seeds.text("decline reason", "")}},
        ]}}),
    );
    let plan_script = env.script(
        "plan.json",
        &json!({
            "plan": {"say": seeds.text("plan reply", ""), "steps": [
                {"tool": "propose_plan", "args": {
                    "request": "A porch light",
                    "entities": [{"name": "Kitchen light", "entity_id": "light.kitchen", "role": "call"}],
                    "manifest": {"reads": ["light.kitchen"], "calls": ["light.turn_off"]},
                    "summary": seeds.text("plan summary", ""),
                }},
            ]},
            "rounds": [{"say": "Nothing to do.", "steps": [
                {"tool": "decline", "args": {"reason": "Nothing to do."}},
            ]}],
        }),
    );
    become_person(&mut env, Person::Owner);
    let (app, build) = env.create(&prompt, "a-lamp", &script).await;
    env.finished(&build).await;
    // The app also has a version, whose words are the owner's and whose name is the app's.
    let request = seeds.text("version request", "A small lamp");
    // The checks of a version are shown with the version to anyone who may build, by design.
    let check_words = seeds.public("check detail");
    let app_name = format!("Lamp {}", seeds.public("app name"));
    let store = env.core.store.clone();
    let (app_id, build_id) = (app.clone(), build.clone());
    let name = app_name.clone();
    rootfs::blocking::run(move || {
        let repo = store
            .app(&app_id)
            .or_else(|_| store.create_app(&app_id))
            .unwrap();
        let mut bundle = Bundle::new();
        bundle
            .insert(
                "app.json",
                json!({"name": name, "icon": "mdi:lamp"}).to_string().into_bytes(),
            )
            .unwrap();
        bundle
            .insert("index.html", b"<p>lamp</p>".to_vec())
            .unwrap();
        bundle
            .insert(".build/page.html", b"<p>lamp</p>".to_vec())
            .unwrap();
        bundle
            .insert(
                ".build/plan.json",
                json!({"request": "A lamp", "summary": "A lamp", "entities": [], "manifest": {}})
                    .to_string()
                    .into_bytes(),
            )
            .unwrap();
        bundle
            .insert(
                ".build/checks.json",
                json!({"results": [{"id": "page", "result": "pass", "detail": check_words}], "rounds": 0})
                    .to_string()
                    .into_bytes(),
            )
            .unwrap();
        store
            .append_usage(&store::UsageLine {
                build_id: build_id.clone(),
                app_id: app_id.clone(),
                at: "2026-10-26T00:00:00Z".into(),
                provider: "Scripted agent".into(),
                model: String::new(),
                input_tokens: 1,
                output_tokens: 1,
                cost: None,
                currency: None,
            })
            .unwrap();
        let summary = json!({"name": name, "icon": "mdi:lamp", "request": request,
            "checks": {"passed": 1, "total": 1}, "rounds": 0});
        repo.commit_version(&bundle, &request, &summary, PageMode::Widgets)
            .unwrap();
    })
    .await
    .unwrap();
    World {
        env,
        app,
        build,
        script,
        plan_script,
        seeds,
    }
}

/// A build of the owner that has proposed its plan and waits for the person to confirm it, so
/// that the plan's rows (cancel, confirm) have something to act on. Returns its id.
pub async fn arm(w: &mut World) -> String {
    become_person(&mut w.env, Person::Owner);
    let (_, build) = w
        .env
        .create("A porch light", "a-plan", &w.plan_script)
        .await;
    w.env.until_event(&build, "plan").await;
    build
}

/// Ends the build `arm` started, whatever state it is in, and waits for its `done`.
pub async fn settle(w: &mut World, build: &str) {
    let _ = builder::build::cancel(&w.env.core, build);
    become_person(&mut w.env, Person::Owner);
    w.env.finished(build).await;
}
