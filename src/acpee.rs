//! Adapter for the external `acpee` supervisor.
//!
//! Graveyard does not link the supervisor crate. One coordinator owns one state
//! directory and one daemon. This module locates the binary, reads its status
//! JSON, and stops a daemon only after the process command line matches.

use crate::{Result, invalid};
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

/// Oldest `acpee` release whose stdio and status CLI this app drives.
const MIN_VERSION: (u64, u64, u64) = (0, 1, 1);
const STATUS_TIMEOUT: Duration = Duration::from_millis(1500);
const BREW_TIMEOUT: Duration = Duration::from_secs(180);
const PREVIEW_CHARS: usize = 180;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Subagent {
    pub id: String,
    pub coordinator_key: String,
    pub name: String,
    pub profile_id: String,
    pub role: String,
    pub status: String,
    pub cwd: String,
    pub current_tool: Option<String>,
    pub last_line: Option<String>,
    pub waiting: bool,
}

impl Subagent {
    /// Sidebar text. The renderer adds the tree glyph.
    pub fn summary(&self) -> String {
        let mut line = format!("{} · {} · {}", self.profile_id, self.role, self.status);
        if let Some(tool) = &self.current_tool {
            line.push_str(" · ");
            line.push_str(tool);
        }
        if self.waiting {
            line.push_str(" · waiting");
        }
        line
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub command: String,
    pub args: Vec<String>,
}

pub fn accepted_version(text: &str) -> bool {
    parsed_version(text).is_some_and(|version| version >= MIN_VERSION)
}

fn parsed_version(text: &str) -> Option<(u64, u64, u64)> {
    let mut tokens = text.split_whitespace();
    if tokens.next() != Some("acpee") {
        return None;
    }
    let rest = tokens.next()?;
    let mut parts = rest.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Finds an installed binary. A missing install returns the name `acpee`.
pub fn locate() -> PathBuf {
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join("acpee");
            if is_executable(&candidate) {
                return candidate;
            }
        }
    }
    for candidate in ["/opt/homebrew/bin/acpee", "/usr/local/bin/acpee"] {
        let path = PathBuf::from(candidate);
        if is_executable(&path) {
            return path;
        }
    }
    PathBuf::from("acpee")
}

fn version_text(binary: &Path) -> Result<String> {
    let program = binary
        .to_str()
        .ok_or_else(|| invalid("acpee path is not valid UTF-8"))?;
    crate::process::output(program, &["--version"], STATUS_TIMEOUT)
}

fn compatible_binary() -> Option<PathBuf> {
    let mut seen = Vec::new();
    let mut push = |path: PathBuf| {
        if is_executable(&path) && !seen.iter().any(|item: &PathBuf| item == &path) {
            seen.push(path);
        }
    };
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            push(dir.join("acpee"));
        }
    }
    push(PathBuf::from("/opt/homebrew/bin/acpee"));
    push(PathBuf::from("/usr/local/bin/acpee"));
    seen.into_iter()
        .find(|path| version_text(path).is_ok_and(|text| accepted_version(&text)))
}

fn brew_program() -> Option<PathBuf> {
    for candidate in ["/opt/homebrew/bin/brew", "/usr/local/bin/brew"] {
        let path = PathBuf::from(candidate);
        if is_executable(&path) {
            return Some(path);
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let path = dir.join("brew");
            if is_executable(&path) {
                return Some(path);
            }
        }
    }
    None
}

fn run_brew(args: &[&str]) -> Result<()> {
    let brew = brew_program().ok_or_else(|| {
        invalid("acpee is missing and Homebrew is not installed. Install Homebrew, then retry.")
    })?;
    let program = brew
        .to_str()
        .ok_or_else(|| invalid("Homebrew path is not valid UTF-8"))?;
    crate::process::output_with(
        program,
        args,
        &[
            ("HOMEBREW_NO_AUTO_UPDATE", "1"),
            ("HOMEBREW_NO_ENV_HINTS", "1"),
            ("NONINTERACTIVE", "1"),
        ],
        BREW_TIMEOUT,
    )?;
    Ok(())
}

/// Uses an installed acpee at least 0.1.1. Installs it when missing, and upgrades
/// an older install. A compatible binary is left as it is.
pub fn ensure() -> Result<PathBuf> {
    if let Some(path) = compatible_binary() {
        return Ok(path);
    }
    let present = is_executable(&locate());
    if present {
        if run_brew(&["upgrade", "cristipufu/tap/acpee"]).is_err() {
            run_brew(&["install", "cristipufu/tap/acpee"])?;
        }
    } else {
        run_brew(&["install", "cristipufu/tap/acpee"])?;
    }
    compatible_binary().ok_or_else(|| {
        invalid(
            "acpee 0.1.1 or newer is required. `brew install cristipufu/tap/acpee` did not provide one.",
        )
    })
}

pub fn coordinator_path(state_dir: &Path, key: &str) -> Result<PathBuf> {
    let id = Uuid::parse_str(key.trim()).map_err(|_| invalid("coordinator key must be a UUID"))?;
    Ok(state_dir.join("coordinators").join(id.to_string()))
}

