//! File system helpers: the agent's directories and their owners, and the free space on
//! `/data`. Ownership changes need the builder to run as root. Everything root does inside a
//! directory a lower user can write goes through a `rootfs::Tree`, never a path.

use std::io;
use std::path::Path;

use rootfs::{Tree, WriteOpts};

use crate::config::{AGENT_ID, Config};

/// Lets the agent's group read a file the builder wrote (the run's `mcp.json`). The file is
/// in a directory the agent cannot write, but it is changed through the open directory all
/// the same.
///
/// # Errors
/// The owner cannot be changed.
pub fn share_with_agent(path: &Path) -> io::Result<()> {
    if !rootfs::is_root() {
        return Ok(());
    }
    let (dir, name) = split(path)?;
    Tree::open(dir)?.chown(Path::new(name), 0, AGENT_ID)
}

/// Writes `bytes` as the file `path` for the agent to read: mode 0640, root's, the agent's
/// group when the builder is root.
///
/// # Errors
/// The file cannot be written.
pub fn write_for_agent(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let (dir, name) = split(path)?;
    Tree::open(dir)?.write(Path::new(name), bytes, WriteOpts::new(0o640))?;
    share_with_agent(path)
}

fn split(path: &Path) -> io::Result<(&Path, &str)> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::other("the path has no file name"))?;
    Ok((path.parent().unwrap_or_else(|| Path::new(".")), name))
}

/// Creates the directory that holds Chromium's run directories: root's, with search but no
/// listing or writing for the browser's user, so uid 1002 can add or replace nothing in it
/// (architecture section 2, `/data` layout). Each run directory is made inside it by the harness.
///
/// # Errors
/// The directory cannot be created or changed.
pub fn prepare_chromium_dir(cfg: &Config) -> io::Result<()> {
    let dir = cfg.chromium_dir();
    rootfs::local::create_dir_all(&dir)?;
    rootfs::local::set_mode(&dir, 0o711)?;
    if cfg.run_as.is_some() {
        rootfs::local::chown(&dir, 0, 0)?;
    }
    Ok(())
}

/// Creates the agent's home and sign-in directories (architecture section 2, `/data` layout):
/// `/data/agent` is root's, and each directory in it is made root-owned and closed first. The
/// agent's directories are given to it last; the Codex home never is, it is root's with the
/// agent's group; the run directory is root's with the group read-only.
///
/// # Errors
/// A directory cannot be created or changed.
pub fn prepare_agent_dirs(cfg: &Config) -> io::Result<()> {
    let top = cfg.agent_dir();
    rootfs::local::create_dir_all_mode(&top, 0o755)?;
    let top = Tree::open(&top)?;
    for name in AGENT_DIRS {
        top.create_dir_all(Path::new(name), 0o700)?;
    }
    // Codex's config.toml can start programs, so the agent user may read it but not write it.
    agents::protect_codex_home(&top.open_dir(Path::new("codex"))?, cfg.run_as)?;
    for name in ["home", "claude"] {
        let dir = top.open_dir(Path::new(name))?;
        dir.set_mode_self(0o700)?;
        if cfg.run_as.is_some() {
            dir.chown_self(AGENT_ID, AGENT_ID)?;
        }
    }
    // The run directory is written by the builder and read by the agent.
    let run = top.open_dir(Path::new("run"))?;
    if cfg.run_as.is_some() {
        run.set_mode_self(0o750)?;
        run.chown_self(0, AGENT_ID)?;
    } else {
        run.set_mode_self(0o700)?;
    }
    Ok(())
}

const AGENT_DIRS: [&str; 4] = ["home", "claude", "codex", "run"];

/// Free space on the file system holding `path`, in bytes; `None` when it cannot be asked.
pub async fn free_bytes(path: &Path) -> Option<u64> {
    let path = path.to_owned();
    rootfs::blocking::run(move || rootfs::local::free_bytes(path).ok())
        .await
        .ok()
        .flatten()
}

/// Whether Chromium can be found without checking the disk on an async task.
pub async fn has_chromium() -> bool {
    matches!(
        rootfs::blocking::run(|| harness::browser::find_chromium(None)).await,
        Ok(Some(_))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_free_space_of_a_file_system_is_its_available_blocks() {
        let free = free_bytes(Path::new("/")).await.expect("statvfs of /");
        let fs = rustix::fs::statvfs("/").expect("statvfs");
        assert_eq!(free % fs.f_frsize, 0, "bytes, in whole blocks");
        assert!(free <= fs.f_blocks * fs.f_frsize);
        assert_eq!(free_bytes(Path::new("/no/such/path")).await, None);
    }
}
