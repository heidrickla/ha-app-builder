//! Wire types: Home Assistant's own shapes, read leniently (unknown fields are ignored and
//! missing optional ones default), and the integration's admin API of architecture section 4.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Who may open a published app.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    #[default]
    Admins,
    Everyone,
    Users,
}

/// An admin's grant of one sensitive item or internet host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub item: String,
    pub by: String,
    pub at: String,
    /// The users the grant covers; with none named it covers everyone. Kept as the integration
    /// holds it, so a grant read back is never sent on wider than it was made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub users: Option<Vec<String>>,
}

impl Grant {
    /// Whether the grant covers each of `users`.
    #[must_use]
    pub fn covers(&self, users: &[String]) -> bool {
        self.users
            .as_ref()
            .is_none_or(|named| users.iter().all(|u| named.contains(u)))
    }
}

/// An automation, script or helper that an app owns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnedRecord {
    pub entity_id: String,
    /// `automation`, `script` or a helper domain.
    pub kind: String,
    pub unique_id: String,
    /// Collection id (helpers), config id (automations) or object id (scripts).
    pub item_id: String,
    /// The mark the integration gave the item's registry entry when the HA broker made it
    /// (`custom_components/app_builder/instances.py`). The broker fills it from its own notes at
    /// publish; a record without it owns nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
}

/// The integration's record of a published app.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppRecord {
    pub app_id: String,
    pub name: String,
    pub icon: String,
    pub version: u32,
    pub manifest: Value,
    #[serde(default)]
    pub grants: Vec<Grant>,
    pub access: Access,
    #[serde(default)]
    pub users: Vec<String>,
    #[serde(default)]
    pub owned: Vec<OwnedRecord>,
    #[serde(default)]
    pub url_path: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub published_at: String,
    #[serde(default)]
    pub published_by: String,
}

/// One entry of an app's activity log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Activity {
    pub at: String,
    pub user_id: String,
    pub user_name: String,
    pub op: String,
    pub item: String,
    #[serde(default)]
    pub targets: Vec<String>,
    pub result: String,
    #[serde(default)]
    pub code: Option<String>,
}

/// Fields of `app_builder/admin/publish` besides the page, which `upload_page` supplies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PublishRequest {
    pub app_id: String,
    pub version: u32,
    pub name: String,
    pub icon: String,
    pub manifest: Value,
    pub grants: Vec<Grant>,
    pub access: Access,
    pub users: Vec<String>,
    pub owned: Vec<OwnedRecord>,
    pub acting_user_id: String,
}

/// The app an owned entity's write is made for, as its publish names it: what the integration's
/// judge (`app_builder/admin/judge`) weighs the write against.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppScope {
    pub app_id: String,
    pub acting_user_id: String,
    pub manifest: Value,
    pub grants: Vec<Grant>,
    pub access: Access,
    pub users: Vec<String>,
}

impl AppScope {
    #[must_use]
    pub fn of(request: &PublishRequest) -> Self {
        Self {
            app_id: request.app_id.clone(),
            acting_user_id: request.acting_user_id.clone(),
            manifest: request.manifest.clone(),
            grants: request.grants.clone(),
            access: request.access,
            users: request.users.clone(),
        }
    }

    /// The scope of the version the integration has published, acted on by `acting_user_id`.
    #[must_use]
    pub fn of_record(record: &AppRecord, acting_user_id: &str) -> Self {
        Self {
            app_id: record.app_id.clone(),
            acting_user_id: acting_user_id.to_owned(),
            manifest: record.manifest.clone(),
            grants: record.grants.clone(),
            access: record.access,
            users: record.users.clone(),
        }
    }

    /// The scope of an app the integration holds no record of: it lists and grants nothing.
    #[must_use]
    pub fn unpublished(app_id: &str, acting_user_id: &str) -> Self {
        Self {
            app_id: app_id.to_owned(),
            acting_user_id: acting_user_id.to_owned(),
            manifest: Value::Object(Map::new()),
            grants: Vec::new(),
            access: Access::Admins,
            users: Vec::new(),
        }
    }

