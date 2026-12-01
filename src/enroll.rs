//! Sessions Graveyard launched.
//!
//! Hooks, the watcher, resume, and the sidebar consult this set. A key without a
//! mark is left alone. Saved rows for it stay on disk.

use crate::{FaultKind, Result, fault, files, invalid};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// The error for a hook or command that targeted a session Graveyard did not launch.
pub fn unmanaged() -> crate::Error {
    fault(FaultKind::Unmanaged, "not a Graveyard session")
}

fn directory(state: &Path) -> PathBuf {
    state.join("enrolled")
}

fn file_name(key: &str) -> Option<String> {
    Some(Uuid::parse_str(key.trim()).ok()?.to_string())
}

/// Records that Graveyard launched the agent for this session. Idempotent.
pub fn enroll(state: &Path, key: &str) -> Result<()> {
    let name = file_name(key).ok_or_else(|| invalid("enrollment requires a session UUID"))?;
    let folder = directory(state);
    files::private_dir(&folder)?;
    let path = folder.join(name);
    if path
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_symlink())
    {
        return Err(invalid("refusing to replace enrollment symlink"));
    }
    if path.is_file() {
        return Ok(());
    }
    files::atomic_write(&path, b"")
}

pub fn is_enrolled(state: &Path, key: &str) -> bool {
    let Some(name) = file_name(key) else {
        return false;
    };
    directory(state)
        .join(name)
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_file())
}

/// Removes the mark when a session is closed for good.
pub fn forget(state: &Path, key: &str) {
    if let Some(name) = file_name(key) {
        let _ = fs::remove_file(directory(state).join(name));
    }
}

/// Every enrolled key, sorted.
pub fn list(state: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(directory(state)) else {
        return Vec::new();
    };
    let mut keys: Vec<String> = entries
        .flatten()
        .filter_map(|entry| file_name(&entry.file_name().to_string_lossy()))
        .collect();
    keys.sort();
    keys
}
