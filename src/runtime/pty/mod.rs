//! Detachable pty sessions.
//!
//! A coordinator runs under a small daemon (`graveyard pty-host`) that owns the
//! pty and outlives every terminal pane. A pane shows a session by running
//! `graveyard attach`, a viewport client that can be pointed at another session
//! or closed without touching the agent. This module is the registry both sides
//! share: session and viewport records, socket locations, and start and stop.

mod attach;
mod host;

pub use attach::run_attach;
pub use host::run_host;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::sessions::shell_quote;
use crate::{Result, files, invalid, native};

/// Client to host: `0x01 len:u16 bytes` carries keyboard input.
pub(crate) const FRAME_INPUT: u8 = 0x01;
/// Client to host: `0x02 cols:u16 rows:u16` reports the viewport size.
pub(crate) const FRAME_RESIZE: u8 = 0x02;
/// Stored in a viewport record to tell its client to exit.
const CLOSE_SENTINEL: &str = "CLOSE";
/// A viewport record is trusted this long before its client has registered.
const VIEWPORT_GRACE_SECS: i64 = 6;
/// `sun_path` holds 104 bytes on macOS; stay under it with room for the NUL.
const MAX_SOCKET_PATH: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PtyMeta {
    pub pty_id: String,
    pub host_pid: u32,
    pub child_pid: u32,
    /// `pid:birth` of the host. Empty in records written by older builds.
    #[serde(default)]
    pub host_key: String,
    /// `pid:birth` of the session leader inside the pty.
    #[serde(default)]
    pub child_key: String,
    /// Where the host listens. Older builds did not record it.
    #[serde(default)]
    pub socket: Option<PathBuf>,
    pub slave_tty: String,
    pub cwd: PathBuf,
    pub label: String,
    pub created_at: i64,
}

impl PtyMeta {
    pub fn host_alive(&self) -> bool {
        if self.host_key.is_empty() {
            native::brief(self.host_pid).is_ok_and(|host| host.name == "graveyard")
        } else {
            native::alive(&self.host_key)
        }
    }

    pub fn child_alive(&self) -> bool {
        if self.child_key.is_empty() {
            native::brief(self.child_pid).is_ok_and(|child| child.parent == self.host_pid)
        } else {
            native::alive(&self.child_key)
        }
    }

    pub fn socket_path(&self, state_dir: &Path) -> PathBuf {
        self.socket
            .clone()
            .unwrap_or_else(|| legacy_socket_path(state_dir, &self.pty_id))
    }

    fn live(&self, state_dir: &Path) -> bool {
        self.host_alive() && self.child_alive() && self.socket_path(state_dir).exists()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewportBinding {
    pub slot_id: String,
    pub pty_id: String,
    pub attach_pid: u32,
    /// `pid:birth` of the viewport client. Empty until it registers.
    #[serde(default)]
    pub attach_key: String,
    pub viewport_tty: String,
    pub updated_at: i64,
}

impl ViewportBinding {
    fn client_alive(&self) -> bool {
        if self.attach_key.is_empty() {
            self.attach_pid > 1
                && native::brief(self.attach_pid).is_ok_and(|client| client.name == "graveyard")
        } else {
            native::alive(&self.attach_key)
        }
    }
}

pub(crate) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn ptys_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("ptys")
}

fn viewports_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("viewports")
}

/// Session ids become file names, so only a canonical UUID is accepted.
pub(crate) fn valid_pty_id(pty_id: &str) -> Result<String> {
    Uuid::parse_str(pty_id.trim())
        .map(|id| id.to_string())
        .map_err(|_| invalid("session id must be a UUID"))
}

fn valid_slot_id(slot_id: &str) -> Result<&str> {
    if slot_id.is_empty()
        || slot_id.len() > 64
        || !slot_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(invalid("invalid viewport slot id"));
    }
    Ok(slot_id)
}

fn meta_path(state_dir: &Path, pty_id: &str) -> PathBuf {
    ptys_dir(state_dir).join(format!("{pty_id}.json"))
}

fn viewport_path(state_dir: &Path, slot_id: &str) -> PathBuf {
    viewports_dir(state_dir).join(format!("{slot_id}.json"))
}

