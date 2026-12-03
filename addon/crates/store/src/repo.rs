//! One bare git repository per app. `main` holds the versions (tagged `v<n>`) and the
//! read-back commits; `drafts/<build_id>` branches hold failed and cancelled builds.

use std::path::Path;

use gix::ObjectId;
use gix::bstr::ByteSlice;
use gix::objs::tree::EntryKind;
use gix::refs::transaction::PreviousValue;
use serde::Serialize;
use serde_json::Value;

use crate::bundle::Bundle;
use crate::error::{Error, Result, git};
use crate::fsutil;
use crate::mode::PageMode;

const MAIN: &str = "refs/heads/main";

/// A place in the repository that can be read as a bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rev {
    Version(u32),
    /// The tip of `main`, which may be a read-back commit after the last version.
    Main,
    Draft(String),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VersionInfo {
    pub n: u32,
    pub commit: String,
    /// Commit time, seconds since the epoch.
    pub at: i64,
    /// First line of the commit message, `Version <n>: <request>`.
    pub message: String,
    /// The check summary stored as the tag message; `null` when it is not JSON.
    pub summary: Value,
    /// The page mode that built it.
    pub mode: PageMode,
}

pub struct AppRepo {
    repo: gix::Repository,
}

impl AppRepo {
    pub(crate) fn init(dir: &Path) -> Result<Self> {
        rootfs::local::init_bare_repository(dir).map_err(git)?;
        // gix puts HEAD on the configured default branch; the contract names `main`.
        fsutil::write_atomic(&dir.join("HEAD"), b"ref: refs/heads/main\n")?;
        Self::open(dir)
    }

    pub(crate) fn open(dir: &Path) -> Result<Self> {
        Ok(Self {
            repo: rootfs::local::open_repository(dir).map_err(git)?,
        })
    }

    /// The number the next version gets: one more than the highest tag, 1 when there is none.
    pub fn next_version(&self) -> Result<u32> {
        Ok(self.versions()?.last().map_or(1, |v| v.n + 1))
    }

    /// Every version, oldest first, found by its `v<n>` tag.
    pub fn versions(&self) -> Result<Vec<VersionInfo>> {
        let mut found = Vec::new();
        let platform = self.repo.references().map_err(git)?;
        for reference in platform.tags().map_err(git)? {
            let mut reference = reference.map_err(git)?;
            let name = reference.name().shorten().to_string();
            let Some(n) = name.strip_prefix('v').and_then(|d| d.parse::<u32>().ok()) else {
                continue;
            };
            let summary = self.tag_summary(reference.id().detach());
            let commit = reference.peel_to_commit().map_err(git)?;
            found.push(version_info(n, &commit, summary)?);
        }
        found.sort_by_key(|v| v.n);
        Ok(found)
    }

    pub fn version(&self, n: u32) -> Result<VersionInfo> {
        self.versions()?
            .into_iter()
            .find(|v| v.n == n)
            .ok_or_else(|| Error::NotFound(format!("version {n}")))
    }

    fn tag_summary(&self, id: ObjectId) -> Value {
        let Ok(object) = self.repo.find_object(id) else {
            return Value::Null;
        };
        let Ok(tag) = object.try_into_tag() else {
            return Value::Null;
        };
        tag.decode()
            .ok()
            .and_then(|t| serde_json::from_slice(t.message.trim()).ok())
            .unwrap_or(Value::Null)
    }

    /// Commits the whole bundle as the next version on `main` and tags it `v<n>` with the
    /// check summary as the tag message. The commit records the page `mode` that built it.
    pub fn commit_version(
        &self,
        bundle: &Bundle,
        request: &str,
        summary: &Value,
        mode: PageMode,
    ) -> Result<VersionInfo> {
        let n = self.next_version()?;
        let first_line = request.lines().next().unwrap_or("").trim();
        let message = mode.recorded_in(&format!("Version {n}: {first_line}"));
        let commit = self.commit_on(MAIN, bundle, &message, self.try_tip(MAIN)?)?;
        let tagger = signature();
        let mut buf = gix::date::parse::TimeBuf::default();
        self.repo
            .tag(
                format!("v{n}"),
                commit,
                gix::objs::Kind::Commit,
                Some(tagger.to_ref(&mut buf)),
                serde_json::to_string(summary)?,
                PreviousValue::MustNotExist,
            )
            .map_err(git)?;
        self.version(n)
    }

    /// Commits owned-entity changes read back from Home Assistant on `main`, without a tag.
    pub fn commit_readback(&self, bundle: &Bundle, message: &str) -> Result<String> {
        let commit = self.commit_on(MAIN, bundle, message, self.try_tip(MAIN)?)?;
        Ok(commit.to_string())
    }

    /// Keeps a failed or cancelled build as branch `drafts/<build_id>`. Its parent is the
    /// commit of `base` (the version the build started from), or none for a new app. The commit
    /// records the page `mode` of the build.
    pub fn save_draft(
        &self,
        build_id: &str,
        bundle: &Bundle,
        message: &str,
        base: Option<u32>,
        mode: PageMode,
    ) -> Result<String> {
        check_build_id(build_id)?;
        let parent = match base {
            Some(n) => Some(self.resolve(&Rev::Version(n))?),
            None => None,
        };
        let branch = format!("refs/heads/drafts/{build_id}");
        Ok(self
            .commit_on(&branch, bundle, &mode.recorded_in(message), parent)?
            .to_string())
    }

    /// The page mode a draft was built in.
    pub fn draft_mode(&self, build_id: &str) -> Result<PageMode> {
        let commit = self
            .repo
            .find_commit(self.resolve(&Rev::Draft(build_id.to_owned()))?)
            .map_err(git)?;
        let message = commit.message_raw().map_err(git)?;
        Ok(PageMode::from_message(&message.to_str_lossy()))
    }

