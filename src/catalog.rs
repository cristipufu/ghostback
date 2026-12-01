//! Published Ghostty tty index, process tree, and per-terminal ready markers.
//! The watcher is the steady-state writer. A prompt refresh of a missing catalog
//! publishes that catalog together with the process tree. Hooks and the fleet UI only read.
use crate::{Result, files};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use uuid::Uuid;

/// One Ghostty surface as published by the watcher. Apple Events stay in `macos`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Terminal {
    pub terminal_key: Uuid,
    pub window_id: String,
    pub tab_id: String,
    pub tab_index: u32,
    pub cwd: PathBuf,
    pub tty: String,
    pub pid: u32,
    #[serde(default)]
    pub window_title: String,
    #[serde(default)]
    pub tab_title: String,
    #[serde(default)]
    pub tab_selected: bool,
    #[serde(default)]
    pub terminal_title: String,
    #[serde(default)]
    pub focused: bool,
}

fn root(state: &Path) -> PathBuf {
    state.join("catalog")
}

fn tty_dir(state: &Path) -> PathBuf {
    root(state).join("by-tty")
}

fn ready_dir(state: &Path) -> PathBuf {
    root(state).join("ready")
}

fn snapshot_path(state: &Path) -> PathBuf {
    root(state).join("terminals.json")
}

fn rescan_path(state: &Path) -> PathBuf {
    root(state).join("rescan")
}

fn processes_path(state: &Path) -> PathBuf {
    root(state).join("processes.json")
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

/// File name for a controlling tty. Accepts `ttys005` and `/dev/ttys005`.
pub fn tty_file_name(tty: &str) -> Option<String> {
    let name = Path::new(tty.trim()).file_name()?.to_str()?;
    if name.is_empty() || name.len() > 64 || !name.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        return None;
    }
    Some(name.to_owned())
}

pub fn publish(state: &Path, terminals: &[Terminal]) -> Result<()> {
    make_dir(&root(state))?;
    files::atomic_write(&snapshot_path(state), &serde_json::to_vec(terminals)?)?;
    let folder = tty_dir(state);
    make_dir(&folder)?;
    let mut keep = HashSet::new();
    for terminal in terminals {
        let Some(name) = tty_file_name(&terminal.tty) else {
            continue;
        };
        files::atomic_write(
            &folder.join(&name),
            terminal.terminal_key.to_string().as_bytes(),
        )?;
        keep.insert(name);
    }
    if let Ok(entries) = fs::read_dir(&folder) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !keep.contains(&name) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    Ok(())
}

pub fn lookup(state: &Path, tty: &str) -> Option<String> {
    let name = tty_file_name(tty)?;
    let bytes = files::read(&tty_dir(state).join(name), 80).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let text = text.trim();
    Uuid::parse_str(text).ok()?;
    Some(text.to_owned())
}

/// `None` when the watcher has not published yet. An empty vec means Ghostty reported no surfaces.
pub fn load(state: &Path) -> Option<Vec<Terminal>> {
    let bytes = files::read(&snapshot_path(state), files::MAX_JSON).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn published_at(state: &Path) -> Option<SystemTime> {
    fs::metadata(snapshot_path(state)).ok()?.modified().ok()
}

pub fn sync_ready(state: &Path, keys: &[String]) -> Result<()> {
    let folder = ready_dir(state);
    make_dir(&folder)?;
    let mut keep = HashSet::new();
    for key in keys {
        let Ok(id) = Uuid::parse_str(key) else {
            continue;
        };
        let name = id.to_string();
        let path = folder.join(&name);
        if !path.is_file() {
            files::atomic_write(&path, b"")?;
        }
        keep.insert(name);
    }
    if let Ok(entries) = fs::read_dir(&folder) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !keep.contains(&name) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    Ok(())
}

pub fn publish_processes(state: &Path, children: &HashMap<u32, Vec<u32>>) -> Result<()> {
    make_dir(&root(state))?;
    files::atomic_write(&processes_path(state), &serde_json::to_vec(children)?)
}

pub fn load_processes(state: &Path) -> HashMap<u32, Vec<u32>> {
    files::read(&processes_path(state), files::MAX_JSON)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Removes the published snapshot and process tree. Ready markers are lifecycle state and stay.
pub fn clear(state: &Path) -> Result<()> {
    let _ = fs::remove_file(snapshot_path(state));
    let _ = fs::remove_file(processes_path(state));
    if let Ok(entries) = fs::read_dir(tty_dir(state)) {
        for entry in entries.flatten() {
            let _ = fs::remove_file(entry.path());
        }
    }
    Ok(())
}

pub fn request_rescan(state: &Path) -> Result<()> {
    make_dir(&root(state))?;
    files::atomic_write(&rescan_path(state), b"1")
}

pub fn take_rescan(state: &Path) -> bool {
    let path = rescan_path(state);
    if path.is_file() {
        let _ = fs::remove_file(path);
        true
    } else {
        false
    }
}