/// How long a viewport waits for the host that replaces the one it lost.
const RESTART_WINDOW_SECS: i64 = 20;

fn restart_path(state_dir: &Path, pty_id: &str) -> PathBuf {
    ptys_dir(state_dir).join(format!("{pty_id}.restart"))
}

/// Says that this session's host is about to be replaced by a new one under
/// the same key. A viewport that sees its host end then waits for the new one
/// in its pane, instead of leaving it. The notice lapses by itself.
fn expect_restart(state_dir: &Path, pty_id: &str) -> Result<()> {
    files::private_dir(&ptys_dir(state_dir))?;
    files::atomic_write(
        &restart_path(state_dir, pty_id),
        unix_now().to_string().as_bytes(),
    )
}

/// True while a replacement host is still expected for this session.
pub(crate) fn restart_expected(state_dir: &Path, pty_id: &str) -> bool {
    files::read(&restart_path(state_dir, pty_id), 32)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|text| text.trim().parse::<i64>().ok())
        .is_some_and(|announced| unix_now().saturating_sub(announced) < RESTART_WINDOW_SECS)
}

/// The replacement host is running, or will not come. Call it after
/// [`stop_for_replacement`], whichever way the replacement went.
pub fn restart_settled(state_dir: &Path, pty_id: &str) {
    if let Ok(pty_id) = valid_pty_id(pty_id) {
        let _ = fs::remove_file(restart_path(state_dir, &pty_id));
    }
}

fn fnv(parts: &[&[u8]]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for byte in *part {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash ^= 0xff;
    }
    hash
}

