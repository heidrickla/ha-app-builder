//! What each app owns, as the broker knows it, and what a change of an app's touches.
//!
//! An item is an app's only while Home Assistant's own record shows it is the very item the
//! broker made for the app. Home Assistant gives an item made again under a freed id the old
//! registry entry back, its `id` included (`entity_registry.py`, `async_get_or_create`), so the
//! broker notes the mark the integration gives each new registry entry
//! (`custom_components/app_builder/instances.py`) and counts an item as the app's only while its
//! live entry carries the mark it noted. An item with no registry entry is no one's.
//!
//! The notes are the broker's own state ([`Kept`]) and are durable before Home Assistant is
//! asked to make anything: an intent is written, and the directory synced, before each create,
//! and becomes a made note with the mark once the item is there. Each intent carries a nonce
//! that the item is made under (a helper's name, an automation's or a script's id), so the
//! item that recovery adopts is the one the broker asked for, never a person's look-alike. Notes
//! the broker cannot read or keep put it in a failed state, in which it makes and removes no
//! owned item ([`Error::Ledger`]); everything that only reads goes on.
//!
//! The integration's record of an app counts as much as the notes: an item it names, bound as
//! Home Assistant binds it and with its live mark, is the app's whatever the notes hold.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rootfs::{Tree, WriteOpts};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tracing::warn;

use crate::api::HomeAssistant as _;
use crate::client::HaClient;
use crate::error::{Error, Result};
use crate::types::{AppRecord, HelperDomain, OwnedRecord, OwnedWrite};

/// The most items the broker keeps, made and intended, over every app; a new create past it is
/// refused with an error before Home Assistant is asked. It bounds new creates only: what an
/// app owns already is never left out for it.
pub(crate) const MAX_ITEMS: usize = 16 * 1024;

/// The file of the notes in the broker's state directory, and the most bytes it is read and
/// written to. [`MAX_ITEMS`] items at the longest ids fit (a test serializes that case).
const NOTES: &str = "owned.json";
const V1_NOTES: &str = "owned.v1.json";
const V2_NOTES: &str = "owned.v2.json";
pub(crate) const MAX_NOTES: usize = 16 * 1024 * 1024;
const VERSION: u32 = 3;

/// How long an intent whose item is not in Home Assistant is kept: longer than a create runs
/// ([`super::WRITE_LIMIT`]), so a create still on its way is not taken for one that never came.
const INFLIGHT: Duration = Duration::from_mins(2);

/// One item an app may own: its kind (`automation`, `script` or a helper domain) and its id
/// there (a helper's item id, an automation's configuration id, a script's object id). A
/// registry entry names it by its platform and unique id, which are the same two.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Item {
    pub(crate) kind: String,
    pub(crate) id: String,
}

impl Item {
    pub(crate) fn new(kind: &str, id: &str) -> Self {
        Self {
            kind: kind.to_owned(),
            id: id.to_owned(),
        }
    }
}

/// Whether an app can own an entity of `domain`: a helper, an automation or a script.
pub(crate) fn ownable(domain: &str) -> bool {
    domain == "automation" || domain == "script" || HelperDomain::parse(domain).is_some()
}

/// A create the broker is about to ask for, or asked for without yet seeing its item. Its
/// nonce is 128 random bits, and the item is made under it: a helper under the name
/// [`helper_name`], an automation or a script under the id [`config_id`]. Only an item that
/// carries the nonce is taken for the one made, so a person's item of the same id, name or
/// configuration never is.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Intent {
    Helper { domain: String, nonce: String },
    Config { kind: String, nonce: String },
}

