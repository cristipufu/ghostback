//! Agent-specific identity adapters. All joins are owned-process joins.
use crate::lifecycle::{Binding, Capture, Phase};
use crate::native::Process;
use crate::sessions::{Agent, Session};
use crate::{Result, files, invalid, native, process};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Clone)]
pub struct Roots {
    pub claude: PathBuf,
    pub codex: PathBuf,
    pub grok: PathBuf,
}
impl Roots {
    pub fn from_home(home: &Path) -> Self {
        let root = |key: &str, default: &str| {
            std::env::var_os(key)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(default))
        };
        Self {
            claude: root("CLAUDE_CONFIG_DIR", ".claude"),
            codex: root("CODEX_HOME", ".codex"),
            grok: root("GROK_HOME", ".grok"),
        }
    }

    /// The same roots with Grok's home replaced, for a coordinator that runs with a private one.
    pub fn with_grok(&self, home: Option<PathBuf>) -> Self {
        Self {
            grok: home.unwrap_or_else(|| self.grok.clone()),
            ..self.clone()
        }
    }
}

#[derive(Default)]
pub struct Cache {
    files: HashMap<String, (Instant, Vec<PathBuf>)>,
    logs: HashMap<(String, PathBuf), LogCursor>,
}

struct LogCursor {
    identity: (u64, u64),
    offset: u64,
    selection: Selection,
}
impl Cache {
    pub fn open_files(&mut self, owner: &Process) -> Result<Vec<PathBuf>> {
        let key = owner.key();
        if let Some((at, paths)) = self.files.get(&key)
            && at.elapsed() < Duration::from_secs(15)
        {
            return Ok(paths.clone());
        }
        if self.files.len() > 128 {
            self.files.clear();
        }
        let text = process::output(
            "/usr/sbin/lsof",
            &["-n", "-P", "-a", "-p", &owner.pid.to_string(), "-Fn"],
            Duration::from_secs(5),
        )?;
        let paths = text
            .lines()
            .filter_map(|line| {
                line.strip_prefix("n/")
                    .map(|value| PathBuf::from(format!("/{value}")))
            })
            .collect::<Vec<_>>();
        self.files.insert(key, (Instant::now(), paths.clone()));
        Ok(paths)
    }

    pub fn agy_log(&mut self, owner: &Process, path: &Path) -> Result<Selection> {
        use std::io::{Read, Seek, SeekFrom};
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let mut file = std::fs::File::open(path)?;
        let metadata = file.metadata()?;
        #[cfg(unix)]
        let identity = (metadata.dev(), metadata.ino());
        #[cfg(not(unix))]
        let identity = (0, 0);
        if self.logs.len() > 128 {
            self.logs.clear();
        }
        let cursor = self
            .logs
            .entry((owner.key(), path.into()))
            .or_insert(LogCursor {
                identity,
                offset: 0,
                selection: Selection::Unseen,
            });
        if cursor.identity != identity || metadata.len() < cursor.offset {
            *cursor = LogCursor {
                identity,
                offset: 0,
                selection: Selection::Unseen,
            };
        }
        let start = cursor
            .offset
            .max(metadata.len().saturating_sub(files::MAX_JSON));
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        file.take(files::MAX_JSON).read_to_end(&mut bytes)?;
        let Some(end) = bytes.iter().rposition(|b| *b == b'\n').map(|i| i + 1) else {
            if bytes.len() as u64 == files::MAX_JSON {
                return Err(invalid("agy log entry exceeds the read limit"));
            }
            return Ok(cursor.selection);
        };
        let skip = if start > cursor.offset {
            cursor.selection = Selection::Unseen;
            bytes
                .iter()
                .position(|b| *b == b'\n')
                .map_or(end, |i| i + 1)
        } else {
            0
        };
        let selection = parse_agy_selection(&String::from_utf8_lossy(&bytes[skip..end]))?;
        if selection != Selection::Unseen {
            cursor.selection = selection;
        }
        cursor.offset = start + end as u64;
        Ok(cursor.selection)
    }
}