    /// The scope with `needs` granted by `by` at `at`: each item listed in the manifest's
    /// access rows it belongs to, and each sensitive one granted for the audience the judge
    /// named (`needs.users`). An item with no grant gets one for everyone; one whose grants
    /// cover only some of that audience gets one grant for their users and all of it.
    #[must_use]
    pub fn granting(&self, needs: &Needs, by: &str, at: &str) -> Self {
        let mut out = self.clone();
        if !out.manifest["access"].is_object() {
            out.manifest["access"] = Value::Object(Map::new());
        }
        for (row, items) in [
            ("reads", &needs.reads),
            ("calls", &needs.calls),
            ("sensitive", &needs.sensitive),
        ] {
            let list = &mut out.manifest["access"][row];
            if !list.is_array() {
                *list = Value::Array(Vec::new());
            }
            if let Some(list) = list.as_array_mut() {
                for item in items {
                    if !list.iter().any(|v| v.as_str() == Some(item.as_str())) {
                        list.push(Value::String(item.clone()));
                    }
                }
            }
        }
        for item in &needs.sensitive {
            let held: Vec<&Grant> = out.grants.iter().filter(|g| &g.item == item).collect();
            if held.iter().any(|g| g.covers(&needs.users)) {
                continue;
            }
            let users = (!held.is_empty()).then(|| {
                let mut named: Vec<String> = held
                    .iter()
                    .flat_map(|g| g.users.iter().flatten().cloned())
                    .chain(needs.users.iter().cloned())
                    .collect();
                named.sort_unstable();
                named.dedup();
                named
            });
            out.grants.retain(|g| &g.item != item);
            out.grants.push(Grant {
                item: item.clone(),
                by: by.to_owned(),
                at: at.to_owned(),
                users,
            });
        }
        out
    }
}

/// What a grant would have to cover for a judged operation to run: items to list in the
/// manifest's reads and calls, and sensitive items to list and grant.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Needs {
    pub reads: Vec<String>,
    pub calls: Vec<String>,
    pub sensitive: Vec<String>,
    /// The audience each sensitive item's grant must cover: every user who may open the app.
    /// A boxed slice, so an error that carries needs stays small.
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    pub users: Box<[String]>,
}

impl Needs {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.reads.is_empty() && self.calls.is_empty() && self.sensitive.is_empty()
    }

    /// One line for a person: what to add and grant.
    #[must_use]
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        for (what, items) in [
            ("add to the reads", &self.reads),
            ("add to the calls", &self.calls),
            ("grant", &self.sensitive),
        ] {
            if !items.is_empty() {
                parts.push(format!("{what}: {}", items.join(", ")));
            }
        }
        if !self.sensitive.is_empty() && !self.users.is_empty() {
            parts.push(format!("each grant for: {}", self.users.join(", ")));
        }
        parts.join("; ")
    }
}

/// The judge's answer for one operation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Judgement {
    pub allowed: bool,
    pub needs: Needs,
    pub problems: Vec<String>,
}

/// A helper domain whose items live in a storage collection: the helpers an app can own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HelperDomain {
    InputBoolean,
    InputButton,
    InputNumber,
    InputText,
    InputSelect,
    InputDatetime,
    Counter,
    Timer,
    Schedule,
}

impl HelperDomain {
    pub const ALL: [Self; 9] = [
        Self::InputBoolean,
        Self::InputButton,
        Self::InputNumber,
        Self::InputText,
        Self::InputSelect,
        Self::InputDatetime,
        Self::Counter,
        Self::Timer,
        Self::Schedule,
    ];

    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::InputBoolean => "input_boolean",
            Self::InputButton => "input_button",
            Self::InputNumber => "input_number",
            Self::InputText => "input_text",
            Self::InputSelect => "input_select",
            Self::InputDatetime => "input_datetime",
            Self::Counter => "counter",
            Self::Timer => "timer",
            Self::Schedule => "schedule",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|d| d.name() == name)
    }
}

/// One change an app makes to an entity it owns, weighed before it is made: a helper's create,
/// update or delete, an automation's or script's create, configuration or delete, and the
/// rename of a created entity to the id the app was built with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum OwnedWrite {
    /// A new helper; Home Assistant picks its id, which the answer's item has.
    HelperCreate {
        entity_id: String,
        domain: HelperDomain,
        config: Value,
    },
    HelperUpdate {
        entity_id: String,
        domain: HelperDomain,
        item_id: String,
        config: Value,
    },
    HelperDelete {
        entity_id: String,
        domain: HelperDomain,
        item_id: String,
    },
    /// A new automation or script, under an id of `ab_` and 32 random hex digits that the
    /// writer picks (the HA broker, which makes the item under it); the answer is `{"id": ..}`.
    ConfigCreate {
        entity_id: String,
        kind: crate::api::ConfigKind,
        config: Value,
    },
    /// An existing automation's or script's configuration; one under an id Home Assistant has
    /// nothing of is not made.
    ConfigSet {
        entity_id: String,
        kind: crate::api::ConfigKind,
        id: String,
        config: Value,
    },
    ConfigDelete {
        entity_id: String,
        kind: crate::api::ConfigKind,
        id: String,
    },
    /// The registry entry `entity_id` renamed to `new_entity_id`, of the same domain.
    Rename {
        entity_id: String,
        new_entity_id: String,
    },
}

impl OwnedWrite {
    #[must_use]
    pub fn entity_id(&self) -> &str {
        match self {
            Self::HelperCreate { entity_id, .. }
            | Self::HelperUpdate { entity_id, .. }
            | Self::HelperDelete { entity_id, .. }
            | Self::ConfigCreate { entity_id, .. }
            | Self::ConfigSet { entity_id, .. }
            | Self::ConfigDelete { entity_id, .. }
            | Self::Rename { entity_id, .. } => entity_id,
        }
    }