/// The nonce of a new intent: a v4 uuid as 32 lowercase hex digits.
pub(crate) fn fresh_nonce() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn is_nonce(text: &str) -> bool {
    text.len() == 32
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The name a helper is made under, until it is the app's and gets its own.
pub(crate) fn helper_name(nonce: &str) -> String {
    format!("App Builder {nonce}")
}

/// The id an automation or a script is made under, and keeps: `ab_` and the nonce, a slug Home
/// Assistant takes as a script's object id.
pub(crate) fn config_id(nonce: &str) -> String {
    format!("ab_{nonce}")
}

/// One app's notes: each item made with the mark its registry entry had, and each intent with
/// when this broker took it on (its start, for one read from the file).
#[derive(Debug, Clone, Default)]
struct AppNotes {
    made: BTreeMap<Item, String>,
    intents: BTreeMap<Intent, Instant>,
}

impl AppNotes {
    fn len(&self) -> usize {
        self.made.len() + self.intents.len()
    }
}

type Notes = HashMap<String, AppNotes>;

/// The notes as the file holds them.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NotesFile {
    version: u32,
    apps: BTreeMap<String, AppFile>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AppFile {
    #[serde(default)]
    made: Vec<Made>,
    #[serde(default)]
    intents: Vec<Intent>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Made {
    kind: String,
    id: String,
    instance: String,
}

/// The second form of the notes, whose intents named a helper by its whole name and a
/// configuration by its id and digest.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct V2File {
    version: u32,
    apps: BTreeMap<String, V2App>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct V2App {
    #[serde(default)]
    made: Vec<Made>,
    #[serde(default)]
    intents: Vec<V2Intent>,
}

/// Its configuration digest is not read: the intent is not kept.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum V2Intent {
    Helper { domain: String, name: String },
    Config { kind: String, id: String },
}

/// The notes of the second form in this one: each made note as it was (its mark binds it), each
/// helper's intent with the nonce its name carries. A configuration's intent named an id the
/// builder chose, which a person may share, so it is not kept: its item, if Home Assistant
/// made it, is no one's, and its removal asks for a grant. What is not kept is named.
fn from_v2(file: V2File, now: Instant) -> (Notes, Vec<String>) {
    let mut dropped = Vec::new();
    let notes = file
        .apps
        .into_iter()
        .map(|(app, f)| {
            let made = f
                .made
                .into_iter()
                .map(|m| (Item::new(&m.kind, &m.id), m.instance))
                .collect();
            let mut intents = BTreeMap::new();
            for intent in f.intents {
                match intent {
                    V2Intent::Helper { domain, name } => {
                        match name.strip_prefix("App Builder ").filter(|n| is_nonce(n)) {
                            Some(nonce) => {
                                let nonce = nonce.to_owned();
                                intents.insert(Intent::Helper { domain, nonce }, now);
                            }
                            None => dropped.push(format!("{app}: helper {domain} {name:?}")),
                        }
                    }
                    V2Intent::Config { kind, id, .. } => {
                        dropped.push(format!("{app}: {kind} {id}"));
                    }
                }
            }
            (app, AppNotes { made, intents })
        })
        .collect();
    (notes, dropped)
}

fn to_file(notes: &Notes) -> NotesFile {
    let apps = notes
        .iter()
        .filter(|(_, n)| n.len() > 0)
        .map(|(app, n)| {
            let made = n
                .made
                .iter()
                .map(|(item, instance)| Made {
                    kind: item.kind.clone(),
                    id: item.id.clone(),
                    instance: instance.clone(),
                })
                .collect();
            let intents = n.intents.keys().cloned().collect();
            (app.clone(), AppFile { made, intents })
        })
        .collect();
    NotesFile {
        version: VERSION,
        apps,
    }
}

fn from_file(file: NotesFile, now: Instant) -> Notes {
    file.apps
        .into_iter()
        .map(|(app, f)| {
            let made = f
                .made
                .into_iter()
                .map(|m| (Item::new(&m.kind, &m.id), m.instance))
                .collect();
            let intents = f.intents.into_iter().map(|i| (i, now)).collect();
            (app, AppNotes { made, intents })
        })
        .collect()
}

/// The notes serialized, or why they cannot be kept: over `limit` bytes ([`MAX_NOTES`]).
fn serialize(notes: &Notes, limit: usize) -> std::result::Result<Vec<u8>, String> {
    let bytes = serde_json::to_vec(&to_file(notes)).map_err(|e| e.to_string())?;
    if bytes.len() > limit {
        return Err(format!(
            "they would take {} bytes, over the limit of {limit}",
            bytes.len()
        ));
    }
    Ok(bytes)
}

/// The broker's state directory, where its notes outlive it, with the notes read from it, or
/// why it has none: its own, opened once at its start.
pub struct Kept {
    tree: Option<Arc<Tree>>,
    notes: Notes,
    fault: Option<String>,
    inflight: Duration,
    max_items: usize,
    max_notes: usize,
}

impl Kept {
    /// No notes can be kept: the broker makes and removes no owned item, and says `why`.
    #[must_use]
    pub fn failed(why: impl Into<String>) -> Self {
        Self {
            tree: None,
            notes: Notes::new(),
            fault: Some(why.into()),
            inflight: INFLIGHT,
            max_items: MAX_ITEMS,
            max_notes: MAX_NOTES,
        }
    }

    /// Tests only: notes that last as long as the broker.
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn memory() -> Self {
        Self {
            tree: None,
            notes: Notes::new(),
            fault: None,
            inflight: INFLIGHT,
            max_items: MAX_ITEMS,
            max_notes: MAX_NOTES,
        }
    }

    /// Tests only: intents whose item is not there are dropped after `inflight`.
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn with_inflight(mut self, inflight: Duration) -> Self {
        self.inflight = inflight;
        self
    }

    /// Tests only: the notes hold at most `max_items` items.
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn with_max_items(mut self, max_items: usize) -> Self {
        self.max_items = max_items;
        self
    }

    /// Tests only: the notes take at most `max_notes` bytes.
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn with_max_notes(mut self, max_notes: usize) -> Self {
        self.max_notes = max_notes;
        self
    }

    /// Opens `dir`, which must be this process's own and closed to every other user, and reads
    /// the notes kept there. A directory that cannot be opened or a file that cannot be read
    /// leaves the broker failed ([`Self::fault`]), never with notes that are not the file's.
    /// Blocking.
    #[must_use]
    pub fn open(dir: &Path) -> Self {
        let tree = match Self::own(dir) {
            Ok(tree) => tree,
            Err(e) => return Self::failed(format!("cannot open {}: {e}", dir.display())),
        };
        match Self::load(&tree) {
            Ok(notes) => Self {
                tree: Some(Arc::new(tree)),
                notes,
                fault: None,
                inflight: INFLIGHT,
                max_items: MAX_ITEMS,
                max_notes: MAX_NOTES,
            },
            Err(why) => Self::failed(format!("{}/{NOTES} {why}", dir.display())),
        }
    }

    /// Why no notes can be kept, when none can.
    #[must_use]
    pub fn fault(&self) -> Option<&str> {
        self.fault.as_deref()
    }

    fn own(dir: &Path) -> io::Result<Tree> {
        let tree = Tree::open(dir)?;
        let meta = tree.meta()?;
        let me = protocol::start::uid();
        if meta.uid != me || meta.mode & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} is uid {}'s with mode {:o}, not this process's ({me}) and closed",
                    dir.display(),
                    meta.uid,
                    meta.mode & 0o7777
                ),
            ));
        }
        Ok(tree)
    }

    /// The notes kept; none when there is no file yet. A file of the first form, which named
    /// items without their marks, is moved aside: none of its items can be shown to be the one
    /// made, so each is no one's until the integration's record of its app binds it. A file of
    /// the second form is copied aside and rewritten in this one ([`from_v2`]) before it is used.
    fn load(tree: &Tree) -> std::result::Result<Notes, String> {
        let bytes = match tree.read(Path::new(NOTES), MAX_NOTES as u64) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Notes::new()),
            Err(e) => return Err(format!("cannot be read: {e}")),
        };
        let now = Instant::now();
        match serde_json::from_slice::<NotesFile>(&bytes) {
            Ok(file) if file.version == VERSION => return Ok(from_file(file, now)),
            Ok(file) => return Err(format!("is of version {}, not {VERSION}", file.version)),
            Err(_) => {}
        }
        if let Ok(file) = serde_json::from_slice::<V2File>(&bytes) {
            if file.version != 2 {
                return Err(format!("is of version {}, not {VERSION}", file.version));
            }
            let (notes, dropped) = from_v2(file, now);
            let kept = serialize(&notes, MAX_NOTES)?;
            let sync = || WriteOpts::new(0o600).syncing_dir();
            tree.write(Path::new(V2_NOTES), &bytes, sync())
                .and_then(|()| tree.write(Path::new(NOTES), &kept, sync()))
                .map_err(|e| format!("is of the second form and cannot be rewritten: {e}"))?;
            warn!(
                "the HA broker rewrote its second-form notes, kept as {V2_NOTES}; intents it could not keep: {}",
                if dropped.is_empty() {
                    "none".to_owned()
                } else {
                    dropped.join(", ")
                }
            );
            return Ok(notes);
        }
        match serde_json::from_slice::<BTreeMap<String, Vec<(String, String)>>>(&bytes) {
            Ok(_) => {
                tree.rename(Path::new(NOTES), Path::new(V1_NOTES))
                    .map_err(|e| format!("is of the first form and cannot be moved aside: {e}"))?;
                warn!("the HA broker moved its first-form notes aside to {V1_NOTES}");
                Ok(Notes::new())
            }
            Err(e) => Err(format!("does not parse: {e}")),
        }
    }
}