pub fn registry_session(
    agent: Agent,
    input: &Value,
    owner: &Process,
) -> Result<Option<(Uuid, PathBuf)>> {
    match agent {
        Agent::Claude => {
            if input.get("pid").and_then(Value::as_u64) != Some(owner.pid as u64) {
                return Ok(None);
            }
            let started = input
                .get("startedAt")
                .and_then(Value::as_u64)
                .ok_or_else(|| invalid("Claude registry has no process timestamp"))?;
            if started.saturating_add(2000) < owner.started_us / 1000 {
                return Ok(None);
            }
            entry(input, "sessionId")
        }
        Agent::Grok => {
            let entries = input
                .as_array()
                .ok_or_else(|| invalid("invalid Grok registry"))?;
            let matches: Vec<_> = entries
                .iter()
                .filter(|value| {
                    value.get("pid").and_then(Value::as_u64) == Some(owner.pid as u64)
                        && value.get("pid_start").and_then(Value::as_u64) == Some(owner.started_us)
                })
                .collect();
            match matches.as_slice() {
                [row] => entry(row, "session_id"),
                [] => Ok(None),
                _ => Err(invalid("ambiguous Grok process registry")),
            }
        }
        _ => Err(invalid("this agent does not use a JSON process registry")),
    }
}

fn entry(value: &Value, key: &str) -> Result<Option<(Uuid, PathBuf)>> {
    let id = value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("registry has no conversation UUID"))?;
    let cwd = value
        .get("cwd")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("registry has no working directory"))?;
    Ok(Some((Uuid::parse_str(id)?, cwd.into())))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Selection {
    #[default]
    Unseen,
    Cleared,
    Selected(Uuid),
}

pub fn agy_selection(log: &str) -> Result<Option<Uuid>> {
    Ok(match parse_agy_selection(log)? {
        Selection::Selected(id) => Some(id),
        _ => None,
    })
}

pub fn parse_agy_selection(log: &str) -> Result<Selection> {
    let mut selected = Selection::Unseen;
    for line in log.lines() {
        let Some((prefix, message)) = line.split_once("] ") else {
            continue;
        };
        if !prefix.starts_with('I')
            || !prefix
                .get(1..5)
                .is_some_and(|s| s.bytes().all(|b| b.is_ascii_digit()))
            || !prefix.contains(".go:")
        {
            continue;
        }
        if let Some(tail) = message
            .strip_prefix("Streaming conversation ")
            .or_else(|| message.strip_prefix("Starting conversation update stream for "))
        {
            if let Some(id) = tail.get(..36).and_then(|text| Uuid::parse_str(text).ok()) {
                selected = Selection::Selected(id);
            }
        } else if let Some(tail) = message.strip_prefix("Full redraw completed ")
            && let Some((_, id)) = tail.split_once(" for conversation ")
        {
            let id = id.trim_start();
            if id.starts_with("(epoch") || id.trim().is_empty() {
                selected = Selection::Cleared;
            } else if let Some(id) = id.get(..36).and_then(|text| Uuid::parse_str(text).ok()) {
                selected = Selection::Selected(id);
            }
        }
    }
    Ok(selected)
}

pub use crate::agents::replay_options;

/// Canonical paths of the agent launchers on PATH. An agent that updates itself
/// moves its launcher, so the list is resolved again after a short while.
fn launchers() -> Vec<(Agent, PathBuf)> {
    type Resolved = Option<(Instant, Vec<(Agent, PathBuf)>)>;
    static LAUNCHERS: std::sync::Mutex<Resolved> = std::sync::Mutex::new(None);
    let mut cached = LAUNCHERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((at, found)) = cached.as_ref()
        && at.elapsed() < Duration::from_secs(30)
    {
        return found.clone();
    }
    let mut found = Vec::new();
    if let Some(path) = std::env::var_os("PATH") {
        for entry in std::env::split_paths(&path).filter(|entry| entry.is_absolute()) {
            for agent in Agent::ALL {
                if let Ok(candidate) = entry.join(agent.name()).canonicalize() {
                    found.push((agent, candidate));
                }
            }
        }
    }
    *cached = Some((Instant::now(), found.clone()));
    found
}

