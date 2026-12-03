//! Test support, included by `#[path]` into the test crates that read repository fixtures.
//!
//! The builder reads a bundle through a directory descriptor and refuses a directory that a
//! lower user can write anywhere on its path, which a checkout under `/mnt/d`, a user's clone or
//! the runner's workspace can be. A test that reads fixtures as root copies them first into a
//! directory of its own that is closed to everyone else, as `harness::browser::private_copy`
//! does for the launcher, and reads the copy.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

fn copy_closed(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    fs::set_permissions(to, fs::Permissions::from_mode(0o700))?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_closed(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
            fs::set_permissions(&target, fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(())
}

/// `Bundle::read_dir` of a copy of `dir` made in a closed temporary directory.
pub fn read_bundle(dir: &Path) -> io::Result<checks::Bundle> {
    let staged = tempfile::tempdir()?;
    fs::set_permissions(staged.path(), fs::Permissions::from_mode(0o700))?;
    let copy = staged.path().join("bundle");
    copy_closed(dir, &copy)?;
    checks::Bundle::read_dir(&copy)
}