pub(crate) struct Owners {
    held: Mutex<Notes>,
    kept: Option<Arc<Tree>>,
    fault: Mutex<Option<String>>,
    /// Saves run one at a time, each writing the notes as they are when it runs.
    saving: tokio::sync::Mutex<()>,
    /// Every operation that makes, removes or decides ownership of an item runs alone.
    writing: tokio::sync::Mutex<()>,
    inflight: Duration,
    max_items: usize,
    max_notes: usize,
}

/// What an intent is now, in Home Assistant.
enum Resolved {
    /// The item made, with the mark of its entry.
    Made(Item, String),
    /// No item carries the intent's nonce.
    Absent,
    /// An item without a marked entry yet.
    Unsure,
}

impl Owners {
    /// The notes `kept` holds, kept there as they change.
    pub(crate) fn kept_in(kept: Kept) -> Self {
        Self {
            held: Mutex::new(kept.notes),
            kept: kept.tree,
            fault: Mutex::new(kept.fault),
            saving: tokio::sync::Mutex::new(()),
            writing: tokio::sync::Mutex::new(()),
            inflight: kept.inflight,
            max_items: kept.max_items,
            max_notes: kept.max_notes,
        }
    }

    fn held(&self) -> MutexGuard<'_, Notes> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// An error when the notes cannot be kept: nothing owned is made or removed then.
    pub(crate) fn ready(&self) -> Result<()> {
        match self
            .fault
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            Some(why) => Err(Error::Ledger(format!(
                "{why}; until that is fixed and the add-on restarted, no app's items are made or removed"
            ))),
            None => Ok(()),
        }
    }

    fn fail(&self, why: String) -> Error {
        warn!("the HA broker cannot keep what apps own: {why}");
        *self.fault.lock().unwrap_or_else(PoisonError::into_inner) = Some(why);
        self.ready()
            .err()
            .unwrap_or_else(|| Error::Ledger(String::new()))
    }

    /// The turn of one operation that makes, removes or decides ownership of an item.
    pub(crate) async fn writing(&self) -> Result<tokio::sync::MutexGuard<'_, ()>> {
        self.ready()?;
        let turn = self.writing.lock().await;
        self.ready()?;
        Ok(turn)
    }

    /// Writes `bytes` as the notes, in the directory the broker opened, which must still be
    /// the one at its path. A failure leaves the broker failed.
    async fn write(&self, bytes: Vec<u8>) -> Result<()> {
        let Some(tree) = self.kept.clone() else {
            return Ok(());
        };
        let _one = self.saving.lock().await;
        let written = rootfs::blocking::run(move || {
            let here = Tree::open(tree.path())?.meta()?;
            let held = tree.meta()?;
            if (here.dev, here.ino) != (held.dev, held.ino) {
                return Err(io::Error::other(format!(
                    "{} is no longer the directory the broker opened",
                    tree.path().display()
                )));
            }
            tree.write(
                Path::new(NOTES),
                &bytes,
                WriteOpts::new(0o600).syncing_dir(),
            )
        })
        .await;
        match written {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(self.fail(format!("cannot write {NOTES}: {e}"))),
            Err(e) => Err(self.fail(format!("cannot write {NOTES}: {e}"))),
        }
    }

    async fn save(&self) -> Result<()> {
        self.ready()?;
        let bytes = serialize(&self.held(), self.max_notes).map_err(|why| self.fail(why))?;
        self.write(bytes).await
    }

    /// Notes, durably, that the broker is about to make an item for `app_id`: refused with an
    /// error when the notes are full.
    pub(crate) async fn intend(&self, app_id: &str, intent: &Intent) -> Result<()> {
        self.ready()?;
        let bytes = {
            let mut held = self.held();
            let count: usize = held.values().map(AppNotes::len).sum();
            if count >= self.max_items {
                return Err(Error::Ledger(format!(
                    "it holds {} items, the most it keeps; remove items apps no longer need first",
                    self.max_items
                )));
            }
            held.entry(app_id.to_owned())
                .or_default()
                .intents
                .insert(intent.clone(), Instant::now());
            match serialize(&held, self.max_notes) {
                Ok(bytes) => bytes,
                Err(why) => {
                    if let Some(notes) = held.get_mut(app_id) {
                        notes.intents.remove(intent);
                    }
                    return Err(Error::Ledger(why));
                }
            }
        };
        self.write(bytes).await
    }

    /// Notes, durably, that `intent` made `item`, whose entry has the mark `instance`.
    pub(crate) async fn made(
        &self,
        app_id: &str,
        intent: &Intent,
        item: &Item,
        instance: &str,
    ) -> Result<()> {
        {
            let mut held = self.held();
            let notes = held.entry(app_id.to_owned()).or_default();
            notes.intents.remove(intent);
            notes.made.insert(item.clone(), instance.to_owned());
        }
        self.save().await
    }

    /// Drops `intent`, whose item is not there or was removed again.
    pub(crate) async fn drop_intent(&self, app_id: &str, intent: &Intent) -> Result<()> {
        let dropped = self
            .held()
            .get_mut(app_id)
            .is_some_and(|n| n.intents.remove(intent).is_some());
        if dropped { self.save().await } else { Ok(()) }
    }

    /// Forgets `item`, which the broker removed for `app_id`.
    pub(crate) async fn forget(&self, app_id: &str, item: &Item) -> Result<()> {
        let removed = self
            .held()
            .get_mut(app_id)
            .is_some_and(|n| n.made.remove(item).is_some());
        if removed { self.save().await } else { Ok(()) }
    }

    /// Forgets every item of `app_id`, once the integration no longer has the app.
    pub(crate) async fn forget_app(&self, app_id: &str) -> Result<()> {
        if self.held().remove(app_id).is_some() {
            self.save().await
        } else {
            Ok(())
        }
    }

    /// The mark noted for `item` of `app_id`, when its live entry has it.
    fn noted(&self, app_id: &str, item: &Item, registry: &Registry) -> Option<String> {
        self.held()
            .get(app_id)
            .and_then(|n| n.made.get(item))
            .filter(|mark| registry.instance_of(item) == Some(mark.as_str()))
            .cloned()
    }

    /// The item an intent was made as, found by the nonce it was made under.
    async fn resolve(
        look: &mut Look<'_>,
        registry: &Registry,
        intent: &Intent,
    ) -> Result<Resolved> {
        let item = match intent {
            Intent::Helper { domain, nonce } => {
                let name = helper_name(nonce);
                let named = look
                    .helpers(domain)
                    .await?
                    .iter()
                    .find(|i| i["name"].as_str() == Some(name.as_str()))
                    .and_then(|i| i["id"].as_str());
                match named {
                    Some(id) => Item::new(domain, id),
                    None => return Ok(Resolved::Absent),
                }
            }
            Intent::Config { kind, nonce } => {
                let item = Item::new(kind, &config_id(nonce));
                if look.existing(&item).await?.is_none() {
                    return Ok(Resolved::Absent);
                }
                item
            }
        };
        Ok(match registry.instance_of(&item) {
            Some(mark) => {
                let mark = mark.to_owned();
                Resolved::Made(item, mark)
            }
            None => Resolved::Unsure,
        })
    }

    /// Brings the notes to what Home Assistant holds: each intent whose item (the one under its
    /// nonce) is there with a marked entry becomes a made note, one whose item is not there past
    /// [`INFLIGHT`] is dropped, and a made note whose entry now has another mark, or whose item
    /// is gone, is forgotten. Run in the turn of [`Self::writing`].
    pub(crate) async fn settle(&self, c: &HaClient, registry: &Registry) -> Result<()> {
        let (intents, made): (Vec<_>, Vec<_>) = {
            let held = self.held();
            let intents = held
                .iter()
                .flat_map(|(app, n)| {
                    n.intents
                        .iter()
                        .map(|(i, at)| (app.clone(), i.clone(), *at))
                })
                .collect();
            let made = held
                .iter()
                .flat_map(|(app, n)| {
                    n.made
                        .iter()
                        .map(|(item, mark)| (app.clone(), item.clone(), mark.clone()))
                })
                .collect();
            (intents, made)
        };
        let mut settled = Vec::new();
        let mut dropped = Vec::new();
        let mut gone = Vec::new();
        let mut look = Look {
            c,
            helpers: HashMap::new(),
        };
        for (app, intent, since) in intents {
            match Self::resolve(&mut look, registry, &intent).await? {
                Resolved::Made(item, mark) => settled.push((app, intent, item, mark)),
                Resolved::Absent if since.elapsed() >= self.inflight => {
                    dropped.push((app, intent));
                }
                Resolved::Absent | Resolved::Unsure => {}
            }
        }
        for (app, item, mark) in made {
            let replaced = match registry.row(&item) {
                Some((_, Some(live))) => live != mark,
                Some((_, None)) => false,
                None => look.existing(&item).await?.is_none(),
            };
            if replaced {
                gone.push((app, item));
            }
        }
        if settled.is_empty() && dropped.is_empty() && gone.is_empty() {
            return Ok(());
        }
        {
            let mut held = self.held();
            for (app, intent, item, mark) in settled {
                let notes = held.entry(app).or_default();
                notes.intents.remove(&intent);
                notes.made.insert(item, mark);
            }
            for (app, intent) in dropped {
                if let Some(notes) = held.get_mut(&app) {
                    notes.intents.remove(&intent);
                }
            }
            for (app, item) in gone {
                if let Some(notes) = held.get_mut(&app) {
                    notes.made.remove(&item);
                }
            }
        }
        self.save().await
    }

    /// The items the integration's record of `app_id` names, bound as Home Assistant binds
    /// them and with the mark their live entry has: a mark only the broker writes there, at a
    /// publish. None when the integration has no record of the app.
    async fn recorded(
        c: &HaClient,
        app_id: &str,
        registry: &Registry,
    ) -> Result<BTreeMap<Item, String>> {
        match c.admin_get(app_id).await {
            Ok(record) => Ok(items_of(&record, registry).into_iter().collect()),
            Err(error) if error.is_app_not_found() => Ok(BTreeMap::new()),
            Err(error) => Err(error),
        }
    }

    /// The mark of `item` when `app_id` owns it: noted with the mark its live entry has, or
    /// named with that mark by the integration's record of the app. Reading the record notes
    /// nothing and no cap applies, so what the app owns is never taken for another's.
    pub(crate) async fn owned_mark(
        &self,
        c: &HaClient,
        app_id: &str,
        item: &Item,
        registry: &Registry,
    ) -> Result<Option<String>> {
        if !ownable(&item.kind) {
            return Ok(None);
        }
        if let Some(mark) = self.noted(app_id, item, registry) {
            return Ok(Some(mark));
        }
        Ok(Self::recorded(c, app_id, registry).await?.remove(item))
    }

    /// Notes, durably, every item the integration's record of `app_id` names, before a publish
    /// replaces that record: what the version before owns stays the app's for the removals
    /// that follow. The cap of new creates does not apply; notes that would not fit the file
    /// are an error, and the publish is not made.
    pub(crate) async fn keep_recorded(
        &self,
        c: &HaClient,
        app_id: &str,
        registry: &Registry,
    ) -> Result<()> {
        self.ready()?;
        let recorded = Self::recorded(c, app_id, registry).await?;
        let bytes = {
            let mut held = self.held();
            let notes = held.entry(app_id.to_owned()).or_default();
            let mut before = Vec::new();
            for (item, mark) in recorded {
                if notes.made.get(&item) != Some(&mark) {
                    before.push((item.clone(), notes.made.insert(item, mark)));
                }
            }
            if before.is_empty() {
                return Ok(());
            }
            match serialize(&held, self.max_notes) {
                Ok(bytes) => bytes,
                Err(why) => {
                    if let Some(notes) = held.get_mut(app_id) {
                        for (item, was) in before {
                            match was {
                                Some(mark) => notes.made.insert(item, mark),
                                None => notes.made.remove(&item),
                            };
                        }
                    }
                    return Err(Error::Ledger(format!(
                        "the notes cannot hold what {app_id} owns now: {why}"
                    )));
                }
            }
        };
        self.write(bytes).await
    }

    /// What `app_id` owns, as records the integration's judge takes: each item noted or named
    /// by the integration's record with its live mark, under the entity id Home Assistant gave
    /// it. Nothing else counts as the app's for the judge, so the builder's word adds nothing.
    pub(crate) async fn records(
        &self,
        c: &HaClient,
        app_id: &str,
        registry: &Registry,
    ) -> Result<Vec<OwnedRecord>> {
        let mut owned = Self::recorded(c, app_id, registry).await?;
        if let Some(notes) = self.held().get(app_id) {
            for (item, mark) in &notes.made {
                if registry.instance_of(item) == Some(mark.as_str()) {
                    owned.insert(item.clone(), mark.clone());
                }
            }
        }
        Ok(owned
            .into_iter()
            .filter_map(|(item, mark)| {
                registry.entity_of(&item).map(|entity_id| OwnedRecord {
                    entity_id: entity_id.to_owned(),
                    kind: item.kind.clone(),
                    unique_id: item.id.clone(),
                    item_id: item.id,
                    instance: Some(mark),
                })
            })
            .collect())
    }
}

