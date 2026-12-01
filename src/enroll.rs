//! Terminals whose agent Graveyard launched.
//!
//! Hooks, the watcher, restore, and the fleet consult this set. A terminal
//! without a mark is left alone. Saved rows stay on disk.

use crate::{Result, files, invalid};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// A hook or restore targeted a terminal Graveyard did not launch.
#[derive(Debug)]
pub struct Unmanaged;

impl std::fmt::Display for Unmanaged {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("not a Graveyard session")
    }
}

impl std::error::Error for Unmanaged {}

pub fn unmanaged() -> crate::Error {
    Box::new(Unmanaged)
}

pub fn is_unmanaged(error: &crate::Error) -> bool {
    error.downcast_ref::<Unmanaged>().is_some()
}

fn directory(state: &Path) -> PathBuf {
    state.join("enrolled")
}

fn file_name(key: &str) -> Option<String> {
    Some(Uuid::parse_str(key.trim()).ok()?.to_string())
}

fn make_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    Ok(())
}

/// Records that Graveyard launched the agent for this terminal. Idempotent.
pub fn enroll(state: &Path, terminal_key: &str) -> Result<()> {
    let name =
        file_name(terminal_key).ok_or_else(|| invalid("enrollment requires a terminal UUID"))?;
    let folder = directory(state);
    make_dir(&folder)?;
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

pub fn is_enrolled(state: &Path, terminal_key: &str) -> bool {
    let Some(name) = file_name(terminal_key) else {
        return false;
    };
    directory(state)
        .join(name)
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_file())
}
