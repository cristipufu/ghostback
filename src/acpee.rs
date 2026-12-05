//! Adapter for the external `acpee` supervisor.
//!
//! Graveyard does not link the supervisor crate and never speaks to its daemon
//! over the network. One coordinator owns one state directory and one daemon.
//! This module finds a compatible binary, reads `acpee status`, and asks acpee
//! to tear down what it made when the coordinator is over.
//!
//! acpee creates the subagents, their worktrees and their branches, so acpee
//! removes them: `acpee teardown`, from 0.3.0. Graveyard deletes the directory
//! only after acpee reports that nothing of its own is left there. With an
//! older acpee, or a daemon that one started, the daemon is stopped by its
//! recorded pid instead, after the process is confirmed to be that daemon.

use crate::{Result, files, invalid, native, process};
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// Oldest `acpee` release whose stdio and status CLI this app drives.
const MIN_VERSION: (u64, u64, u64) = (0, 1, 1);
const FORMULA: &str = "ctrlaltship/tap/acpee";
const COMPATIBILITY_TIMEOUT: Duration = Duration::from_millis(1500);
const STATUS_TIMEOUT: Duration = Duration::from_secs(5);
/// `acpee status` carries the report of every finished task until acpee 0.4.1,
/// so on a long run it is far larger than other output this app reads.
const STATUS_MAX_BYTES: usize = 32 * 1_048_576;
/// Allow time to download acpee and its bundled adapters.
const BREW_TIMEOUT: Duration = Duration::from_secs(900);
const PREVIEW_CHARS: usize = 180;
/// The first `acpee` that can tear its own state down.
const TEARDOWN_VERSION: (u64, u64, u64) = (0, 3, 0);
/// Reading the version decides how a coordinator is closed, so it gets longer
/// than a status read does on a busy machine.
const VERSION_TIMEOUT: Duration = Duration::from_secs(10);
/// A preview only reads, for a question that is on screen. It is given up on quickly.
const PREVIEW_TIMEOUT: Duration = Duration::from_secs(20);
/// A teardown stops workers and deletes whole worktrees. That can take minutes.
const TEARDOWN_TIMEOUT: Duration = Duration::from_secs(900);
/// How long a daemon that was asked to stop is given to exit.
const DAEMON_EXIT: Duration = Duration::from_secs(5);
/// Held while one Graveyard process tears a coordinator down, so the sidebar
/// and the watcher never do it at once.
const TEARDOWN_LOCK: &str = "teardown.lock";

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
        .and_then(|program| process::output(program, &["--version"], COMPATIBILITY_TIMEOUT).ok())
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

/// One read of each coordinator's subagents, by coordinator key. `None` means
/// the read failed and nothing is known: `acpee` was missing for a moment (an
/// upgrade replaces it), did not answer in time, or printed something that is
/// not a status. That is different from a coordinator with no subagents, and a
/// caller keeps showing what it last knew. A coordinator without a daemon
/// record has no subagents, so `acpee` is not run for it.
pub fn load_workers(
    state_dir: &Path,
    coordinator_keys: &[String],
) -> Vec<(String, Option<Vec<Subagent>>)> {
    load_workers_with(find().as_deref(), state_dir, coordinator_keys)
}

/// [`load_workers`], with the `acpee` to ask, if there is one right now.
pub fn load_workers_with(
    binary: Option<&Path>,
    state_dir: &Path,
    coordinator_keys: &[String],
) -> Vec<(String, Option<Vec<Subagent>>)> {
    coordinator_keys
        .iter()
        .map(|key| {
            (
                key.clone(),
                read_workers_with(binary, state_dir, key, &|| false),
            )
        })
        .collect()
}

pub(crate) fn read_workers_with(
    binary: Option<&Path>,
    state_dir: &Path,
    key: &str,
    cancelled: &dyn Fn() -> bool,
) -> Option<Vec<Subagent>> {
    let dir = crate::runtime::coordinator_dir(state_dir, key).ok()?;
    worker_snapshot(binary, &dir, key, cancelled).map(|snapshot| snapshot.workers)
}