/// Home Assistant's items as one settling reads them, each helper domain's list once.
struct Look<'a> {
    c: &'a HaClient,
    helpers: HashMap<String, Vec<Value>>,
}

impl Look<'_> {
    async fn helpers(&mut self, domain: &str) -> Result<&[Value]> {
        if !self.helpers.contains_key(domain) {
            let list = self.c.helper_list(domain).await?;
            self.helpers.insert(domain.to_owned(), list);
        }
        Ok(self.helpers.get(domain).map_or(&[], Vec::as_slice))
    }

    async fn existing(&mut self, item: &Item) -> Result<Option<Value>> {
        if HelperDomain::parse(&item.kind).is_some() {
            let id = item.id.as_str();
            return Ok(self
                .helpers(&item.kind)
                .await?
                .iter()
                .find(|i| i["id"].as_str() == Some(id))
                .cloned());
        }
        existing(self.c, &item.kind, &item.id).await
    }
}

/// The entity registry as one read of it: each entity's platform and unique id, and each item's
/// entity with the integration's mark on it.
pub(crate) struct Registry {
    by_entity: HashMap<String, (String, Option<String>)>,
    by_item: HashMap<Item, (String, Option<String>)>,
}

impl Registry {
    pub(crate) async fn read(c: &HaClient) -> Result<Self> {
        let mut by_entity = HashMap::new();
        let mut by_item = HashMap::new();
        for entry in c.entity_registry().await? {
            if let Some(unique_id) = &entry.unique_id {
                by_item.insert(
                    Item::new(&entry.platform, unique_id),
                    (entry.entity_id.clone(), entry.instance.clone()),
                );
            }
            by_entity.insert(entry.entity_id, (entry.platform, entry.unique_id));
        }
        Ok(Self { by_entity, by_item })
    }

