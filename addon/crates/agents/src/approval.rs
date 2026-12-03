//! The write approval both agents share (architecture section 10): a write is allowed when
//! the path is inside the workspace and passes through no symbolic link, the target is not a
//! symbolic link, the path is not under `.build/` or `.git/`, the name and the sizes fit the
//! bundle rules, and the build is past its plan turn.
//!
//! The workspace is the agent's, and the builder looks at it only through its [`Dir`]: the
//! agent's place, whose worker runs as the agent. The checks below read what is there with
//! descriptor-relative calls beneath the place, so a link the agent swaps in leads nowhere.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use rootfs::{Dir, Kind};

pub const MAX_FILES: usize = 64;
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
pub const MAX_BUNDLE_BYTES: u64 = 4 * 1024 * 1024;
pub const PLAN_DENIAL: &str =
    "Propose the plan first; files are written after the person confirms it.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Every write is denied; the agent ends by calling `propose_plan` or `decline`.
    Plan,
    Build,
}

/// One file the agent wants to write or delete.
#[derive(Debug, Clone)]
pub struct WriteRequest<'a> {
    pub tool: &'a str,
    /// The agent's id for the tool call, to match the decision to its `ToolUse` event.
    pub use_id: Option<&'a str>,
    pub path: &'a Path,
    /// The size the file will have, when known.
    pub new_size: Option<u64>,
    pub delete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub allowed: bool,
    /// Why a write was denied.
    pub reason: Option<String>,
    /// The path relative to the workspace when it resolved, else as given.
    pub path: String,
}

impl Decision {
    fn allow(path: String) -> Self {
        Self {
            allowed: true,
            reason: None,
            path,
        }
    }

    fn deny(path: String, reason: impl Into<String>) -> Self {
        Self {
            allowed: false,
            reason: Some(reason.into()),
            path,
        }
    }
}

#[derive(Debug, Clone)]
pub struct WriteApproval {
    tree: Arc<dyn Dir>,
}

impl WriteApproval {
    #[must_use]
    pub fn new(tree: Arc<dyn Dir>) -> Self {
        Self { tree }
    }

    /// The workspace's canonical path.
    #[must_use]
    pub fn root(&self) -> &Path {
        self.tree.path()
    }

    #[must_use]
    pub fn tree(&self) -> &dyn Dir {
        &*self.tree
    }

    /// Decides one write. Reads the workspace, so async code runs it through
    /// `rootfs::blocking::run`.
    #[must_use]
    pub fn decide(&self, phase: Phase, request: &WriteRequest<'_>) -> Decision {
        let shown = request.path.to_string_lossy().into_owned();
        if phase == Phase::Plan {
            return Decision::deny(shown, PLAN_DENIAL);
        }
        let rel = match self.relative(request.path) {
            Ok(rel) => rel,
            Err(reason) => return Decision::deny(shown, reason),
        };
        let rel_text = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        if let Err(reason) = check_name(&rel_text) {
            return Decision::deny(rel_text, reason);
        }
        if let Some(reason) = self.link_or_file_in_the_way(&rel) {
            return Decision::deny(rel_text, reason);
        }
        if !request.delete
            && let Err(reason) = self.check_sizes(&rel, request.new_size)
        {
            return Decision::deny(rel_text, reason);
        }
        Decision::allow(rel_text)
    }

    /// Why a write to `rel` cannot go ahead: a step of the path is a link, or a file where a
    /// directory must be. A step that does not exist yet is fine; the write makes it.
    fn link_or_file_in_the_way(&self, rel: &Path) -> Option<&'static str> {
        let count = rel.components().count();
        let mut at = PathBuf::new();
        for (i, part) in rel.components().enumerate() {
            at.push(part);
            match self.tree.stat(&at) {
                Ok(meta) if meta.kind == Kind::Symlink => {
                    return Some(if i + 1 == count {
                        "The target is a symbolic link."
                    } else {
                        "The path passes through a symbolic link or a file."
                    });
                }
                Ok(meta) if meta.kind != Kind::Dir && i + 1 < count => {
                    return Some("The path passes through a symbolic link or a file.");
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
                Err(_) => return Some("The path passes through a symbolic link or a file."),
            }
        }
        None
    }

