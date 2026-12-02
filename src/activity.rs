//! What an agent last reported about its own turn.
//!
//! A lifecycle hook writes one small file per session. The sidebar reads it to
//! tell "working" from "waiting for you" without guessing from the process tree.
//! Only harnesses that report both the start and the end of a turn are trusted
//! here; see [`reports_turns`] and [`trusted`].
use crate::sessions::Agent;
use crate::{Result, files, invalid, reported};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const MAX_NOTE_CHARS: usize = 160;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    /// The agent took a prompt and has not finished its turn.
    Working,
    /// The agent finished its turn. The next move is the person's.
    Waiting,
    /// The agent stopped mid-turn to ask for permission or input.
    Blocked,
}

impl Turn {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Waiting => "waiting",
            Self::Blocked => "blocked",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "working" => Some(Self::Working),
            "waiting" => Some(Self::Waiting),
            "blocked" => Some(Self::Blocked),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Activity {
    pub turn: Turn,
    /// Unix seconds when this turn state began.
    pub since: i64,
    pub note: String,
}

/// Harnesses whose hooks can mark both ends of a turn. For the others the
/// sidebar shows a running tool or nothing, and never claims an agent is waiting.
pub const fn reports_turns(agent: Agent) -> bool {
    matches!(
        agent,
        Agent::Claude | Agent::Codex | Agent::Agy | Agent::Grok
    )
}

fn proof(state: &Path, agent: Agent) -> PathBuf {
    state.join(format!("turns-reported-{}", agent.name()))
}

/// True once this agent's word about its turns can be relied on.
///
/// Claude Code's hooks are all installed together. For the others the hook
/// that ends a turn may not run yet: Codex asks the person to approve each new
/// hook, Grok runs hooks only in a folder it trusts, and an agy that was
/// already running does not have the hook. A start with no end would show the
/// agent as working for ever, so each of them is believed only after it has
/// reported the end of a turn at least once.
pub fn trusted(state: &Path, agent: Agent) -> bool {
    match agent {
        Agent::Claude => true,
        _ => reports_turns(agent) && proof(state, agent).is_file(),
    }
}

/// Notes that `agent` reported the end of a turn. Safe to repeat.
pub fn trust(state: &Path, agent: Agent) {
    if agent != Agent::Claude && reports_turns(agent) && !proof(state, agent).is_file() {
        let _ = std::fs::write(proof(state, agent), b"");
    }
}

/// Maps a hook payload to a turn state. Events that say nothing about the turn map to `None`.
pub fn turn_for_event(agent: Agent, payload: &Value) -> Option<Turn> {
    if !reports_turns(agent) {
        return None;
    }
    if reported::ends_turn(agent, payload) {
        return Some(Turn::Waiting);
    }
    let text = |name: &str| payload.get(name).and_then(Value::as_str).unwrap_or("");
    match (agent, reported::event(payload)) {
        // agy reports before every model call, and a new session with nothing asked yet.
        (Agent::Agy, "PreInvocation") => Some(Turn::Working),
        (Agent::Agy, "SessionStart") => Some(Turn::Waiting),
        (Agent::Agy, _) => None,
        // A finished tool means a granted permission is behind the agent.
        (_, "UserPromptSubmit" | "PostToolUse") => Some(Turn::Working),
        // Grok tells a turn that was interrupted or failed from one that finished.
        (Agent::Grok, "StopCancelled" | "StopFailure") => Some(Turn::Waiting),
        // Compaction restarts the session in the middle of a turn.
        (_, "SessionStart") if text("source") != "compact" => Some(Turn::Waiting),
        // Only a request for permission or input stops a turn. The reminder that
        // the agent is idle arrives while it is already waiting.
        (_, "Notification")
            if !matches!(text("notification_type"), "idle_prompt" | "auth_success")
                && !text("message").contains("waiting for your input") =>
        {
            Some(Turn::Blocked)
        }
        _ => None,
    }
}

fn path(state: &Path, key: &str) -> Option<PathBuf> {
    let id = Uuid::parse_str(key.trim()).ok()?;
    Some(state.join("activity").join(id.to_string()))
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

/// Records a turn state. Repeating the current state keeps its original start time.
pub fn record(state: &Path, key: &str, turn: Turn, note: &str) -> Result<()> {
    let path = path(state, key).ok_or_else(|| invalid("activity requires a session UUID"))?;
    let since = load(state, key)
        .filter(|current| current.turn == turn)
        .map_or_else(now, |current| current.since);
    let note: String = note
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_NOTE_CHARS)
        .collect();
    let body = format!("{}\t{since}\t{}\n", turn.as_str(), note.trim());
    files::write_cache(&path, body.as_bytes())?;
    Ok(())
}

pub fn load(state: &Path, key: &str) -> Option<Activity> {
    let bytes = files::read(&path(state, key)?, 4096).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let mut fields = text.trim_end_matches('\n').splitn(3, '\t');
    let turn = Turn::parse(fields.next()?)?;
    let since = fields.next()?.parse().ok()?;
    Some(Activity {
        turn,
        since,
        note: fields.next().unwrap_or("").to_owned(),
    })
}

pub fn forget(state: &Path, key: &str) {
    if let Some(path) = path(state, key) {
        let _ = std::fs::remove_file(path);
    }
}