/// Where builds before the private socket directory put a session's socket.
fn legacy_socket_path(state_dir: &Path, pty_id: &str) -> PathBuf {
    let direct = ptys_dir(state_dir).join(format!("{pty_id}.sock"));
    if direct.to_string_lossy().len() < 96 {
        return direct;
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in state_dir.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash ^= 0xff;
    for byte in pty_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    PathBuf::from(format!("/tmp/gb-{hash:016x}.sock"))
}

/// A directory only this account can enter, under the per-user temporary root.
fn socket_dir() -> Result<PathBuf> {
    // SAFETY: geteuid has no arguments or side effects.
    let uid = unsafe { libc::geteuid() };
    let dir = std::env::temp_dir().join(format!("gy-{uid}"));
    files::private_dir(&dir)?;
    let meta = fs::symlink_metadata(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if !meta.file_type().is_dir() || meta.uid() != uid {
            return Err(invalid(format!(
                "{} is not a directory owned by this account",
                dir.display()
            )));
        }
        if meta.permissions().mode() & 0o077 != 0 {
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(dir)
}

/// The socket path for the session this process is about to host. It names the
/// state directory, so two state directories never share a socket, and this
/// process, so a host that replaces another never shares a path with it.
pub(crate) fn new_socket_path(state_dir: &Path, pty_id: &str) -> Result<PathBuf> {
    let name = fnv(&[state_dir.to_string_lossy().as_bytes(), pty_id.as_bytes()]);
    let path = socket_dir()?.join(format!("{name:016x}-{}.sock", std::process::id()));
    if path.to_string_lossy().len() > MAX_SOCKET_PATH {
        return Err(invalid(format!(
            "socket path is too long ({}); set TMPDIR to a shorter directory",
            path.display()
        )));
    }
    Ok(path)
}

fn read_meta(state_dir: &Path, pty_id: &str) -> Option<PtyMeta> {
    let bytes = files::read(&meta_path(state_dir, pty_id), 65_536).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(crate) fn write_meta(state_dir: &Path, meta: &PtyMeta) -> Result<()> {
    files::write_cache(
        &meta_path(state_dir, &meta.pty_id),
        &serde_json::to_vec(meta)?,
    )?;
    Ok(())
}

/// Removes a finished session's record and socket. A resumed session reuses
/// the id, so the record is removed only while it still names this host.
pub(crate) fn remove_session_files(state_dir: &Path, meta: &PtyMeta) {
    let Ok(pty_id) = valid_pty_id(&meta.pty_id) else {
        return;
    };
    let superseded = read_meta(state_dir, &pty_id).is_some_and(|current| {
        current.host_pid != meta.host_pid || current.host_key != meta.host_key
    });
    if !superseded {
        let _ = fs::remove_file(meta_path(state_dir, &pty_id));
    }
    // A socket path read from a record is removed only where sockets are kept.
    let socket = meta.socket_path(state_dir);
    let ours = match &meta.socket {
        None => true,
        Some(path) => {
            path.extension().and_then(|e| e.to_str()) == Some("sock")
                && socket_dir().is_ok_and(|dir| path.parent() == Some(dir.as_path()))
        }
    };
    if ours {
        let _ = fs::remove_file(socket);
    }
}

/// Refreshes the times of a session's socket and of the directory that holds it.
pub(crate) fn keep_socket(path: &Path) {
    use std::os::unix::ffi::OsStrExt;
    for target in [Some(path), path.parent()].into_iter().flatten() {
        if let Ok(name) = std::ffi::CString::new(target.as_os_str().as_bytes()) {
            // SAFETY: name is a valid NUL-terminated path, and a null times
            // pointer asks for the current time.
            unsafe { libc::utimes(name.as_ptr(), std::ptr::null()) };
        }
    }
}

/// The running session with this id, if any.
pub fn live_pty(state_dir: &Path, pty_id: &str) -> Option<PtyMeta> {
    let pty_id = valid_pty_id(pty_id).ok()?;
    read_meta(state_dir, &pty_id).filter(|meta| meta.live(state_dir))
}

/// Every running session, oldest first. Records of dead sessions are removed.
pub fn list_live_ptys(state_dir: &Path) -> Vec<PtyMeta> {
    let Ok(entries) = fs::read_dir(ptys_dir(state_dir)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        // The file name is the id. A record that says otherwise is not one this
        // program wrote, and nothing is done on its word.
        let Some(id) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(|stem| valid_pty_id(stem).ok())
        else {
            continue;
        };
        let Some(meta) = files::read(&path, 65_536)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<PtyMeta>(&bytes).ok())
            .filter(|meta| meta.pty_id == id)
        else {
            continue;
        };
        if meta.live(state_dir) {
            out.push(meta);
        } else if !meta.host_alive() {
            // The host is gone, so nothing else will clean these up.
            remove_session_files(state_dir, &meta);
        }
    }
    out.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.pty_id.cmp(&b.pty_id))
    });
    out
}

/// Viewports whose client is running or was reserved moments ago.
pub fn list_live_viewports(state_dir: &Path) -> Vec<ViewportBinding> {
    let Ok(entries) = fs::read_dir(viewports_dir(state_dir)) else {
        return Vec::new();
    };
    let now = unix_now();
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(slot) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .filter(|stem| valid_slot_id(stem).is_ok())
        else {
            continue;
        };
        let Some(viewport) = files::read(&path, 65_536)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<ViewportBinding>(&bytes).ok())
            .filter(|viewport| viewport.slot_id == slot)
        else {
            continue;
        };
        let recent = (now - viewport.updated_at).abs() <= VIEWPORT_GRACE_SECS;
        let alive = viewport.client_alive();
        if viewport.pty_id != CLOSE_SENTINEL && (alive || recent) {
            out.push(viewport);
        } else if !alive && !recent {
            let _ = fs::remove_file(&path);
        }
    }
    out.sort_by(|a, b| a.slot_id.cmp(&b.slot_id));
    out
}

/// True when a running viewport client shows `pty_id`. A slot that is only
/// reserved, for a pane whose client has not started, does not count.
pub fn is_shown(state_dir: &Path, pty_id: &str) -> bool {
    list_live_viewports(state_dir)
        .iter()
        .any(|viewport| viewport.pty_id.eq_ignore_ascii_case(pty_id) && viewport.client_alive())
}

