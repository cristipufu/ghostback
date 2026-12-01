//! Adapter for the external `acpee` supervisor.
//!
//! Graveyard does not link the supervisor crate and never speaks to its daemon
//! over the network. One coordinator owns one state directory and one daemon.
//! This module finds a compatible binary, reads `acpee status`, and stops a
//! daemon only after the running process is confirmed to be that daemon.

use crate::{Result, files, invalid, native, process};
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// Oldest `acpee` release whose stdio and status CLI this app drives.
const MIN_VERSION: (u64, u64, u64) = (0, 1, 1);
const FORMULA: &str = "cristipufu/tap/acpee";
const STATUS_TIMEOUT: Duration = Duration::from_millis(1500);
/// Homebrew builds acpee from source on some Macs, which takes minutes.
const BREW_TIMEOUT: Duration = Duration::from_secs(900);
const PREVIEW_CHARS: usize = 180;

static RESOLVED: Mutex<Option<PathBuf>> = Mutex::new(None);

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
    /// The model and reasoning effort it is running with. acpee reports them
    /// from 0.2.1; with an older one, or a harness that exposes neither, they
    /// are absent.
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub command: String,
    pub args: Vec<String>,
}

/// True for `acpee <version>` at or above the minimum. A leading `v` and a
/// pre-release or build suffix are accepted.
pub fn accepted_version(text: &str) -> bool {
    parsed_version(text).is_some_and(|version| version >= MIN_VERSION)
}

