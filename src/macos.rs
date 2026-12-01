use crate::applescript::{
    APPLY_GRID_SCRIPT, CLOSE_TERMINAL_SCRIPT, FOCUS_FROM_SIDEBAR_SCRIPT, FOCUS_SCRIPT,
    SPAWN_FROM_SIDEBAR_SCRIPT, SPAWN_SCRIPT, TITLE_SCRIPT,
};
use crate::{Error, FaultKind, Result, fault, invalid, process};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use uuid::Uuid;

static EFFECT_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);
static PACE_SPAWN: Mutex<Option<Instant>> = Mutex::new(None);
static PACE_FOCUS: Mutex<Option<Instant>> = Mutex::new(None);

pub fn set_effect_directory(path: PathBuf) {
    if let Ok(mut slot) = EFFECT_DIR.lock() {
        *slot = Some(path);
    }
}

/// Title written on the Graveyard pane. The app is the coordinator.
pub const SIDEBAR_PANE_TITLE: &str = "◈ GRAVEYARD";

pub fn is_sidebar_pane_title(title: &str) -> bool {
    title == SIDEBAR_PANE_TITLE
}

pub use crate::catalog::Terminal;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnDisposition {
    SplitRight,
    SidebarRight,
    SplitDown,
    SplitLeft,
    NewTab,
    NewWindow,
}

impl SpawnDisposition {
    pub fn as_mode(self) -> &'static str {
        match self {
            Self::SplitRight => "right",
            Self::SidebarRight => "sidebar_right",
            Self::SplitDown => "down",
            Self::SplitLeft => "left",
            Self::NewTab => "tab",
            Self::NewWindow => "window",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::SplitRight | Self::SidebarRight => "Split Right",
            Self::SplitDown => "Split Down",
            Self::SplitLeft => "Sidebar Left",
            Self::NewTab => "New Tab",
            Self::NewWindow => "New Window",
        }
    }
}

pub fn parse_inventory(input: &str) -> Result<Vec<Terminal>> {
    let mut rows: Vec<Terminal> = serde_json::from_str(input)?;
    let mut seen = HashSet::new();
    for row in &mut rows {
        if !seen.insert(row.terminal_key) {
            return Err(invalid("duplicate native terminal UUID in inventory"));
        }
        if row.tty.chars().any(char::is_control)
            || (!row.tty.is_empty() && !row.tty.starts_with("/dev/"))
        {
            return Err(invalid("invalid terminal TTY"));
        }
        row.window_title.retain(|c| !c.is_control());
        row.tab_title.retain(|c| !c.is_control());
        row.terminal_title.retain(|c| !c.is_control());
    }
    Ok(rows)
}

pub fn inventory() -> Result<Vec<Terminal>> {
    inventory_within(Duration::from_secs(15))
}

/// Starts Ghostty in the background when it is not already running.
///
/// Ghostty then restores the windows it saved. Shell hooks resume only the
/// agents Graveyard launched. This does not send input into open terminals.
/// Returns whether this call started Ghostty.
pub fn open_if_needed() -> Result<bool> {
    if !cfg!(target_os = "macos") {
        return Ok(false);
    }
    if process::output("/usr/bin/pgrep", &["-x", "ghostty"], Duration::from_secs(2)).is_ok() {
        return Ok(false);
    }
    process::output(
        "/usr/bin/open",
        &["-g", "-a", "Ghostty"],
        Duration::from_secs(15),
    )?;
    Ok(true)
}

/// Classifies osascript's stopped-Ghostty text. Other layers match `FaultKind`, not the sentence.
pub fn automation_fault(message: impl AsRef<str>) -> Error {
    let message = message.as_ref();
    if message.contains("Ghostty is not running") {
        fault(FaultKind::Offline, "Ghostty is not running")
    } else {
        fault(FaultKind::Automation, message.to_owned())
    }
}

pub fn inventory_within(timeout: Duration) -> Result<Vec<Terminal>> {
    if !cfg!(target_os = "macos") {
        return Err(invalid(
            "native Ghostty inspection currently supports macOS only",
        ));
    }
    let text = process::output(
        "/usr/bin/osascript",
        &["-l", "JavaScript", "-e", include_str!("inventory.js")],
        timeout,
    )
    .map_err(|error| automation_fault(error.to_string()))?;
    parse_inventory(&text)
}

pub fn match_terminal(rows: &[Terminal], tty: &str) -> Result<Uuid> {
    if tty.is_empty() || matches!(tty, "?" | "??") {
        return Err(invalid("this process has no controlling terminal"));
    }
    let name = Path::new(tty).file_name();
    if name.is_none() {
        return Err(invalid("invalid controlling terminal"));
    }
    let matches: Vec<_> = rows
        .iter()
        .filter(|row| !row.tty.is_empty() && Path::new(&row.tty).file_name() == name)
        .collect();
    match matches.as_slice() {
        [row] => Ok(row.terminal_key),
        _ => Err(invalid(
            "could not match exactly one native terminal by TTY",
        )),
    }
}