pub fn ensure_coordinator_dir(state_dir: &Path, key: &str) -> Result<PathBuf> {
    let dir = coordinator_path(state_dir, key)?;
    make_private_dir(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

pub fn endpoint(binary: &Path, coordinator_dir: &Path) -> Endpoint {
    Endpoint {
        command: binary.to_string_lossy().into_owned(),
        args: vec![
            "--state-dir".to_owned(),
            coordinator_dir.to_string_lossy().into_owned(),
            "stdio".to_owned(),
        ],
    }
}

pub fn mcp_servers_json(endpoint: &Endpoint) -> Result<String> {
    Ok(serde_json::to_string_pretty(&serde_json::json!({
        "mcpServers": {
            "acpee": {
                "command": endpoint.command,
                "args": endpoint.args,
            }
        }
    }))?)
}

pub fn write_private(path: &Path, body: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        make_private_dir(parent)?;
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    let mut file = options.open(path)?;
    file.write_all(body.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Reads each coordinator that already has a state directory. A missing binary
/// or a stopped daemon yields no rows and does not start a daemon.
pub fn load_workers(state_dir: &Path, coordinator_keys: &[String]) -> Vec<Subagent> {
    let binary = locate();
    if !is_executable(&binary) {
        return Vec::new();
    }
    let Some(program) = binary.to_str() else {
        return Vec::new();
    };
    let mut workers = Vec::new();
    for key in coordinator_keys {
        let Ok(dir) = coordinator_path(state_dir, key) else {
            continue;
        };
        if !dir.is_dir() {
            continue;
        }
        let dir_text = dir.to_string_lossy();
        let Ok(body) = crate::process::output(
            program,
            &["--state-dir", dir_text.as_ref(), "status"],
            STATUS_TIMEOUT,
        ) else {
            continue;
        };
        workers.extend(parse_status(&body, key));
    }
    workers
}

pub fn parse_status(body: &str, coordinator_key: &str) -> Vec<Subagent> {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    if value.get("daemon").and_then(Value::as_str) == Some("stopped") {
        return Vec::new();
    }
    let Some(agents) = value.get("agents").and_then(Value::as_array) else {
        return Vec::new();
    };
    agents
        .iter()
        .filter_map(|card| subagent_from_card(card, coordinator_key))
        .collect()
}

/// Signals the recorded daemon when its command line is `acpee` for this
/// coordinator directory. A missing directory is not an error. A mismatched
/// process is left running and reported.
pub fn stop_coordinator(state_dir: &Path, key: &str) -> Result<()> {
    let Ok(dir) = coordinator_path(state_dir, key) else {
        return Ok(());
    };
    if !dir.is_dir() {
        return Ok(());
    }
    let info = dir.join("daemon.json");
    let Ok(meta) = fs::symlink_metadata(&info) else {
        return Ok(());
    };
    if !meta.file_type().is_file() || meta.len() > 65_536 {
        return Err(invalid(
            "daemon.json is not a small regular file, so the daemon was left running",
        ));
    }
    let body = fs::read_to_string(&info)?;
    let value: Value = serde_json::from_str(&body)?;
    let Some(pid) = value.get("pid").and_then(Value::as_u64) else {
        return Err(invalid(
            "daemon.json has no pid, so the daemon was left running",
        ));
    };
    if pid == 0 || pid > u64::from(u32::MAX) || pid == u64::from(std::process::id()) {
        return Err(invalid(
            "daemon.json names an unsafe pid, so the daemon was left running",
        ));
    }
    let pid = pid as u32;
    let Some(cmdline) = running_command(pid)? else {
        return Ok(());
    };
    if !command_is_coordinator_daemon(&cmdline, &dir) {
        return Err(invalid(format!(
            "pid {pid} is not the acpee daemon for this coordinator, so it was left running"
        )));
    }
    signal_term(pid)
}

pub fn command_is_coordinator_daemon(cmdline: &str, coordinator_dir: &Path) -> bool {
    let dir = coordinator_dir.to_string_lossy();
    cmdline.contains("acpee") && cmdline.contains(dir.as_ref())
}

fn subagent_from_card(card: &Value, coordinator_key: &str) -> Option<Subagent> {
    let agent = card.get("agent").unwrap_or(card);
    let status = agent.get("status").and_then(Value::as_str).unwrap_or("");
    if status.is_empty() || status == "terminated" {
        return None;
    }
    let id = agent.get("id").and_then(Value::as_str)?.to_owned();
    if id.is_empty() {
        return None;
    }
    let activity = card.get("activity");
    let last_line = text_field(activity, "last_assistant_line")
        .or_else(|| text_field(activity, "last_thought"))
        .map(|line| truncate_chars(&line, PREVIEW_CHARS));
    Some(Subagent {
        id,
        coordinator_key: coordinator_key.to_owned(),
        name: agent
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .unwrap_or("subagent")
            .to_owned(),
        profile_id: agent
            .get("profile_id")
            .and_then(Value::as_str)
            .unwrap_or("agent")
            .to_owned(),
        role: agent
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("worker")
            .to_owned(),
        status: status.to_owned(),
        cwd: agent
            .get("cwd")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        current_tool: text_field(activity, "current_tool_title")
            .map(|tool| truncate_chars(&tool, 80)),
        last_line,
        waiting: card
            .get("pending_interrupt")
            .is_some_and(|value| !value.is_null()),
    })
}

fn text_field(activity: Option<&Value>, name: &str) -> Option<String> {
    activity
        .and_then(|value| value.get(name))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut out: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn make_private_dir(path: &Path) -> Result<()> {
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

fn running_command(pid: u32) -> Result<Option<String>> {
    let pid_text = pid.to_string();
    match crate::process::output(
        "ps",
        &["-p", &pid_text, "-o", "command="],
        Duration::from_millis(1000),
    ) {
        Ok(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_owned()))
            }
        }
        Err(error) if error.to_string().contains("exit status: 1") => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn signal_term(pid: u32) -> Result<()> {
    // SAFETY: pid was checked against the coordinator command line and is not this process.
    let result = unsafe { libc::kill(pid as i32, libc::SIGTERM) };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error().into())
    }
}

#[cfg(not(unix))]
fn signal_term(_pid: u32) -> Result<()> {
    Err(invalid("stopping an acpee daemon requires a Unix platform"))
}