    /// The registry entry of `item`: its entity id and mark.
    pub(crate) fn row(&self, item: &Item) -> Option<(&str, Option<&str>)> {
        self.by_item
            .get(item)
            .map(|(entity_id, mark)| (entity_id.as_str(), mark.as_deref()))
    }

    /// The entity Home Assistant has for `item`.
    pub(crate) fn entity_of(&self, item: &Item) -> Option<&str> {
        self.row(item).map(|(entity_id, _)| entity_id)
    }

    /// The integration's mark on the entry of `item`.
    pub(crate) fn instance_of(&self, item: &Item) -> Option<&str> {
        self.row(item).and_then(|(_, mark)| mark)
    }

    /// The item of the entity `entity_id`, when the registry has it.
    pub(crate) fn item_at(&self, entity_id: &str) -> Option<Item> {
        self.by_entity
            .get(entity_id)
            .map(|(platform, unique_id)| Item::new(platform, unique_id.as_deref().unwrap_or("")))
    }

    /// Whether `record` binds to its item as Home Assistant binds them: an ownable kind, an
    /// entity of that domain, a unique id that is the item's id (a helper's, an automation's
    /// and a script's are), when the entity has a registry entry, that entry is the item's, and
    /// when the item has one, it is that entity's.
    pub(crate) fn binds(&self, record: &OwnedRecord) -> bool {
        let domain = record.entity_id.split_once('.').map(|(d, _)| d);
        ownable(&record.kind)
            && domain == Some(record.kind.as_str())
            && record.unique_id == record.item_id
            && self
                .by_entity
                .get(&record.entity_id)
                .is_none_or(|(platform, unique_id)| {
                    *platform == record.kind && unique_id.as_deref() == Some(&record.item_id)
                })
            && self
                .entity_of(&Item::new(&record.kind, &record.item_id))
                .is_none_or(|entity_id| entity_id == record.entity_id)
    }
}