pub(crate) fn worker_snapshot(
    binary: Option<&Path>,
    dir: &Path,
    key: &str,
    cancelled: &dyn Fn() -> bool,
) -> Option<WorkerSnapshot> {
    // An owner can hold daemon.lock before it has published discovery.
    if !dir.join("daemon.json").try_exists().ok()? && !dir.join("daemon.lock").try_exists().ok()? {
        return Some(WorkerSnapshot::default());
    }
    let body = process::output_until_cancelled(
        binary?.to_str()?,
        &["--state-dir", dir.to_str()?, "status"],
        STATUS_TIMEOUT,
        STATUS_MAX_BYTES,
        cancelled,
    )
    .ok()?;
    parse_worker_snapshot(&body, key)
}

/// Workers and wait cursor sampled in one status response from this coordinator's daemon.
#[derive(Default)]
pub(crate) struct WorkerSnapshot {
    pub workers: Vec<Subagent>,
    pub seq: Option<u64>,
}

/// The subagents in one `acpee status` answer. Text that is not a status
/// gives none.
pub fn parse_status(body: &str, coordinator_key: &str) -> Vec<Subagent> {
    read_status(body, coordinator_key).unwrap_or_default()
}

/// The subagents in one `acpee status` answer, or `None` for text that is not
/// a status. A stopped daemon is a status: it has no subagents.
pub fn read_status(body: &str, coordinator_key: &str) -> Option<Vec<Subagent>> {
    parse_worker_snapshot(body, coordinator_key).map(|snapshot| snapshot.workers)
}

fn parse_worker_snapshot(body: &str, coordinator_key: &str) -> Option<WorkerSnapshot> {
    let value = serde_json::from_str::<Value>(body).ok()?;
    if value.get("daemon").and_then(Value::as_str) == Some("stopped") {
        return Some(WorkerSnapshot::default());
    }
    let agents = value.get("agents")?.as_array()?;
    Some(WorkerSnapshot {
        workers: agents
            .iter()
            .filter_map(|card| subagent_from_card(card, coordinator_key))
            .collect(),
        seq: value.get("seq").and_then(Value::as_u64),
    })
}

/// What `acpee teardown` reported, reduced to what Graveyard acts on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Teardown {
    /// Workspaces acpee removes: the worktrees and clones it created.
    pub workspaces: usize,
    /// How many of them hold changes that were never committed.
    pub uncommitted: usize,
    /// How many of them could not be inspected.
    pub unchecked: usize,
    /// Branches that stay in the repository because they have commits.
    pub kept_branches: Vec<String>,
    /// The report's own error: acpee could not do the teardown as a whole.
    pub failure: Option<String>,
    /// What acpee left in place, one line per agent or workspace, with why.
    pub kept: Vec<String>,
    /// False when acpee refused before it looked at anything.
    pub started: bool,
}

/// How a coordinator's acpee state was left once it was retired.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Retired {
    /// Nothing acpee owns is left, so the coordinator's directory can be deleted.
    pub removable: bool,
    /// Another Graveyard process is tearing this coordinator down right now.
    pub busy: bool,
    /// Branches acpee kept in the repository because they have commits.
    pub kept_branches: Vec<String>,
    /// What was kept or went wrong, when something did.
    pub problem: Option<String>,
}

/// Reads one `acpee teardown` report, from a dry run or a real one. `None` for
/// text that is not a report.
pub fn parse_teardown(body: &str) -> Option<Teardown> {
    let value: Value = serde_json::from_str(body.trim()).ok()?;
    let object = value.as_object()?;
    if !object.contains_key("agents") && !object.contains_key("error") {
        return None;
    }
    let rows: Vec<&Value> = ["agents", "orphans"]
        .iter()
        .filter_map(|list| value.get(list).and_then(Value::as_array))
        .flatten()
        .collect();
    let text = |row: &Value, name: &str| {
        row.get(name)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let mut report = Teardown::default();
    report.failure = text(&value, "error");
    report.started = report.failure.is_none() || !rows.is_empty();
    // A reviewer works in its builder's worktree, so two rows can name one
    // workspace. It is counted once, with the most that is known about it.
    let mut workspaces: Vec<(String, Option<u64>)> = Vec::new();
    for row in rows {
        let id = text(row, "id").unwrap_or_default();
        if let Some(error) = text(row, "error") {
            let who = text(row, "name").unwrap_or_else(|| id.clone());
            // The category acpee puts in front adds nothing in a narrow pane.
            let error = error.strip_prefix("workspace error: ").unwrap_or(&error);
            report.kept.push(format!("{who}: {error}"));
        }
        if text(row, "removes").is_none_or(|removes| removes == "nothing") {
            continue;
        }
        let place = text(row, "cwd").unwrap_or(id);
        let dirty = row.get("uncommitted_files").and_then(Value::as_u64);
        match workspaces.iter_mut().find(|(known, _)| *known == place) {
            Some((_, seen)) => *seen = (*seen).max(dirty),
            None => workspaces.push((place, dirty)),
        }
    }
    report.workspaces = workspaces.len();
    report.uncommitted = workspaces
        .iter()
        .filter(|(_, dirty)| dirty.is_some_and(|files| files > 0))
        .count();
    report.unchecked = workspaces
        .iter()
        .filter(|(_, dirty)| dirty.is_none())
        .count();
    report.kept_branches = value
        .get("kept_branches")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|branch| branch.as_str().map(str::to_owned))
        .collect();
    Some(report)
}