    /// The domain of the entity changed: a helper domain, `automation` or `script`, or for a
    /// rename the domain its entity id names.
    #[must_use]
    pub fn domain(&self) -> &str {
        match self {
            Self::HelperCreate { domain, .. }
            | Self::HelperUpdate { domain, .. }
            | Self::HelperDelete { domain, .. } => domain.name(),
            Self::ConfigCreate { kind, .. }
            | Self::ConfigSet { kind, .. }
            | Self::ConfigDelete { kind, .. } => kind.name(),
            Self::Rename { entity_id, .. } => entity_id.split_once('.').map_or("", |(d, _)| d),
        }
    }

    /// The configuration written; none for a delete or a rename.
    #[must_use]
    pub fn config(&self) -> Option<&Value> {
        match self {
            Self::HelperCreate { config, .. }
            | Self::HelperUpdate { config, .. }
            | Self::ConfigCreate { config, .. }
            | Self::ConfigSet { config, .. } => Some(config),
            Self::HelperDelete { .. } | Self::ConfigDelete { .. } | Self::Rename { .. } => None,
        }
    }
}

/// A page sent in chunks and ready to be named by `publish`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upload {
    pub upload_id: String,
    /// Lowercase hex sha256 of the page.
    pub sha256: String,
    pub size: u64,
}

/// A Home Assistant state object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HaState {
    pub entity_id: String,
    pub state: String,
    #[serde(default)]
    pub attributes: Map<String, Value>,
    #[serde(default)]
    pub last_changed: Option<String>,
    #[serde(default)]
    pub last_updated: Option<String>,
}

impl HaState {
    /// The state as it reaches the builder: every attribute, the access token taken off
    /// ([`crate::strip_tokens`]).
    #[must_use]
    pub fn without_tokens(mut self) -> Self {
        crate::strip_tokens(&mut self.attributes);
        self
    }
}

/// One row of `config/entity_registry/list` (or `/get`, which adds the device classes).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EntityEntry {
    pub entity_id: String,
    pub platform: String,
    pub unique_id: Option<String>,
    pub name: Option<String>,
    pub original_name: Option<String>,
    pub device_id: Option<String>,
    pub area_id: Option<String>,
    pub labels: Vec<String>,
    pub device_class: Option<String>,
    pub original_device_class: Option<String>,
    pub disabled_by: Option<String>,
    pub hidden_by: Option<String>,
    pub entity_category: Option<String>,
    /// The integration's mark of this entry (`options["app_builder"]["instance"]`): read from
    /// Home Assistant, never sent on, since only the HA broker weighs it.
    #[serde(
        rename = "options",
        deserialize_with = "instance_of_options",
        skip_serializing
    )]
    pub instance: Option<String>,
}

/// The mark in a registry entry's options, when it has one.
fn instance_of_options<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let options = Value::deserialize(deserializer)?;
    Ok(options["app_builder"]["instance"]
        .as_str()
        .filter(|mark| !mark.is_empty())
        .map(str::to_owned))
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceEntry {
    pub id: String,
    pub name: Option<String>,
    pub name_by_user: Option<String>,
    pub area_id: Option<String>,
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AreaEntry {
    pub area_id: String,
    pub name: String,
    pub floor_id: Option<String>,
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FloorEntry {
    pub floor_id: String,
    pub name: String,
    pub level: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LabelEntry {
    pub label_id: String,
    pub name: String,
}

/// One service from `get_services`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServiceDesc {
    pub name: Option<String>,
    pub description: Option<String>,
    pub fields: Map<String, Value>,
    pub target: Option<Value>,
    pub response: Option<Value>,
}

/// `get_services`: domain, then service name.
pub type ServiceMap = BTreeMap<String, BTreeMap<String, ServiceDesc>>;

/// The parts of `get_config` the builder uses.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HaConfig {
    pub version: String,
    pub time_zone: String,
    pub unit_system: Value,
    pub language: String,
    pub country: Option<String>,
    pub currency: String,
}

/// One user from `config/auth/list`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HaUser {
    pub id: String,
    pub username: Option<String>,
    pub name: String,
    pub is_owner: bool,
    pub is_active: bool,
    pub system_generated: bool,
    pub group_ids: Vec<String>,
}

impl HaUser {
    /// The admin rule of architecture section 2: an owner, or an active user in `system-admin`.
    #[must_use]
    pub fn is_admin(&self) -> bool {
        self.is_owner || (self.is_active && self.group_ids.iter().any(|g| g == "system-admin"))
    }
}

/// The reply to `auth/current_user`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CurrentUser {
    pub id: String,
    pub name: String,
    pub is_owner: bool,
    pub is_admin: bool,
}
