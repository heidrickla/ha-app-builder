//! The folder an agent works in during one build (architecture section 2, "The `/data` layout").
//!
//! When the agent is a user of its own, the folder is the agent's place: the warden makes it
//! under `work/`, the agent's user owns it from the start, and every read and write the builder
//! makes of it is a request that the place's worker does as that user. Root never opens it. A
//! builder with no agent user (a development run) makes the folder itself under
//! `work/<parents>/` and reaches it through an open [`Tree`].

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rootfs::{Dir, Tree};

pub struct Workspace {
    held: Held,
    tree: Arc<dyn Dir>,
}

enum Held {
    Place(Arc<supervise::Place>),
    Own {
        /// The directory that holds the app's folder, to remove the folder when it is empty.
        top: Tree,
        app_name: String,
        /// The app's folder, holding the builds of the app.
        app: Tree,
        name: String,
    },
}

impl Workspace {
    /// The agent's place under `work_root`, which the warden makes for the agent's user `uid`.
    ///
    /// # Errors
    /// The warden refused or could not make the place.
    pub fn for_agent(work_root: &Path, uid: u32) -> io::Result<Self> {
        let kind = programs::place("workspace")
            .ok_or_else(|| io::Error::other("the table has no workspace place"))?;
        let place = Arc::new(supervise::Place::make(kind, work_root, uid)?);
        Ok(Self {
            tree: place.clone(),
            held: Held::Place(place),
        })
    }

    /// Makes `work_root/<parents>/<name>` with every folder the builder's own at mode 0755, and
    /// opens the last one. `parents` is at least one name long.
    ///
    /// # Errors
    /// A folder cannot be made or opened, or a name is taken by something that is not a folder.
    pub fn create(work_root: &Path, parents: &[&str], name: &str) -> io::Result<Self> {
        let (app_name, above) = parents
            .split_last()
            .ok_or_else(|| io::Error::other("a workspace needs a parent folder"))?;
        let mut top = Tree::open(work_root)?;
        for part in above {
            top.create_dir_all(Path::new(part), 0o755)?;
            top = top.open_dir(Path::new(part))?;
        }
        top.create_dir_all(Path::new(app_name), 0o755)?;
        let app = top.open_dir(Path::new(app_name))?;
        app.create_dir_all(Path::new(name), 0o755)?;
        let tree = Arc::new(app.open_dir(Path::new(name))?);
        Ok(Self {
            held: Held::Own {
                top,
                app_name: (*app_name).to_owned(),
                app,
                name: name.to_owned(),
            },
            tree,
        })
    }

    #[must_use]
    pub fn tree(&self) -> &Arc<dyn Dir> {
        &self.tree
    }

    #[must_use]
    pub fn path(&self) -> PathBuf {
        self.tree.path().to_path_buf()
    }

    /// Removes the folder with everything the agent left in it; for a folder of the builder's
    /// own, also the app's folder when no other build of the app has left files there.
    ///
    /// # Errors
    /// The folder cannot be removed.
    pub fn remove(&self) -> io::Result<()> {
        match &self.held {
            Held::Place(place) => place.remove(),
            Held::Own {
                top,
                app_name,
                app,
                name,
            } => {
                match app.remove_tree(Path::new(name)) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                    _ => {}
                }
                // Succeeds only when empty.
                let _ = top.remove_dir(Path::new(app_name));
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use rootfs::WriteOpts;

    /// A stand-in for the agent, 8100 above the block's first uid, apart from the other tests'.
    fn stand_in() -> u32 {
        std::env::var("AB_STAND_IN_FIRST")
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .map_or_else(
                || 1_000_000 + (std::process::id() % 1_000_000) * 4096 + 8100,
                |first| first + 8100,
            )
    }

    #[test]
    fn an_agents_workspace_is_its_place_and_the_builder_works_in_it_as_the_agent() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        if !rootfs::is_root() {
            assert!(
                std::env::var_os("AB_REQUIRE_CHROMIUM").is_none(),
                "AB_REQUIRE_CHROMIUM is set and this case needs root"
            );
            return;
        }
        let work = tempfile::tempdir().unwrap();
        std::fs::set_permissions(work.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let uid = stand_in();
        let space = Workspace::for_agent(work.path(), uid).unwrap();
        let path = space.path();
        assert_eq!(path.parent(), Some(work.path()));
        assert_eq!(std::fs::metadata(&path).unwrap().uid(), uid);
        space
            .tree()
            .write(Path::new("app.json"), b"{}", WriteOpts::new(0o644))
            .unwrap();
        // Written by the place's worker, so the agent's from the start.
        assert_eq!(std::fs::metadata(path.join("app.json")).unwrap().uid(), uid);
        assert_eq!(space.tree().read(Path::new("app.json"), 16).unwrap(), b"{}");
        space.remove().unwrap();
        assert!(!path.exists(), "the workspace is still there");
    }
}