fn read_viewport(state_dir: &Path, slot_id: &str) -> Option<ViewportBinding> {
    let bytes = files::read(&viewport_path(state_dir, slot_id), 65_536).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// What a viewport client should do next, read from its record.
pub(crate) enum ViewportTarget {
    Show(String),
    Close,
}

pub(crate) fn viewport_target(state_dir: &Path, slot_id: &str) -> Option<ViewportTarget> {
    let viewport = read_viewport(state_dir, slot_id)?;
    Some(if viewport.pty_id == CLOSE_SENTINEL {
        ViewportTarget::Close
    } else {
        ViewportTarget::Show(viewport.pty_id)
    })
}

/// Writes a viewport record and wakes its client so the change shows at once.
pub(crate) fn write_viewport(state_dir: &Path, binding: &ViewportBinding) -> Result<()> {
    valid_slot_id(&binding.slot_id)?;
    files::write_cache(
        &viewport_path(state_dir, &binding.slot_id),
        &serde_json::to_vec(binding)?,
    )?;
    if !binding.attach_key.is_empty()
        && native::key_pid(&binding.attach_key) != Some(std::process::id())
    {
        // The client's handler only interrupts its poll; the default action is to ignore.
        native::signal(&binding.attach_key, libc::SIGWINCH);
    }
    Ok(())
}

pub(crate) fn remove_viewport(state_dir: &Path, slot_id: &str) {
    let _ = fs::remove_file(viewport_path(state_dir, slot_id));
}

fn retarget(state_dir: &Path, slot_id: &str, target: &str) -> Result<()> {
    let existing = read_viewport(state_dir, slot_id);
    write_viewport(
        state_dir,
        &ViewportBinding {
            slot_id: slot_id.to_owned(),
            pty_id: target.to_owned(),
            attach_pid: existing.as_ref().map_or(0, |e| e.attach_pid),
            attach_key: existing
                .as_ref()
                .map(|e| e.attach_key.clone())
                .unwrap_or_default(),
            viewport_tty: existing.map(|e| e.viewport_tty).unwrap_or_default(),
            updated_at: unix_now(),
        },
    )
}

/// Points an open viewport at another session. The session it showed keeps running.
pub fn reassign_viewport(state_dir: &Path, slot_id: &str, pty_id: &str) -> Result<()> {
    retarget(state_dir, slot_id, &valid_pty_id(pty_id)?)
}

/// Tells one viewport client to exit. Its session keeps running.
pub fn close_viewport(state_dir: &Path, slot_id: &str) -> Result<()> {
    retarget(state_dir, slot_id, CLOSE_SENTINEL)
}

/// Exchanges the sessions two open viewports show.
pub fn swap_viewports(state_dir: &Path, slot_a: &str, slot_b: &str) -> Result<()> {
    if slot_a == slot_b {
        return Ok(());
    }
    let a = read_viewport(state_dir, slot_a).ok_or_else(|| invalid("viewport is not open"))?;
    let b = read_viewport(state_dir, slot_b).ok_or_else(|| invalid("viewport is not open"))?;
    retarget(state_dir, slot_a, &b.pty_id)?;
    retarget(state_dir, slot_b, &a.pty_id)
}

/// Closes every viewport. Sessions keep running. Returns how many were told to close.
pub fn close_all_viewports(state_dir: &Path) -> Result<usize> {
    let mut closed = 0;
    for viewport in list_live_viewports(state_dir) {
        close_viewport(state_dir, &viewport.slot_id)?;
        closed += 1;
    }
    Ok(closed)
}

/// Closes the viewports showing `pty_id`. The session keeps running.
pub fn detach_pty(state_dir: &Path, pty_id: &str) -> Result<usize> {
    let mut closed = 0;
    for viewport in list_live_viewports(state_dir) {
        if viewport.pty_id.eq_ignore_ascii_case(pty_id) {
            close_viewport(state_dir, &viewport.slot_id)?;
            closed += 1;
        }
    }
    Ok(closed)
}

/// Reserves a viewport slot for a pane that is about to start its client.
pub fn reserve_viewport(state_dir: &Path, slot_id: &str, pty_id: &str) -> Result<()> {
    write_viewport(
        state_dir,
        &ViewportBinding {
            slot_id: slot_id.to_owned(),
            pty_id: valid_pty_id(pty_id)?,
            attach_pid: 0,
            attach_key: String::new(),
            viewport_tty: String::new(),
            updated_at: unix_now(),
        },
    )
}

/// The command a terminal pane runs to show a session.
pub fn attach_command(exe: &Path, state_dir: &Path, pty_id: &str, slot_id: &str) -> String {
    format!(
        "{} --state-dir {} attach --pty {} --slot {}",
        shell_quote(&exe.to_string_lossy()),
        shell_quote(&state_dir.to_string_lossy()),
        shell_quote(pty_id),
        shell_quote(slot_id),
    )
}

/// Starts a host for `pty_id` and returns once it is listening.
///
/// The launcher process this spawns forks the daemon, waits for it to report
/// ready, and exits, so there is nothing left to reap and a failed start comes
/// back as the daemon's own error text.
pub fn spawn_host(
    exe: &Path,
    state_dir: &Path,
    pty_id: &str,
    cwd: &Path,
    label: &str,
    command: Option<&str>,
) -> Result<PtyMeta> {
    let pty_id = valid_pty_id(pty_id)?;
    if let Some(existing) = live_pty(state_dir, &pty_id) {
        return Ok(existing);
    }
    let exe = exe
        .to_str()
        .ok_or_else(|| invalid("executable path is not valid UTF-8"))?;
    let state = state_dir
        .to_str()
        .ok_or_else(|| invalid("state directory is not valid UTF-8"))?;
    let cwd = cwd
        .to_str()
        .ok_or_else(|| invalid("working directory is not valid UTF-8"))?;
    // The label is a directory name, which may begin with a dash.
    let label = format!("--label={label}");
    let mut args = vec![
        "--state-dir",
        state,
        "pty-host",
        "--id",
        &pty_id,
        "--cwd",
        cwd,
        &label,
    ];
    if let Some(command) = command.filter(|text| !text.trim().is_empty()) {
        args.push("--");
        args.push(command);
    }
    crate::process::output(exe, &args, Duration::from_secs(10))
        .map_err(|error| invalid(format!("could not start the session host: {error}")))?;
    live_pty(state_dir, &pty_id)
        .ok_or_else(|| invalid("the session host started and exited before it could be used"))
}

/// What stopping a session actually did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stopped {
    pub was_running: bool,
    pub signalled_child: bool,
    pub signalled_host: bool,
    pub exited: bool,
}