    /// The path below the workspace root, or why there is none. The path is taken by name;
    /// what is on disk under it is looked at by the caller, through the tree.
    pub(crate) fn relative(&self, given: &Path) -> Result<PathBuf, String> {
        if given
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        {
            return Err("The path must not contain . or .. parts.".into());
        }
        let rel = if given.is_absolute() {
            given
                .strip_prefix(self.root())
                .map_err(|_| "The path is outside the app's workspace.".to_owned())?
                .to_path_buf()
        } else {
            given.to_path_buf()
        };
        if rel.as_os_str().is_empty() {
            return Err("The path names no file.".into());
        }
        Ok(rel)
    }

    fn check_sizes(&self, target: &Path, new_size: Option<u64>) -> Result<(), String> {
        if let Some(size) = new_size
            && size > MAX_FILE_BYTES
        {
            return Err(format!(
                "The file would be {size} bytes; a file may be at most {MAX_FILE_BYTES}."
            ));
        }
        // The builder's `.build/` and `.git/` are left out of the count.
        let target = target.to_string_lossy().replace('\\', "/");
        let listed = self.tree.list(Path::new(""), false).unwrap_or_default();
        let (files, bytes) = listed
            .iter()
            .filter(|f| !(f.path.starts_with(".build/") || f.path.starts_with(".git/")))
            .filter(|f| f.path != target)
            .fold((0usize, 0u64), |(n, b), f| (n + 1, b + f.size));
        if files + 1 > MAX_FILES {
            return Err(format!("A bundle may hold at most {MAX_FILES} files."));
        }
        if let Some(size) = new_size
            && bytes + size > MAX_BUNDLE_BYTES
        {
            return Err(format!(
                "The bundle would be {} bytes; it may be at most {MAX_BUNDLE_BYTES}.",
                bytes + size
            ));
        }
        Ok(())
    }
}