/// Command names that are never an agent.
fn never_an_agent(name: &str) -> bool {
    matches!(
        name.trim_start_matches('-'),
        "zsh" | "bash" | "fish" | "sh" | "login" | "ghostty" | "sshd" | "graveyard"
    )
}

/// Names the agent a process is. An agent's command name is often its version
/// number or its runtime, so the name it was started under decides first.
pub fn detect_agent(process: &Process) -> Option<Agent> {
    let name = process.name.trim_start_matches('-');
    if let Ok(agent) = Agent::parse(name) {
        return Some(agent);
    }
    if never_an_agent(name) {
        return None;
    }
    if let Some(agent) = process
        .argv
        .first()
        .and_then(|value| Path::new(value).file_name())
        .and_then(|value| value.to_str())
        .and_then(|value| Agent::parse(value).ok())
    {
        return Some(agent);
    }
    // A launcher that is a script or symlink runs under another command name.
    let actual = process.executable.canonicalize().ok()?;
    launchers()
        .into_iter()
        .find(|(_, launcher)| *launcher == actual)
        .map(|(agent, _)| agent)
}

/// Reads a process with its arguments, unless its command name rules out an
/// agent. The arguments are what tell an interactive agent from a one-shot run.
pub fn inspect_process(pid: u32) -> Result<Process> {
    let brief = native::brief(pid)?;
    if never_an_agent(&brief.name) {
        native::process_identity(pid)
    } else {
        native::process(pid)
    }
}

/// The interactive agent running in a session, found by walking down from the
/// session's first process. The shallowest agent wins and the walk never looks
/// below it, so an agent's own helpers and one-shot runs are not mistaken for it.
pub fn find_agent(
    root: u32,
    children: &HashMap<u32, Vec<u32>>,
    inspect: impl Fn(u32) -> Result<Process>,
) -> Option<(Agent, Process)> {
    let mut level = vec![root];
    for _ in 0..8 {
        let mut next = Vec::new();
        let mut found = Vec::new();
        for pid in level.iter().take(64) {
            let Ok(process) = inspect(*pid) else {
                continue;
            };
            match detect_agent(&process) {
                Some(agent) => found.push((agent, process)),
                None => next.extend(children.get(pid).into_iter().flatten().copied()),
            }
        }
        if !found.is_empty() {
            // Two agents at one depth, or a one-shot run, is not a session Graveyard can name.
            return match found.as_slice() {
                [(agent, process)] if crate::agents::interactive(*agent, &process.argv) => {
                    found.pop()
                }
                _ => None,
            };
        }
        if next.is_empty() {
            return None;
        }
        level = next;
    }
    None
}

/// What the owned-process sources say about a session's conversation.
#[derive(Debug)]
pub enum Evidence {
    /// A registry, log, or rollout names the conversation.
    Fresh(Box<Capture>),
    /// Only the saved binding vouches for it. There is nothing new to write.
    Saved,
    /// No source names a conversation.
    None,
}