/// The items, with their marks, that the bound and marked records of the integration's record
/// of an app name, when the live entry has the same mark.
fn items_of(record: &AppRecord, registry: &Registry) -> Vec<(Item, String)> {
    record
        .owned
        .iter()
        .filter(|o| registry.binds(o))
        .filter_map(|o| {
            let item = Item::new(&o.kind, &o.item_id);
            let mark = o.instance.as_deref()?;
            (registry.instance_of(&item) == Some(mark)).then(|| (item, mark.to_owned()))
        })
        .collect()
}

/// The entity id an item would have from its own id, for an item with no registry entry: its
/// kind and its id made an object id (lowercase letters, digits and single `_` between). A
/// helper's and a script's ids are their object ids already; an automation's entity is named
/// from its alias, so for one this is a name of the item, not its entity.
pub(crate) fn derived_entity_id(item: &Item) -> String {
    let mut object = String::new();
    for c in item.id.chars() {
        let c = c.to_ascii_lowercase();
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            object.push(c);
        } else if !object.is_empty() && !object.ends_with('_') {
            object.push('_');
        }
    }
    let object = object.trim_end_matches('_');
    let object = if object.is_empty() { "item" } else { object };
    format!("{}.{object}", item.kind)
}

/// What a change touches, read from Home Assistant before it is made.
pub(crate) enum Touches {
    /// A create, of an item made under a nonce the broker picks. Once made, the app owns it.
    Creates,
    /// A configuration written under an id Home Assistant has nothing of: Home Assistant would
    /// make it, under an id the builder chose, so it is not sent (a create is
    /// [`OwnedWrite::ConfigCreate`]).
    Missing(Item),
    /// An item that is there, under the entity id Home Assistant has for it (or, with no
    /// registry entry, [`derived_entity_id`]); for an automation or a script, with its
    /// configuration now.
    Changes {
        item: Item,
        entity_id: String,
        current: Option<Value>,
    },
    /// Nothing to change: the change fails in Home Assistant as it would without the broker.
    Nothing,
}

/// The item a helper's or a configuration's change names, with what it holds now.
pub(crate) async fn existing(c: &HaClient, kind: &str, id: &str) -> Result<Option<Value>> {
    if let Some(helper) = HelperDomain::parse(kind) {
        return Ok(c
            .helper_list(helper.name())
            .await?
            .into_iter()
            .find(|item| item["id"].as_str() == Some(id)));
    }
    let config_kind = match kind {
        "automation" => crate::api::ConfigKind::Automation,
        "script" => crate::api::ConfigKind::Script,
        _ => return Ok(None),
    };
    c.config_item_get(config_kind, id).await
}

/// The item `write` names, when it names one by its id: every write but a create (whose id
/// Home Assistant or the broker picks) and a rename (which names an entity).
pub(crate) fn item_of(write: &OwnedWrite) -> Option<Item> {
    match write {
        OwnedWrite::HelperCreate { .. }
        | OwnedWrite::ConfigCreate { .. }
        | OwnedWrite::Rename { .. } => None,
        OwnedWrite::HelperUpdate {
            domain, item_id, ..
        }
        | OwnedWrite::HelperDelete {
            domain, item_id, ..
        } => Some(Item::new(domain.name(), item_id)),
        OwnedWrite::ConfigSet { kind, id, .. } | OwnedWrite::ConfigDelete { kind, id, .. } => {
            Some(Item::new(kind.name(), id))
        }
    }
}