/// Why a session is being stopped. It decides what is left behind.
#[derive(Clone, Copy)]
enum Leaving {
    /// For good: its viewports leave their panes and everything it started ends.
    ForGood,
    /// To make room for a new host under the same key: its viewports wait for
    /// that host, and one process is spared with everything under it.
    ForReplacement { spare: Option<u32> },
}

/// Stops a session and everything it started. Every signal goes to a process
/// verified by pid and birth time, or, for records from older builds, by parent
/// link and command name.
pub fn kill_pty(state_dir: &Path, pty_id: &str) -> Result<Stopped> {
    stop(state_dir, pty_id, Leaving::ForGood)
}

/// Stops a session's host and agent so that a new host can take its place
/// under the same key.
///
/// Its viewports are not told to leave: they wait in their panes for the new
/// host, until [`restart_settled`] says it is running or will not come. The
/// process `spare`, and everything under it, keeps running. That is how the
/// acpee daemon and its subagents outlive the agent that started them: the
/// daemon is a child of that agent's own acpee connection, and the ordinary
/// stop would end it too.
pub fn stop_for_replacement(state_dir: &Path, pty_id: &str, spare: Option<u32>) -> Result<Stopped> {
    stop(state_dir, pty_id, Leaving::ForReplacement { spare })
}