fn verified_pty_terminal_key() -> Option<String> {
    let pty_id = crate::runtime_env::var("PTY_ID").ok()?;
    let hint = crate::runtime_env::var("TERMINAL_KEY").ok()?;
    let host = crate::runtime_env::var("HOST_KEY").ok()?;
    if pty_id.is_empty() || !pty_id.eq_ignore_ascii_case(&hint) || host.is_empty() {
        return None;
    }
    let uuid = Uuid::parse_str(&hint).ok()?;
    crate::native::has_ancestor_key(std::process::id(), &host).then(|| uuid.to_string())
}

pub fn current_terminal_key() -> Result<String> {
    if let Some(key) = verified_pty_terminal_key() {
        return Ok(key);
    }
    if std::env::var_os("GHOSTTY_SURFACE_ID")
        .filter(|v| !v.is_empty())
        .is_none()
    {
        return Err(invalid(
            "GHOSTTY_SURFACE_ID is missing; not a tracked Ghostty process",
        ));
    }
    terminal_key_for_process(std::process::id())
}

/// Walks up to 8 ancestor processes starting at `start_pid`, returning `(pids, controlling_tty)`.
/// Useful when a child tool or MCP server is spawned without a direct controlling TTY.
/// One process-table read for the whole ancestry, not one `ps` per process.
pub fn ancestor_pids_and_tty(start_pid: u32) -> (Vec<u32>, Option<String>) {
    let Ok(table) = crate::native::process_table() else {
        return (Vec::new(), None);
    };
    let mut pids = Vec::new();
    let mut found_tty = None;
    let mut cur = start_pid;
    for _ in 0..8 {
        if cur <= 1 || cur > i32::MAX as u32 {
            break;
        }
        pids.push(cur);
        if found_tty.is_none() {
            found_tty = table.tty.get(&cur).cloned();
        }
        let Some(next) = table.parent.get(&cur).copied() else {
            break;
        };
        if next <= 1 || next == cur {
            break;
        }
        cur = next;
    }
    (pids, found_tty)
}

/// Hooks may have no TTY of their own. Use the already-validated owning agent.
pub fn terminal_key_for_process(pid: u32) -> Result<String> {
    if !cfg!(target_os = "macos") {
        return Err(invalid(
            "automatic terminal identification currently supports macOS only",
        ));
    }
    if pid <= 1 || pid > i32::MAX as u32 {
        return Err(invalid("invalid terminal owner process"));
    }
    // The core hex ID is NOT the AppleScript UUID. Join the owner's controlling TTY
    // to the catalog the watcher published. This does not send an Apple Event.
    let dir = crate::runtime_env::var_os("STATE_DIR")
        .map(PathBuf::from)
        .or_else(|| crate::sessions::default_state_dir().ok())
        .ok_or_else(|| invalid("state directory is unavailable"))?;
    let resolved_tty = process_tty(pid)
        .or_else(|| ancestor_pids_and_tty(pid).1)
        .ok_or_else(|| invalid("this process has no controlling terminal"))?;
    crate::catalog::lookup(&dir, &resolved_tty)
        .ok_or_else(|| invalid("Ghostty catalog has no row for this terminal"))
}

fn own_tty() -> Option<String> {
    let mut buf = [0 as libc::c_char; 1024];
    // SAFETY: buf is a writable 1024-byte buffer and STDIN_FILENO is the caller's descriptor.
    let rc = unsafe { libc::ttyname_r(libc::STDIN_FILENO, buf.as_mut_ptr(), buf.len()) };
    if rc != 0 {
        return None;
    }
    // SAFETY: ttyname_r wrote a trailing NUL into buf on success.
    let text = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }
        .to_str()
        .ok()?
        .trim();
    if text.is_empty() {
        return None;
    }
    Some(text.to_owned())
}

/// Returns the controlling TTY name for the current process without querying Ghostty.
pub fn current_tty() -> Option<String> {
    if let Some(tty) = own_tty() {
        return Some(tty);
    }
    process_tty(std::process::id())
}

/// Controlling tty of `pid`, without querying Ghostty. `ps` prints `ttysNNN` or `?`.
pub fn process_tty(pid: u32) -> Option<String> {
    if pid == 0 || pid > i32::MAX as u32 {
        return None;
    }
    let pid_text = pid.to_string();
    let tty = process::output(
        "/bin/ps",
        &["-p", &pid_text, "-o", "tty="],
        Duration::from_millis(500),
    )
    .ok()?;
    let trimmed = tty.trim();
    if trimmed.is_empty() || matches!(trimmed, "?" | "??") {
        return None;
    }
    Some(trimmed.to_owned())
}