/// What `write` touches in Home Assistant now, against `registry`. The entity a change names
/// is the one the registry has for its item, whatever entity id the write carries.
pub(crate) async fn touches(
    c: &HaClient,
    write: &OwnedWrite,
    registry: &Registry,
) -> Result<Touches> {
    if let OwnedWrite::Rename { entity_id, .. } = write {
        return Ok(match registry.item_at(entity_id) {
            None => Touches::Nothing,
            Some(item) => Touches::Changes {
                item,
                entity_id: entity_id.clone(),
                current: None,
            },
        });
    }
    let Some(item) = item_of(write) else {
        return Ok(Touches::Creates);
    };
    Ok(match existing(c, &item.kind, &item.id).await? {
        Some(now) => Touches::Changes {
            current: matches!(item.kind.as_str(), "automation" | "script").then_some(now),
            entity_id: registry
                .entity_of(&item)
                .map_or_else(|| derived_entity_id(&item), str::to_owned),
            item,
        },
        None if matches!(write, OwnedWrite::ConfigSet { .. }) => Touches::Missing(item),
        None => Touches::Nothing,
    })
}

/// The judge's effect of a change the app makes to what it owns, named `entity_id`: its
/// configuration, if any.
pub(crate) fn owned_effect(write: &OwnedWrite, entity_id: &str) -> Option<Value> {
    write.config().map(|config| {
        json!({
            "kind": "owned",
            "domain": write.domain(),
            "entity_id": entity_id,
            "config": config,
        })
    })
}