/// Bundle names are `[a-z0-9_./-]`, with no dotfile; `.build/` and `.git/` are never written.
fn check_name(rel: &str) -> Result<(), String> {
    let first = rel.split('/').next().unwrap_or_default();
    if first == ".build" || first == ".git" {
        return Err(format!(
            "{first}/ belongs to the builder; write the app's own files."
        ));
    }
    let ok_char = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "_./-".contains(c);
    if !rel.chars().all(ok_char) || rel.split('/').any(|part| part.starts_with('.')) {
        return Err(format!(
            "The name {rel} is not allowed: use lower-case letters, digits and _ . / - only, with no dotfile."
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use rootfs::Tree;

    use super::*;

    fn setup() -> (tempfile::TempDir, WriteApproval) {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        fs::create_dir_all(ws.join("owned")).unwrap();
        let approval = WriteApproval::new(Arc::new(Tree::open(&ws).unwrap()));
        (tmp, approval)
    }

    fn write(a: &WriteApproval, phase: Phase, path: &str, size: Option<u64>) -> Decision {
        a.decide(
            phase,
            &WriteRequest {
                tool: "Write",
                use_id: None,
                path: Path::new(path),
                new_size: size,
                delete: false,
            },
        )
    }

    #[test]
    fn plan_turn_denies_everything() {
        let (_t, a) = setup();
        let d = write(&a, Phase::Plan, "index.html", Some(1));
        assert!(!d.allowed);
        assert_eq!(d.reason.as_deref(), Some(PLAN_DENIAL));
    }

    #[test]
    fn build_turn_allows_bundle_files() {
        let (_t, a) = setup();
        for path in [
            "index.html",
            "lib/helpers.js",
            "owned/timer.ab_x_t.json",
            "app.json",
            "tests/acceptance.json",
        ] {
            let d = write(&a, Phase::Build, path, Some(10));
            assert!(d.allowed, "{path}: {:?}", d.reason);
            assert_eq!(d.path, path);
        }
    }

    #[test]
    fn absolute_paths_inside_are_allowed_outside_denied() {
        let (_t, a) = setup();
        let inside = a.root().join("main.js");
        assert!(write(&a, Phase::Build, inside.to_str().unwrap(), None).allowed);
        let outside = a.root().parent().unwrap().join("other.js");
        let d = write(&a, Phase::Build, outside.to_str().unwrap(), None);
        assert!(!d.allowed);
        assert!(d.reason.unwrap().contains("outside"));
    }

    #[test]
    fn parent_parts_are_denied() {
        let (_t, a) = setup();
        for path in ["../x.js", "lib/../../x.js", "./x.js"] {
            assert!(!write(&a, Phase::Build, path, None).allowed, "{path}");
        }
    }

    #[test]
    fn builder_directories_are_denied() {
        let (_t, a) = setup();
        for path in [".build/page.html", ".git/config", ".build/x/y.js"] {
            let d = write(&a, Phase::Build, path, None);
            assert!(!d.allowed, "{path}");
            assert!(d.reason.unwrap().contains("belongs to the builder"));
        }
    }

    #[test]
    fn bad_names_are_denied() {
        let (_t, a) = setup();
        for path in [
            "Index.html",
            "my file.js",
            "lib/.env",
            ".hidden",
            "caf\u{e9}.js",
            "a:b.js",
        ] {
            assert!(!write(&a, Phase::Build, path, None).allowed, "{path}");
        }
    }

    #[test]
    fn a_file_over_one_mebibyte_is_denied() {
        let (_t, a) = setup();
        assert!(write(&a, Phase::Build, "big.js", Some(MAX_FILE_BYTES)).allowed);
        assert!(!write(&a, Phase::Build, "big.js", Some(MAX_FILE_BYTES + 1)).allowed);
    }

    #[test]
    fn the_bundle_limits_count_existing_files() {
        let (_t, a) = setup();
        for i in 0..MAX_FILES {
            fs::write(a.root().join(format!("f{i}.js")), "x").unwrap();
        }
        let d = write(&a, Phase::Build, "one-more.js", Some(1));
        assert!(!d.allowed);
        assert!(d.reason.unwrap().contains("64 files"));
        // Replacing a file that exists adds none.
        assert!(write(&a, Phase::Build, "f0.js", Some(1)).allowed);
    }

    #[test]
    fn the_bundle_size_counts_existing_files() {
        let (_t, a) = setup();
        for i in 0..3 {
            fs::write(a.root().join(format!("b{i}.js")), vec![b'x'; 1024 * 1024]).unwrap();
        }
        assert!(write(&a, Phase::Build, "last.js", Some(1024 * 1024)).allowed);
        fs::write(a.root().join("b3.js"), vec![b'x'; 1024 * 1024]).unwrap();
        let d = write(&a, Phase::Build, "last.js", Some(1));
        assert!(!d.allowed);
        assert!(d.reason.unwrap().contains("bundle"));
    }

    #[test]
    fn builder_output_does_not_count() {
        let (_t, a) = setup();
        fs::create_dir_all(a.root().join(".build")).unwrap();
        fs::write(a.root().join(".build/page.html"), vec![b'x'; 900_000]).unwrap();
        assert!(write(&a, Phase::Build, "index.html", Some(MAX_FILE_BYTES)).allowed);
    }

    #[test]
    fn deleting_is_allowed_inside_only() {
        let (_t, a) = setup();
        let del = |p: &str| {
            a.decide(
                Phase::Build,
                &WriteRequest {
                    tool: "fileChange",
                    use_id: None,
                    path: Path::new(p),
                    new_size: None,
                    delete: true,
                },
            )
        };
        assert!(del("old.js").allowed);
        assert!(!del("../old.js").allowed);
        assert!(!del(".git/HEAD").allowed);
    }

    #[test]
    fn a_symlink_target_is_denied() {
        let (t, a) = setup();
        let outside = t.path().join("secret.txt");
        fs::write(&outside, "x").unwrap();
        std::os::unix::fs::symlink(&outside, a.root().join("link.js")).unwrap();
        let d = write(&a, Phase::Build, "link.js", Some(1));
        assert!(!d.allowed);
        assert!(d.reason.unwrap().contains("symbolic link"));
    }

    #[test]
    fn a_symlinked_directory_out_of_the_workspace_is_denied() {
        let (t, a) = setup();
        let outside = t.path().join("elsewhere");
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, a.root().join("lib")).unwrap();
        let d = write(&a, Phase::Build, "lib/x.js", Some(1));
        assert!(!d.allowed);
        assert!(d.reason.unwrap().contains("symbolic link"));
    }
}