/// Runs `acpee teardown` for one coordinator and reads its report. acpee
/// prints the report and exits with a failure when any part of it failed, so
/// the exit status is not an error here: the report says what happened.
fn teardown(binary: &Path, coordinator_dir: &Path, dry_run: bool) -> Result<Teardown> {
    let program = binary
        .to_str()
        .ok_or_else(|| invalid("acpee path is not valid UTF-8"))?;
    let dir = coordinator_dir.to_string_lossy();
    let mut args = vec!["--state-dir", dir.as_ref(), "teardown"];
    let limit = if dry_run {
        args.push("--dry-run");
        PREVIEW_TIMEOUT
    } else {
        TEARDOWN_TIMEOUT
    };
    let done = process::finished_group(program, &args, &[], limit)?;
    parse_teardown(&done.stdout).ok_or_else(|| {
        let said = done.stderr.lines().next().unwrap_or("").trim();
        invalid(format!(
            "acpee teardown printed no report ({}){}{}",
            done.status,
            if said.is_empty() { "" } else { ": " },
            truncate_chars(said, 160)
        ))
    })
}

/// True when this `acpee` is known to be older than `teardown`. One whose
/// version cannot be read is asked to tear down anyway.
fn predates_teardown(binary: &Path) -> bool {
    binary
        .to_str()
        .and_then(|program| process::output(program, &["--version"], VERSION_TIMEOUT).ok())
        .and_then(|text| parsed_version(&text))
        .is_some_and(|version| version < TEARDOWN_VERSION)
}

/// What closing this coordinator would discard. `None` when acpee cannot say:
/// it is missing, older than `teardown`, or its daemon was started by an older
/// one. Nothing is changed.
pub fn preview(coordinator_dir: &Path) -> Option<Teardown> {
    preview_with(&find()?, coordinator_dir)
}

/// [`preview`], with the `acpee` to ask.
pub fn preview_with(binary: &Path, coordinator_dir: &Path) -> Option<Teardown> {
    if !coordinator_dir.is_dir() || predates_teardown(binary) {
        return None;
    }
    teardown(binary, coordinator_dir, true)
        .ok()
        .filter(|report| report.started)
}

/// Ends everything acpee runs for a coordinator that is over: its subagents,
/// the worktrees acpee made for them, and its daemon. The caller deletes the
/// coordinator's directory only when the answer says it is removable.
pub fn retire(coordinator_dir: &Path) -> Retired {
    retire_with(find().as_deref(), coordinator_dir)
}