fn pace(kind: &'static str, gap: Duration, slot: &Mutex<Option<Instant>>) -> Result<()> {
    let now = Instant::now();
    if let Some(dir) = EFFECT_DIR.lock().ok().and_then(|guard| guard.clone()) {
        let path = dir.join("catalog").join(format!("pace-{kind}"));
        if let Ok(modified) = std::fs::metadata(&path).and_then(|meta| meta.modified())
            && modified.elapsed().unwrap_or(gap) < gap
        {
            return Err(fault(
                FaultKind::RateLimit,
                format!("Ghostty {kind} is rate limited"),
            ));
        }
        let _ = crate::files::atomic_write(&path, b"1");
    }
    if let Ok(mut guard) = slot.lock() {
        if let Some(previous) = *guard
            && previous.elapsed() < gap
        {
            return Err(fault(
                FaultKind::RateLimit,
                format!("Ghostty {kind} is rate limited"),
            ));
        }
        *guard = Some(now);
    }
    Ok(())
}

fn ensure_macos(feature: &str) -> Result<()> {
    if !cfg!(target_os = "macos") {
        return Err(invalid(format!(
            "native Ghostty {feature} currently supports macOS only"
        )));
    }
    Ok(())
}

fn validate_cwd(cwd: &Path) -> Result<&str> {
    let cwd_str = cwd
        .to_str()
        .ok_or_else(|| invalid("working directory is not valid UTF-8"))?;
    if !cwd.is_absolute() || cwd_str.chars().any(char::is_control) {
        return Err(invalid(
            "working directory must be an absolute path without control characters",
        ));
    }
    Ok(cwd_str)
}

fn validate_command(command: Option<&str>) -> Result<&str> {
    let cmd_str = command.unwrap_or("");
    if cmd_str.len() > 32_768
        || cmd_str
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    {
        return Err(invalid("launch command contains invalid characters"));
    }
    if let Some(first_token) = cmd_str.split_whitespace().next() {
        let unquoted = first_token.trim_matches(['\'', '"']);
        if unquoted.contains('=') && !unquoted.starts_with('/') {
            return Err(invalid(
                "Ghostty surface command must start with an executable, not a shell VAR=VAL prefix",
            ));
        }
    }
    Ok(cmd_str)
}

/// Validates that a working directory and optional shell launch command are safe to pass to Ghostty.
pub fn validate_launch_inputs(cwd: &Path, command: Option<&str>) -> Result<()> {
    validate_cwd(cwd)?;
    validate_command(command)?;
    Ok(())
}

pub fn focus_terminal(terminal_key: Uuid) -> Result<()> {
    pace("focus", Duration::from_millis(80), &PACE_FOCUS)?;
    ensure_macos("focus")?;
    let id = terminal_key.to_string();
    process::output(
        "/usr/bin/osascript",
        &["-e", FOCUS_SCRIPT, "--", &id],
        Duration::from_secs(10),
    )?;
    Ok(())
}

pub fn set_terminal_title(terminal_key: Uuid, title: &str) -> Result<()> {
    if title.len() > 256 || title.chars().any(char::is_control) {
        return Err(invalid(
            "terminal title override must be at most 256 characters without control characters",
        ));
    }
    pace("focus", Duration::from_millis(80), &PACE_FOCUS)?;
    ensure_macos("title overrides")?;
    let id = terminal_key.to_string();
    process::output(
        "/usr/bin/osascript",
        &["-e", TITLE_SCRIPT, "--", &id, title],
        Duration::from_secs(10),
    )?;
    Ok(())
}

pub fn spawn_surface(
    target_terminal: Option<Uuid>,
    disposition: SpawnDisposition,
    cwd: &Path,
    command: Option<&str>,
) -> Result<Uuid> {
    let cwd_str = validate_cwd(cwd)?;
    let cmd_str = validate_command(command)?;
    pace("spawn", Duration::from_millis(400), &PACE_SPAWN)?;
    ensure_macos("surface creation")?;
    let target = target_terminal.map(|id| id.to_string()).unwrap_or_default();
    let out = process::output(
        "/usr/bin/osascript",
        &[
            "-e",
            SPAWN_SCRIPT,
            "--",
            &target,
            disposition.as_mode(),
            cwd_str,
            cmd_str,
        ],
        Duration::from_secs(10),
    )?;
    Uuid::parse_str(out.trim()).map_err(|_| invalid("Ghostty did not return a valid terminal UUID"))
}