fn stop(state_dir: &Path, pty_id: &str, leaving: Leaving) -> Result<Stopped> {
    let pty_id = valid_pty_id(pty_id)?;
    let spare = match leaving {
        Leaving::ForGood => {
            detach_pty(state_dir, &pty_id)?;
            None
        }
        Leaving::ForReplacement { spare } => {
            expect_restart(state_dir, &pty_id)?;
            spare
        }
    };
    let Some(meta) = read_meta(state_dir, &pty_id) else {
        return Ok(Stopped::default());
    };
    let mut stopped = Stopped {
        was_running: meta.host_alive() || meta.child_alive(),
        ..Stopped::default()
    };
    let (child_key, host_key) = verified_keys(&meta);
    // Named while the tree is intact: once the first process is gone its
    // descendants can no longer be told apart from anything else.
    let tree = child_key
        .as_deref()
        .map(|child| session_tree(child, spare))
        .unwrap_or_default();
    // The host is told first, so it never takes the stop for the session's own end.
    if let Some(host) = &host_key {
        stopped.signalled_host = native::signal(host, libc::SIGTERM);
    }
    if let Some(child) = &child_key {
        stopped.signalled_child = native::signal_group(child, libc::SIGHUP);
        stopped.signalled_child |= native::signal(child, libc::SIGTERM);
    }
    // An interactive shell gives each job its own process group, so the hangup
    // above reaches the shell alone. The rest are told one by one.
    for key in &tree {
        native::signal(key, libc::SIGHUP);
    }
    let gone = |key: &Option<String>| key.as_ref().is_none_or(|key| !native::alive(key));
    let all_gone =
        || gone(&child_key) && gone(&host_key) && !tree.iter().any(|key| native::alive(key));
    let wait = |limit: Duration| {
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline && !all_gone() {
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait(Duration::from_millis(2500));
    if !all_gone() {
        // Whatever ignored the hangup is ended, so closing leaves nothing running
        // that no record names any more.
        for key in tree.iter().chain(child_key.iter()).chain(host_key.iter()) {
            native::signal(key, libc::SIGKILL);
        }
        wait(Duration::from_millis(500));
    }
    stopped.exited = all_gone();
    if gone(&host_key) {
        remove_session_files(state_dir, &meta);
    }
    Ok(stopped)
}

/// Every process below the session's first one, as `pid:birth` keys. The
/// process `spare`, and whatever is below it, is left out.
fn session_tree(child_key: &str, spare: Option<u32>) -> Vec<String> {
    let (Some(root), Ok(table)) = (native::key_pid(child_key), native::process_table()) else {
        return Vec::new();
    };
    if !native::alive(child_key) {
        return Vec::new();
    }
    let own = std::process::id();
    let mut keys = Vec::new();
    let mut level = vec![root];
    for _ in 0..32 {
        let mut next = Vec::new();
        for pid in &level {
            for child in table.children.get(pid).into_iter().flatten() {
                if *child != own
                    && Some(*child) != spare
                    && let Ok(info) = native::brief(*child)
                {
                    keys.push(info.key());
                    next.push(*child);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        level = next;
    }
    keys
}

/// Process keys that are safe to signal for this record.
fn verified_keys(meta: &PtyMeta) -> (Option<String>, Option<String>) {
    if !meta.host_key.is_empty() || !meta.child_key.is_empty() {
        let live = |key: &String| (!key.is_empty() && native::alive(key)).then(|| key.clone());
        return (live(&meta.child_key), live(&meta.host_key));
    }
    // Older records carry bare pids. Trust them only while the pair still looks
    // like a host and the child it spawned.
    let host = native::brief(meta.host_pid)
        .ok()
        .filter(|host| host.name == "graveyard");
    let child = native::brief(meta.child_pid)
        .ok()
        .filter(|child| host.is_some() && child.parent == meta.host_pid);
    (child.map(|c| c.key()), host.map(|h| h.key()))
}

/// Removes sockets in the private socket directory that no live session owns.
pub fn sweep_sockets(state_dir: &Path) {
    let Ok(dir) = socket_dir() else {
        return;
    };
    let owned: Vec<PathBuf> = list_live_ptys(state_dir)
        .iter()
        .map(|meta| meta.socket_path(state_dir))
        .collect();
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("sock") || owned.contains(&path) {
            continue;
        }
        // A socket nobody listens on refuses connections; only those are removed,
        // so another state directory's live session is never touched.
        if std::os::unix::net::UnixStream::connect(&path).is_err() {
            let _ = fs::remove_file(&path);
        }
    }
}