/// [`retire`], with the `acpee` to ask, if there is one.
pub fn retire_with(binary: Option<&Path>, coordinator_dir: &Path) -> Retired {
    if !coordinator_dir.is_dir() {
        return Retired {
            removable: true,
            ..Retired::default()
        };
    }
    let _lock = match files::Lock::acquire(&coordinator_dir.join(TEARDOWN_LOCK)) {
        Ok(lock) => lock,
        Err(error) if crate::is_fault(&error, crate::FaultKind::Busy) => {
            return Retired {
                busy: true,
                ..Retired::default()
            };
        }
        Err(error) => return Retired::kept(error),
    };
    let Some(binary) = binary.filter(|binary| !predates_teardown(binary)) else {
        // No acpee that can tear down. Stop the daemon; its worktrees go with
        // the directory, as they always did.
        return match stop_daemon(coordinator_dir) {
            Ok(()) => Retired {
                removable: true,
                ..Retired::default()
            },
            Err(error) => Retired::kept(format!("acpee was not stopped: {error}")),
        };
    };
    let mut outcome = teardown(binary, coordinator_dir, false);
    if matches!(&outcome, Ok(report) if !report.started) && stop_daemon(coordinator_dir).is_ok() {
        // acpee refused before it touched anything. That is a daemon started
        // by an older acpee, which cannot tear down. With it stopped, the
        // same command works on the state it left.
        outcome = teardown(binary, coordinator_dir, false);
    }
    match outcome {
        Ok(report) if report.clean() => Retired {
            removable: true,
            kept_branches: report.kept_branches,
            ..Retired::default()
        },
        Ok(report) => Retired {
            problem: Some(report.problem()),
            kept_branches: report.kept_branches,
            ..Retired::default()
        },
        Err(error) => {
            // No report at all. Whatever happened, the subagents must not keep
            // running; what is on disk stays for the person to look at.
            let _ = stop_daemon(coordinator_dir);
            Retired::kept(error)
        }
    }
}

impl Retired {
    fn kept(problem: impl std::fmt::Display) -> Self {
        Self {
            problem: Some(problem.to_string()),
            ..Self::default()
        }
    }
}

impl Teardown {
    /// True when acpee did all of it and left nothing of its own behind.
    pub fn clean(&self) -> bool {
        self.failure.is_none() && self.kept.is_empty()
    }

    /// What went wrong, in one line that still reads when it is cut short:
    /// what acpee kept comes first, then how many more, then its own error.
    fn problem(&self) -> String {
        match (self.kept.first(), &self.failure) {
            (Some(first), _) => {
                let first = truncate_chars(first, 160);
                match self.kept.len() {
                    1 => format!("acpee kept {first}"),
                    count => format!("acpee kept {first} (and {} more)", count - 1),
                }
            }
            (None, Some(failure)) => {
                format!(
                    "acpee could not tear down: {}",
                    truncate_chars(failure, 160)
                )
            }
            (None, None) => String::new(),
        }
    }
}

/// Asks a coordinator's daemon to stop, for an acpee that cannot tear down or
/// a daemon started by one. The recorded pid is signalled only while it is an
/// `acpee` process whose arguments name this coordinator's directory, and is
/// then given a moment to exit. A missing directory or daemon is not an error.
/// A mismatch is reported and the process is left running.
pub fn stop_daemon(coordinator_dir: &Path) -> Result<()> {
    let Some(daemon) = recorded_daemon(coordinator_dir)? else {
        return Ok(());
    };
    #[cfg(unix)]
    {
        let key = daemon.key();
        native::signal(&key, libc::SIGTERM);
        let asked = std::time::Instant::now();
        while native::alive(&key) && asked.elapsed() < DAEMON_EXIT {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    Ok(())
}

/// The daemon acpee recorded for this coordinator, while it is running.
///
/// `None` when there is no record or the daemon already exited. The recorded
/// pid counts only while it is an `acpee` process whose arguments name this
/// coordinator's directory; anything else is an error, and nothing is assumed
/// about that process.
fn recorded_daemon(coordinator_dir: &Path) -> Result<Option<native::Process>> {
    let info = coordinator_dir.join("daemon.json");
    let Ok(meta) = fs::symlink_metadata(&info) else {
        return Ok(None);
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
    if native::brief(pid).is_err() {
        // The daemon already exited.
        return Ok(None);
    }
    // It is running. If it cannot be read, that is not the same as gone: a
    // daemon taken for gone would be left running with its subagents.
    let daemon = native::process(pid).map_err(|error| {
        invalid(format!(
            "pid {pid} could not be inspected ({error}), so the daemon was left running"
        ))
    })?;
    if !is_coordinator_daemon(&daemon.name, &daemon.argv, coordinator_dir) {
        return Err(invalid(format!(
            "pid {pid} is not the acpee daemon for this coordinator, so it was left running"
        )));
    }
    Ok(Some(daemon))
}

/// The pid of this coordinator's running acpee daemon, checked the same way.
pub fn daemon_pid(coordinator_dir: &Path) -> Result<Option<u32>> {
    Ok(recorded_daemon(coordinator_dir)?.map(|daemon| daemon.pid))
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