fn parsed_version(text: &str) -> Option<(u64, u64, u64)> {
    let mut tokens = text.split_whitespace();
    if tokens.next() != Some("acpee") {
        return None;
    }
    let version = tokens.next()?.trim_start_matches('v');
    let core = version.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn candidates() -> Vec<PathBuf> {
    let mut seen: Vec<PathBuf> = Vec::new();
    let path_entries = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .unwrap_or_default();
    for candidate in path_entries
        .into_iter()
        .filter(|entry| entry.is_absolute())
        .map(|entry| entry.join("acpee"))
        .chain([
            PathBuf::from("/opt/homebrew/bin/acpee"),
            PathBuf::from("/usr/local/bin/acpee"),
        ])
    {
        if files::is_executable(&candidate) && !seen.contains(&candidate) {
            seen.push(candidate);
        }
    }
    seen
}

fn compatible(binary: &Path) -> bool {
    binary
        .to_str()
        .and_then(|program| process::output(program, &["--version"], STATUS_TIMEOUT).ok())
        .is_some_and(|text| accepted_version(&text))
}

/// The compatible `acpee` every caller uses: launch wiring, status, and resume.
/// The answer is remembered while the file stays executable.
pub fn find() -> Option<PathBuf> {
    if let Ok(resolved) = RESOLVED.lock()
        && let Some(path) = resolved.as_ref()
        && files::is_executable(path)
    {
        return Some(path.clone());
    }
    let found = candidates().into_iter().find(|path| compatible(path));
    if let Ok(mut resolved) = RESOLVED.lock() {
        resolved.clone_from(&found);
    }
    found
}

/// True when some `acpee` is installed but none is new enough.
pub fn outdated() -> bool {
    find().is_none() && !candidates().is_empty()
}

fn brew_program() -> Option<PathBuf> {
    ["/opt/homebrew/bin/brew", "/usr/local/bin/brew"]
        .into_iter()
        .map(PathBuf::from)
        .find(|path| files::is_executable(path))
        .or_else(|| files::find_program("brew"))
}

fn run_brew(action: &str) -> Result<()> {
    let brew = brew_program().ok_or_else(|| {
        invalid("acpee is missing and Homebrew is not installed. Install acpee 0.1.1 or newer, then retry.")
    })?;
    let program = brew
        .to_str()
        .ok_or_else(|| invalid("Homebrew path is not valid UTF-8"))?;
    process::output_group(
        program,
        &[action, FORMULA],
        &[
            ("HOMEBREW_NO_AUTO_UPDATE", "1"),
            ("HOMEBREW_NO_ENV_HINTS", "1"),
            ("NONINTERACTIVE", "1"),
        ],
        BREW_TIMEOUT,
    )?;
    Ok(())
}

/// Installs acpee with Homebrew, or upgrades a copy that is too old. This can
/// take minutes, so callers run it off the interface thread and say so.
pub fn install() -> Result<PathBuf> {
    if let Some(path) = find() {
        return Ok(path);
    }
    if outdated()
        && run_brew("upgrade").is_ok()
        && let Some(path) = find()
    {
        return Ok(path);
    }
    run_brew("install")?;
    find().ok_or_else(|| {
        invalid(format!(
            "acpee 0.1.1 or newer is required. `brew install {FORMULA}` did not provide one."
        ))
    })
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

/// Writes a file only this account can read, without following a symlink.
pub fn write_private(path: &Path, body: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        files::private_dir(parent)?;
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

/// The subagents of each coordinator whose daemon has started. A coordinator
/// without a daemon record has no subagents, so `acpee` is not run for it.
pub fn load_workers(state_dir: &Path, coordinator_keys: &[String]) -> Vec<Subagent> {
    let dirs: Vec<(&String, PathBuf)> = coordinator_keys
        .iter()
        .filter_map(|key| {
            let dir = crate::runtime::coordinator_dir(state_dir, key).ok()?;
            dir.join("daemon.json").is_file().then_some((key, dir))
        })
        .collect();
    if dirs.is_empty() {
        return Vec::new();
    }
    let Some(binary) = find() else {
        return Vec::new();
    };
    let Some(program) = binary.to_str() else {
        return Vec::new();
    };
    let mut workers = Vec::new();
    for (key, dir) in dirs {
        let dir_text = dir.to_string_lossy();
        if let Ok(body) = process::output(
            program,
            &["--state-dir", dir_text.as_ref(), "status"],
            STATUS_TIMEOUT,
        ) {
            workers.extend(parse_status(&body, key));
        }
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

/// Asks a coordinator's daemon to stop. The recorded pid is signalled only while
/// it is an `acpee` process whose arguments name this coordinator's directory.
/// A missing directory or daemon is not an error. A mismatch is reported and the
/// process is left running.
pub fn stop_daemon(coordinator_dir: &Path) -> Result<()> {
    let info = coordinator_dir.join("daemon.json");
    let Ok(meta) = fs::symlink_metadata(&info) else {
        return Ok(());
    };
    if !meta.file_type().is_file() || meta.len() > 65_536 {
        return Err(invalid(
            "daemon.json is not a small regular file, so the daemon was left running",
        ));
    }
    let value: Value = serde_json::from_slice(&files::read(&info, 65_536)?)?;
    let pid = value
        .get("pid")
        .and_then(Value::as_u64)
        .filter(|pid| *pid > 1 && *pid <= i32::MAX as u64 && *pid != u64::from(std::process::id()))
        .ok_or_else(|| invalid("daemon.json names no usable pid, so the daemon was left running"))?
        as u32;
    let Ok(daemon) = native::process(pid) else {
        // The daemon already exited.
        return Ok(());
    };
    if !is_coordinator_daemon(&daemon.name, &daemon.argv, coordinator_dir) {
        return Err(invalid(format!(
            "pid {pid} is not the acpee daemon for this coordinator, so it was left running"
        )));
    }
    #[cfg(unix)]
    native::signal(&daemon.key(), libc::SIGTERM);
    Ok(())
}

/// True for an `acpee` process whose arguments name this coordinator's directory.
pub fn is_coordinator_daemon(name: &str, argv: &[String], coordinator_dir: &Path) -> bool {
    let dir = coordinator_dir.to_string_lossy();
    let program = argv
        .first()
        .and_then(|arg| Path::new(arg).file_name())
        .and_then(|file| file.to_str());
    (name == "acpee" || program == Some("acpee"))
        && argv.iter().skip(1).any(|arg| arg.contains(dir.as_ref()))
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
    // acpee writes one flat record per subagent. Older shapes nested the
    // activity, so both places are read.
    let activity = card.get("activity");
    let doing = |name: &str| {
        text_field(activity, name)
            .or_else(|| text_field(Some(agent), name))
            .or_else(|| text_field(Some(card), name))
    };
    // A thought is a short title; the assistant line is the tail of a sentence.
    let last_line = doing("last_thought")
        .or_else(|| doing("last_assistant_line"))
        .map(|line| plain(&line))
        .filter(|line| !line.is_empty())
        .map(|line| truncate_chars(&line, PREVIEW_CHARS));
    let field = |name: &str, fallback: &str| {
        agent
            .get(name)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .unwrap_or(fallback)
            .to_owned()
    };
    Some(Subagent {
        id,
        coordinator_key: coordinator_key.to_owned(),
        name: field("name", "subagent"),
        profile_id: field("profile_id", "agent"),
        role: field("role", "worker"),
        status: status.to_owned(),
        cwd: field("cwd", ""),
        current_tool: doing("current_tool_title").map(|tool| truncate_chars(&tool, 80)),
        last_line,
        waiting: card
            .get("pending_interrupt")
            .is_some_and(|value| !value.is_null()),
        model: text_field(Some(agent), "model").map(|model| truncate_chars(&model, 40)),
        effort: text_field(Some(agent), "effort").map(|effort| truncate_chars(&effort, 20)),
    })
}

/// Text without the emphasis marks a model puts around a title.
fn plain(text: &str) -> String {
    text.trim()
        .trim_matches(|ch| matches!(ch, '*' | '_' | '`' | '#'))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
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