/// The judge's effect of a change to an item the app does not own, named `entity_id`: what it
/// names, what the item does now and what it would do after.
pub(crate) fn foreign_effect(
    domain: &str,
    entity_id: &str,
    write: Option<&OwnedWrite>,
    current: Option<Value>,
) -> Value {
    let mut effect = json!({"kind": "foreign", "domain": domain, "entity_id": entity_id});
    if let Some(OwnedWrite::Rename { new_entity_id, .. }) = write {
        effect["new_entity_id"] = json!(new_entity_id);
    }
    if let Some(now) = current.filter(Value::is_object) {
        effect["current"] = now;
    }
    if let Some(config) = write.and_then(OwnedWrite::config).filter(|c| c.is_object()) {
        effect["config"] = config.clone();
    }
    effect
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry(entries: &[(&str, &str, &str, Option<&str>)]) -> Registry {
        let mut by_entity = HashMap::new();
        let mut by_item = HashMap::new();
        for (entity_id, platform, unique_id, mark) in entries {
            by_entity.insert(
                (*entity_id).to_owned(),
                ((*platform).to_owned(), Some((*unique_id).to_owned())),
            );
            by_item.insert(
                Item::new(platform, unique_id),
                ((*entity_id).to_owned(), mark.map(str::to_owned)),
            );
        }
        Registry { by_entity, by_item }
    }

    fn record(
        entity_id: &str,
        kind: &str,
        unique_id: &str,
        item_id: &str,
        instance: Option<&str>,
    ) -> OwnedRecord {
        OwnedRecord {
            entity_id: entity_id.into(),
            kind: kind.into(),
            unique_id: unique_id.into(),
            item_id: item_id.into(),
            instance: instance.map(str::to_owned),
        }
    }

    fn helper(n: usize) -> Intent {
        Intent::Helper {
            domain: "timer".into(),
            nonce: format!("{n:032x}"),
        }
    }

    /// The cap is met before a create, with an error, and nothing noted is dropped.
    #[tokio::test]
    async fn the_notes_refuse_an_intent_past_the_cap_and_drop_nothing() {
        let owners = Owners::kept_in(Kept::memory());
        for n in 0..MAX_ITEMS - 1 {
            owners
                .held()
                .entry("a".into())
                .or_default()
                .made
                .insert(Item::new("timer", &n.to_string()), "m".into());
        }
        // The control: one more fits.
        owners.intend("b", &helper(0)).await.unwrap();
        let error = owners.intend("b", &helper(1)).await.unwrap_err();
        assert!(
            matches!(&error, Error::Ledger(why) if why.contains("the most it keeps")),
            "{error}"
        );
        let held: usize = owners.held().values().map(AppNotes::len).sum();
        assert_eq!(held, MAX_ITEMS);
        assert!(owners.ready().is_ok(), "a full record is not a fault");
    }

    /// One size bounds the file both ways, and the cap's worst case fits in it:
    /// every item in an app of its own, with the longest app id (every byte escaped) and ids.
    #[test]
    fn the_most_items_at_the_longest_ids_fit_the_file() {
        let mut notes = Notes::new();
        let long_id = "x".repeat(255);
        for n in 0..MAX_ITEMS {
            let app = format!("{n:05}{}", "\"".repeat(250));
            let entry = notes.entry(app).or_default();
            if n % 2 == 0 {
                entry
                    .made
                    .insert(Item::new("input_datetime", &long_id), "f".repeat(32));
            } else {
                entry.intents.insert(
                    Intent::Config {
                        kind: "input_datetime".into(),
                        nonce: format!("{n:032x}"),
                    },
                    Instant::now(),
                );
            }
        }
        let bytes = serialize(&notes, MAX_NOTES).expect("the worst case fits");
        // The control: the case is near the limit, so the limit is what is tested.
        assert!(bytes.len() > MAX_NOTES * 2 / 3, "{} bytes", bytes.len());
    }

    #[test]
    fn only_helpers_automations_and_scripts_can_be_owned() {
        for domain in ["timer", "input_boolean", "automation", "script"] {
            assert!(ownable(domain), "{domain}");
        }
        for domain in ["lock", "cover", "alarm_control_panel", "camera", "light"] {
            assert!(!ownable(domain), "{domain}");
        }
    }

    /// An item with no registry entry is named from its own id, never from what
    /// the builder said, and the name is an entity id Home Assistant would take.
    #[test]
    fn an_item_without_an_entry_is_named_from_its_own_id() {
        for (kind, id, want) in [
            ("timer", "ab_door_wait", "timer.ab_door_wait"),
            ("automation", "1729000000000", "automation.1729000000000"),
            ("automation", "Night-Lock__2", "automation.night_lock_2"),
            ("script", "_x_", "script.x"),
            ("automation", "--", "automation.item"),
        ] {
            assert_eq!(derived_entity_id(&Item::new(kind, id)), want);
        }
    }

    /// A record binds as Home Assistant binds an entity to its item, so a broker-made
    /// item id paired with a person's unique id, or an entity of another item, names nothing; and
    /// a record counts only with the mark its live entry has.
    #[test]
    fn a_record_counts_only_when_it_binds_and_carries_the_live_mark() {
        let registry = registry(&[
            (
                "automation.locks_at_night",
                "automation",
                "locks_at_night",
                Some("m1"),
            ),
            ("timer.ab_door_wait", "timer", "ab_door_wait", Some("m2")),
            ("timer.ab_door_gone", "timer", "ab_door_gone", Some("m4")),
        ]);
        let binds = |r: OwnedRecord| registry.binds(&r);
        // The controls: the app's own timer, and an item with no entity yet.
        assert!(binds(record(
            "timer.ab_door_wait",
            "timer",
            "ab_door_wait",
            "ab_door_wait",
            None
        )));
        assert!(binds(record(
            "timer.ab_door_new",
            "timer",
            "ab_door_new",
            "ab_door_new",
            None
        )));
        // A unique id that is not the item's: the person's automation, claimed.
        assert!(!binds(record(
            "automation.ab_door_night",
            "automation",
            "locks_at_night",
            "ab_door_night",
            None
        )));
        // An entity whose registry entry is another item's.
        assert!(!binds(record(
            "automation.locks_at_night",
            "automation",
            "ab_door_night",
            "ab_door_night",
            None
        )));
        // A free entity id paired with an item the registry has under another entity.
        assert!(!binds(record(
            "automation.ab_door_night",
            "automation",
            "locks_at_night",
            "locks_at_night",
            None
        )));
        // An entity of another domain than the kind, and a kind no app owns.
        assert!(!binds(record(
            "lock.front_door",
            "timer",
            "front",
            "front",
            None
        )));
        assert!(!binds(record(
            "lock.front_door",
            "lock",
            "front",
            "front",
            None
        )));
        let app = AppRecord {
            app_id: "door".into(),
            name: "Door".into(),
            icon: "mdi:door".into(),
            version: 1,
            manifest: json!({}),
            grants: Vec::new(),
            access: crate::types::Access::Admins,
            users: Vec::new(),
            owned: vec![
                record(
                    "timer.ab_door_wait",
                    "timer",
                    "ab_door_wait",
                    "ab_door_wait",
                    Some("m2"),
                ),
                record(
                    "automation.ab_door_night",
                    "automation",
                    "locks_at_night",
                    "ab_door_night",
                    Some("m1"),
                ),
                // A helper made again by a person: its entry has another mark now.
                record(
                    "timer.ab_door_gone",
                    "timer",
                    "ab_door_gone",
                    "ab_door_gone",
                    Some("m3"),
                ),
                // A record without a mark owns nothing.
                record(
                    "automation.locks_at_night",
                    "automation",
                    "locks_at_night",
                    "locks_at_night",
                    None,
                ),
            ],
            url_path: String::new(),
            sha256: String::new(),
            published_at: String::new(),
            published_by: String::new(),
        };
        assert_eq!(
            items_of(&app, &registry),
            [(Item::new("timer", "ab_door_wait"), "m2".to_owned())]
        );
    }

    /// Every intent is made under a nonce of its own, in a form Home Assistant
    /// takes: a helper's name, a script's object id.
    #[test]
    fn each_intent_has_a_fresh_nonce_its_item_is_made_under() {
        let nonce = fresh_nonce();
        assert_ne!(nonce, fresh_nonce());
        assert!(is_nonce(&nonce), "{nonce}");
        let id = config_id(&nonce);
        assert!(
            id.bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_'),
            "{id}"
        );
        assert_eq!(helper_name(&nonce), format!("App Builder {nonce}"));
    }

    /// A second-form file keeps its made notes and its helpers' intents, whose
    /// names carry their nonce, and names the configuration intents it cannot keep.
    #[test]
    fn second_form_notes_keep_what_a_nonce_or_a_mark_binds() {
        let nonce = "0123456789abcdef0123456789abcdef";
        let v2: V2File = serde_json::from_value(json!({
            "version": 2,
            "apps": {"door": {
                "made": [{"kind": "timer", "id": "wait", "instance": "m1"}],
                "intents": [
                    {"helper": {"domain": "timer", "name": format!("App Builder {nonce}")}},
                    {"helper": {"domain": "timer", "name": "Kitchen"}},
                    {"config": {"kind": "automation", "id": "night", "sha256": "0".repeat(64)}},
                ],
            }},
        }))
        .unwrap();
        let (notes, dropped) = from_v2(v2, Instant::now());
        let door = &notes["door"];
        assert_eq!(door.made[&Item::new("timer", "wait")], "m1");
        assert_eq!(
            door.intents.keys().collect::<Vec<_>>(),
            [&Intent::Helper {
                domain: "timer".into(),
                nonce: nonce.into()
            }]
        );
        assert_eq!(
            dropped,
            ["door: helper timer \"Kitchen\"", "door: automation night"]
        );
    }
}