    /// Ids of the builds that have a draft branch.
    pub fn drafts(&self) -> Result<Vec<String>> {
        let platform = self.repo.references().map_err(git)?;
        let mut ids = Vec::new();
        for reference in platform.prefixed("refs/heads/drafts/").map_err(git)? {
            let reference = reference.map_err(git)?;
            ids.push(
                reference
                    .name()
                    .shorten()
                    .to_string()
                    .trim_start_matches("drafts/")
                    .to_owned(),
            );
        }
        ids.sort();
        Ok(ids)
    }

    /// Removes a draft branch.
    pub fn delete_draft(&self, build_id: &str) -> Result<()> {
        check_build_id(build_id)?;
        let name = format!("refs/heads/drafts/{build_id}");
        let reference = self
            .repo
            .try_find_reference(name.as_str())
            .map_err(git)?
            .ok_or_else(|| Error::NotFound(format!("draft {build_id}")))?;
        reference.delete().map_err(git)
    }

    /// The files of a version, `main` or a draft.
    pub fn bundle_at(&self, rev: &Rev) -> Result<Bundle> {
        let commit = self.repo.find_commit(self.resolve(rev)?).map_err(git)?;
        let tree = commit.tree().map_err(git)?;
        let mut bundle = Bundle::new();
        self.read_tree(&tree, "", &mut bundle)?;
        Ok(bundle)
    }

    /// Writes the files of `rev` into `dest`, which must be empty.
    pub fn checkout(&self, rev: &Rev, dest: &dyn rootfs::Dir) -> Result<()> {
        self.bundle_at(rev)?.write_to(dest)
    }

    /// One file of `rev`, for example `app.json` of a version, or `None` when it is not there.
    pub fn read_file(&self, rev: &Rev, path: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.bundle_at(rev)?.get(path).map(<[u8]>::to_vec))
    }

    fn read_tree(&self, tree: &gix::Tree<'_>, prefix: &str, out: &mut Bundle) -> Result<()> {
        for entry in tree.iter() {
            let entry = entry.map_err(git)?;
            let name = entry.filename().to_str().map_err(git)?;
            let path = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}/{name}")
            };
            match entry.mode().kind() {
                EntryKind::Tree => {
                    let sub = self.repo.find_tree(entry.oid()).map_err(git)?;
                    self.read_tree(&sub, &path, out)?;
                }
                EntryKind::Blob | EntryKind::BlobExecutable => {
                    let blob = self.repo.find_blob(entry.oid()).map_err(git)?;
                    out.insert(path, blob.data.clone())?;
                }
                other => {
                    return Err(Error::Invalid(format!(
                        "{path}: unsupported entry {other:?}"
                    )));
                }
            }
        }
        Ok(())
    }

    fn resolve(&self, rev: &Rev) -> Result<ObjectId> {
        let (name, label) = match rev {
            Rev::Version(n) => (format!("refs/tags/v{n}"), format!("version {n}")),
            Rev::Main => (MAIN.to_owned(), "main".to_owned()),
            Rev::Draft(id) => {
                check_build_id(id)?;
                (format!("refs/heads/drafts/{id}"), format!("draft {id}"))
            }
        };
        let mut reference = self
            .repo
            .try_find_reference(name.as_str())
            .map_err(git)?
            .ok_or(Error::NotFound(label))?;
        Ok(reference.peel_to_commit().map_err(git)?.id)
    }

    fn try_tip(&self, name: &str) -> Result<Option<ObjectId>> {
        match self.repo.try_find_reference(name).map_err(git)? {
            Some(mut reference) => Ok(Some(reference.peel_to_commit().map_err(git)?.id)),
            None => Ok(None),
        }
    }

    fn commit_on(
        &self,
        reference: &str,
        bundle: &Bundle,
        message: &str,
        parent: Option<ObjectId>,
    ) -> Result<ObjectId> {
        let empty = ObjectId::empty_tree(self.repo.object_hash());
        let mut editor = self.repo.edit_tree(empty).map_err(git)?;
        for (path, bytes) in bundle.iter() {
            let blob = self.repo.write_blob(bytes).map_err(git)?;
            editor
                .upsert(path, EntryKind::Blob, blob.detach())
                .map_err(git)?;
        }
        let tree = editor.write().map_err(git)?;
        let who = signature();
        let mut buf = gix::date::parse::TimeBuf::default();
        let mut buf2 = gix::date::parse::TimeBuf::default();
        let id = self
            .repo
            .commit_as(
                who.to_ref(&mut buf),
                who.to_ref(&mut buf2),
                reference,
                message,
                tree.detach(),
                parent,
            )
            .map_err(git)?;
        Ok(id.detach())
    }
}

fn version_info(n: u32, commit: &gix::Commit<'_>, summary: Value) -> Result<VersionInfo> {
    let message = commit.message_raw().map_err(git)?;
    Ok(VersionInfo {
        n,
        commit: commit.id.to_string(),
        at: commit.time().map_err(git)?.seconds,
        message: message
            .lines()
            .next()
            .unwrap_or_default()
            .to_str_lossy()
            .into_owned(),
        summary,
        mode: PageMode::from_message(&message.to_str_lossy()),
    })
}

fn signature() -> gix::actor::Signature {
    gix::actor::Signature {
        name: "App Builder".into(),
        email: "app-builder@localhost".into(),
        time: gix::date::Time::now_utc(),
    }
}

/// Build ids become part of a ref name, so they are limited to a safe alphabet.
fn check_build_id(id: &str) -> Result<()> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if ok {
        Ok(())
    } else {
        Err(Error::Invalid(format!("build id {id:?}")))
    }
}