/// Focuses `target_terminal` in the right pane while keeping Graveyard docked on the left.
/// Returns `Ok(true)` if the sidebar moved to a different tab (so the caller should exit).
pub fn focus_from_sidebar(
    target_terminal: Uuid,
    self_terminal: Option<&str>,
    cwd: &Path,
    sidebar_cmd: &str,
) -> Result<bool> {
    let cwd_str = validate_cwd(cwd)?;
    let sidebar_cmd = validate_command(Some(sidebar_cmd))?;
    pace("focus", Duration::from_millis(80), &PACE_FOCUS)?;
    ensure_macos("focus")?;
    let target_id = target_terminal.to_string();
    let self_id = self_terminal.unwrap_or("");
    let out = process::output(
        "/usr/bin/osascript",
        &[
            "-e",
            FOCUS_FROM_SIDEBAR_SCRIPT,
            "--",
            &target_id,
            self_id,
            cwd_str,
            sidebar_cmd,
        ],
        Duration::from_secs(10),
    )?;
    Ok(out.trim() == "moved_tab")
}

/// Spawns a new tab for `command` in the right pane with Graveyard docked on the left.
pub fn spawn_from_sidebar(
    target_terminal: Option<Uuid>,
    cwd: &Path,
    command: Option<&str>,
    sidebar_cmd: &str,
) -> Result<Uuid> {
    let cwd_str = validate_cwd(cwd)?;
    let cmd_str = validate_command(command)?;
    let sidebar_cmd = validate_command(Some(sidebar_cmd))?;
    pace("spawn", Duration::from_millis(400), &PACE_SPAWN)?;
    ensure_macos("surface creation")?;
    let target = target_terminal.map(|id| id.to_string()).unwrap_or_default();
    let out = process::output(
        "/usr/bin/osascript",
        &[
            "-e",
            SPAWN_FROM_SIDEBAR_SCRIPT,
            "--",
            &target,
            cwd_str,
            cmd_str,
            sidebar_cmd,
        ],
        Duration::from_secs(10),
    )?;
    Uuid::parse_str(out.trim()).map_err(|_| invalid("Ghostty did not return a valid terminal UUID"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GridCellSpec {
    pub cwd: PathBuf,
    pub title: String,
    pub command: String,
}

pub fn close_terminal(terminal_key: Uuid) -> Result<()> {
    pace("spawn", Duration::from_millis(400), &PACE_SPAWN)?;
    ensure_macos("surface close")?;
    let id = terminal_key.to_string();
    process::output(
        "/usr/bin/osascript",
        &["-e", CLOSE_TERMINAL_SCRIPT, "--", &id],
        Duration::from_secs(10),
    )?;
    Ok(())
}

/// Replaces the right-hand workspace splits next to `sidebar_terminal` with an `rows × cols` grid (`1×1` up to `3×3`).
pub fn apply_grid_layout(
    sidebar_terminal: Option<Uuid>,
    rows: u8,
    cols: u8,
    cells: &[GridCellSpec],
) -> Result<Vec<Uuid>> {
    if !(1..=3).contains(&rows) || !(1..=3).contains(&cols) {
        return Err(invalid("grid dimensions must be between 1x1 and 3x3"));
    }
    let expected = usize::from(rows) * usize::from(cols);
    if cells.len() != expected {
        return Err(invalid(format!(
            "grid layout {rows}x{cols} requires {expected} cell specs, got {}",
            cells.len()
        )));
    }
    for cell in cells {
        validate_cwd(&cell.cwd)?;
        validate_command(Some(&cell.command))?;
        if cell.title.len() > 256 || cell.title.chars().any(char::is_control) {
            return Err(invalid("grid cell title contains invalid characters"));
        }
    }
    pace("spawn", Duration::from_millis(400), &PACE_SPAWN)?;
    ensure_macos("grid layout")?;
    let side_id = sidebar_terminal
        .map(|id| id.to_string())
        .unwrap_or_default();
    let rows_str = rows.to_string();
    let cols_str = cols.to_string();
    let mut owned_args = vec![
        "-e".to_owned(),
        APPLY_GRID_SCRIPT.to_owned(),
        "--".to_owned(),
        side_id,
        rows_str,
        cols_str,
    ];
    for cell in cells {
        owned_args.push(cell.cwd.to_string_lossy().into_owned());
        owned_args.push(cell.title.clone());
        owned_args.push(cell.command.clone());
    }
    let arg_refs: Vec<&str> = owned_args.iter().map(String::as_str).collect();
    let out = process::output("/usr/bin/osascript", &arg_refs, Duration::from_secs(20))?;
    let mut created = Vec::new();
    for line in out.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty()
            && let Ok(uuid) = Uuid::parse_str(trimmed)
        {
            created.push(uuid);
        }
    }
    Ok(created)
}
