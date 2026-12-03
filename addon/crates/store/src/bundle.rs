use std::collections::BTreeMap;
use std::path::Path;

use rootfs::{Dir, Limits, WriteOpts};

use crate::error::{Error, Result};

/// An app bundle: relative paths with `/` separators and their bytes, including the
/// `.build/` files. This is exactly the tree of a version commit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bundle {
    files: BTreeMap<String, Vec<u8>>,
}

impl Bundle {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, path: impl Into<String>, bytes: impl Into<Vec<u8>>) -> Result<()> {
        let path = path.into();
        check_path(&path)?;
        self.files.insert(path, bytes.into());
        Ok(())
    }

    pub fn get(&self, path: &str) -> Option<&[u8]> {
        self.files.get(path).map(Vec::as_slice)
    }

    pub fn remove(&mut self, path: &str) -> Option<Vec<u8>> {
        self.files.remove(path)
    }

    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &[u8])> {
        self.files.iter().map(|(k, v)| (k.as_str(), v.as_slice()))
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.files.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Reads every file of `tree`, the workspace the agent writes while the builder reads it.
    /// Only regular files with one link are taken: a link, a pipe or a second name for a file
    /// elsewhere must not make the builder commit that file's content.
    pub fn from_tree(tree: &dyn Dir) -> Result<Self> {
        let limits = Limits {
            max_files: 1024,
            max_file_bytes: 8 * 1024 * 1024,
            max_total_bytes: 32 * 1024 * 1024,
        };
        let mut bundle = Self::new();
        for (path, bytes) in tree.read_files(Path::new(""), limits)? {
            bundle.insert(path, bytes)?;
        }
        Ok(bundle)
    }

    /// Writes the bundle into `tree`, which must be empty. The files are 0644 and the
    /// directories 0755, owned by whoever writes `tree`: the agent, when it is the agent's place.
    pub fn write_to(&self, tree: &dyn Dir) -> Result<()> {
        if !tree.read_dir(Path::new(""))?.is_empty() {
            return Err(Error::Exists("the target directory".to_owned()));
        }
        for (path, bytes) in &self.files {
            let target = Path::new(path);
            if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
                tree.create_dir_all(parent, 0o755)?;
            }
            tree.write(target, bytes, WriteOpts::new(0o644))?;
        }
        Ok(())
    }
}

/// A path is relative, uses `/`, has no empty, `.` or `..` component, and none is `.git`.
fn check_path(path: &str) -> Result<()> {
    let bad = path.is_empty()
        || path.contains('\\')
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == ".." || part == ".git");
    if bad {
        Err(Error::Invalid(format!("bundle path {path:?}")))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rootfs::Tree;

    #[test]
    fn rejects_escaping_paths() {
        let mut bundle = Bundle::new();
        for path in ["../x", "/x", "a//b", ".git/config", "a/./b", "a\\b", ""] {
            assert!(bundle.insert(path, b"x".to_vec()).is_err(), "{path}");
        }
        bundle.insert("a/b.js", b"x".to_vec()).unwrap();
    }

    #[test]
    fn round_trips_through_a_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let mut bundle = Bundle::new();
        bundle.insert("app.json", b"{}".to_vec()).unwrap();
        bundle
            .insert(".build/page.html", b"<html>".to_vec())
            .unwrap();
        let dir = tmp.path().join("ws");
        std::fs::create_dir(&dir).unwrap();
        let tree = Tree::open(&dir).unwrap();
        bundle.write_to(&tree).unwrap();
        assert_eq!(Bundle::from_tree(&tree).unwrap(), bundle);
        assert!(
            bundle.write_to(&tree).is_err(),
            "a non-empty target is refused"
        );
    }

    #[test]
    fn a_link_in_the_workspace_is_refused_not_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("ws");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(tmp.path().join("options.json"), "KEYS").unwrap();
        std::os::unix::fs::symlink(tmp.path().join("options.json"), dir.join("app.json")).unwrap();
        let err = Bundle::from_tree(&Tree::open(&dir).unwrap()).unwrap_err();
        assert!(err.to_string().contains("app.json"), "{err}");
    }
}