pub fn resolve(
    existing: Option<&Binding>,
    roots: &Roots,
    owner: &Process,
    terminal: &str,
    cwd: &Path,
    cache: &mut Cache,
    children: &HashMap<u32, Vec<u32>>,
) -> Result<Evidence> {
    let agent = detect_agent(owner).ok_or_else(|| invalid("not a supported interactive agent"))?;
    let shell = native::shell_ancestor(owner)?;
    // A binding a lifecycle hook already confirmed for this exact process.
    let confirmed = existing.filter(|b| b.owner_key == owner.key() && b.phase == Phase::Active);
    let mut cleared = false;
    let found = match agent {
        // The UI bridge is the only source for OpenCode.
        Agent::Opencode => None,
        Agent::Claude => read_optional(
            &roots
                .claude
                .join("sessions")
                .join(format!("{}.json", owner.pid)),
        )?
        .map(|value| registry_session(agent, &value, owner))
        .transpose()?
        .flatten(),
        Agent::Grok => read_optional(&roots.grok.join("active_sessions.json"))?
            .map(|value| registry_session(agent, &value, owner))
            .transpose()?
            .flatten(),
        Agent::Agy => {
            let paths = cache.open_files(owner)?;
            let custom = option_value(&owner.argv, "--log-file").map(|p| {
                if Path::new(p).is_absolute() {
                    PathBuf::from(p)
                } else {
                    cwd.join(p)
                }
            });
            let paths: HashSet<_> = paths
                .into_iter()
                .filter(|p| {
                    p.to_str().is_some_and(|s| {
                        s.contains("/antigravity-cli/log/cli-") && s.ends_with(".log")
                    }) || custom.as_ref() == Some(p)
                })
                .collect();
            let mut ids = HashSet::new();
            for path in paths {
                let selection = cache.agy_log(owner, &path)?;
                if selection != Selection::Unseen {
                    ids.insert(selection);
                }
            }
            if ids.len() > 1 {
                return Err(invalid("agy has conflicting process-owned logs"));
            }
            match ids.into_iter().next() {
                Some(Selection::Selected(id)) => Some((id, cwd.into())),
                Some(Selection::Cleared) => {
                    cleared = true;
                    None
                }
                _ => None,
            }
        }
        // A confirmed Codex binding stands until its next hook; otherwise the
        // rollout the process holds open names the conversation.
        Agent::Codex if confirmed.is_some() => None,
        Agent::Codex => {
            let mut paths = cache.open_files(owner)?;
            // A dedicated app-server can own the rollout instead of the TUI.
            for child in children.get(&owner.pid).into_iter().flatten() {
                if let Ok(info) = inspect_process(*child)
                    && info.name == "codex"
                {
                    paths.extend(cache.open_files(&info)?);
                }
            }
            let sessions = roots.codex.join("sessions");
            let ids: HashSet<_> = paths
                .iter()
                .filter(|p| p.starts_with(&sessions))
                .filter_map(|p| {
                    let stem = p.file_stem()?.to_str()?;
                    stem.get(stem.len().checked_sub(36)?..)
                })
                .filter_map(|s| Uuid::parse_str(s).ok())
                .collect();
            if ids.len() > 1 {
                return Err(invalid(
                    "Codex has several loaded conversations; waiting for an exact lifecycle hook",
                ));
            }
            ids.into_iter().next().map(|id| (id, cwd.into()))
        }
    };
    let Some((id, directory)) = found else {
        return Ok(if confirmed.is_some() && !cleared {
            Evidence::Saved
        } else {
            Evidence::None
        });
    };
    // Recheck process identity after reading metadata to defeat PID reuse.
    if native::brief(owner.pid)?.key() != owner.key() {
        return Err(invalid("agent process changed during capture"));
    }
    Ok(Evidence::Fresh(Box::new(Capture {
        session: Session::new(terminal.into(), agent, &id.to_string(), directory)?,
        shell_key: shell.key(),
        owner_key: owner.key(),
        executable: owner.executable.clone(),
        options: replay_options(agent, &owner.argv)?,
    })))
}

fn read_optional(path: &Path) -> Result<Option<Value>> {
    match files::read(path, files::MAX_JSON) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}
fn option_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter().enumerate().find_map(|(i, arg)| {
        if arg == flag {
            args.get(i + 1).map(String::as_str)
        } else {
            arg.strip_prefix(&format!("{flag}="))
        }
    })
}
