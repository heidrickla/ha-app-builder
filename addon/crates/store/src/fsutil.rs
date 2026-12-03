//! Atomic writes and line logs. A file is written beside its target and renamed
//! over it, so a crash leaves the old or the new content and never a torn file.
//! The store lives under `/data/builder`, which only root can reach, so these are
//! path-based (`rootfs::local`).

use std::io::Write;
use std::path::Path;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::Result;

pub(crate) fn create_private_dir(path: &Path) -> Result<()> {
    rootfs::local::create_dir_all_mode(path, 0o700)?;
    Ok(())
}

/// Writes `bytes` to `path` through a temporary file in the same directory.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| -> std::io::Result<()> {
        let mut file = rootfs::local::create(&tmp, 0o600)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        rootfs::local::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = rootfs::local::remove_file(&tmp);
    }
    Ok(result?)
}

pub(crate) fn write_json_atomic(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    write_atomic(path, &bytes)
}

/// Reads a JSON file; a missing file gives the default value.
pub(crate) fn read_json_or_default<T: DeserializeOwned + Default>(path: &Path) -> Result<T> {
    match rootfs::local::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error.into()),
    }
}

/// Appends one JSON line with a single write, so concurrent appends do not interleave.
pub(crate) fn append_json_line(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    let mut file = rootfs::local::open_append(path, 0o600)?;
    file.write_all(&line)?;
    Ok(())
}

/// Reads a JSON-lines file; a missing file is empty and a line that fails to parse is skipped.
pub(crate) fn read_json_lines<T: DeserializeOwned>(path: &Path) -> Result<Vec<T>> {
    let text = match rootfs::local::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    Ok(text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect())
}
