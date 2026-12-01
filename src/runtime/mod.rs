//! Cross-harness Parent ↔ Child agent orchestration, reviewer loops, and SQLite IPC.

pub mod launch;
pub mod mcp;
pub mod pty;

pub use launch::*;
pub use mcp::*;
pub use pty::*;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use clap::ValueEnum;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use crate::sessions::{Agent, Store, canonical_terminal_key};
use crate::{Result, invalid};

static TASK_ID_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum TaskRole {
    Reviewer,
    Worker,
    Advisor,
}

impl TaskRole {
    pub const ALL: [Self; 3] = [Self::Reviewer, Self::Worker, Self::Advisor];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reviewer => "reviewer",
            Self::Worker => "worker",
            Self::Advisor => "advisor",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "worker" => Self::Worker,
            "advisor" => Self::Advisor,
            _ => Self::Reviewer,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Reviewer => "Reviewer",
            Self::Worker => "Worker",
            Self::Advisor => "Advisor",
        }
    }

    pub fn short_badge(self) -> &'static str {
        match self {
            Self::Reviewer => "REV",
            Self::Worker => "WRK",
            Self::Advisor => "ADV",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Reviewer => Self::Worker,
            Self::Worker => Self::Advisor,
            Self::Advisor => Self::Reviewer,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Reviewer => Self::Advisor,
            Self::Worker => Self::Reviewer,
            Self::Advisor => Self::Worker,
        }
    }

    pub fn default_goal(self) -> &'static str {
        match self {
            Self::Reviewer => {
                "Review the current git diff, recent changes, and tests in this workspace. Identify bugs, race conditions, or missing edge cases, and coordinate with the parent agent until all issues are resolved and approved."
            }
            Self::Worker => {
                "Execute the delegated implementation task in this workspace, run relevant tests, and report the changes back to the parent agent."
            }
            Self::Advisor => {
                "Analyze the codebase and problem from a second-opinion perspective and reply to the parent agent with concrete architectural recommendations."
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ReplyVerdict {
    #[value(alias = "changes")]
    ChangesRequested,
    #[value(alias = "lgtm")]
    Approved,
    Done,
    Comment,
}

impl ReplyVerdict {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "changes_requested" | "changes" => Self::ChangesRequested,
            "approved" | "lgtm" => Self::Approved,
            "done" => Self::Done,
            _ => Self::Comment,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ChangesRequested => "changes_requested",
            Self::Approved => "approved",
            Self::Done => "done",
            Self::Comment => "comment",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Approved | Self::Done)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskStatus {
    WaitingChild,
    WaitingParent,
    ChangesRequested,
    Approved,
    Done,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WaitingChild => "waiting_child",
            Self::WaitingParent => "waiting_parent",
            Self::ChangesRequested => "changes_requested",
            Self::Approved => "approved",
            Self::Done => "done",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "waiting_parent" => Self::WaitingParent,
            "changes_requested" => Self::ChangesRequested,
            "approved" => Self::Approved,
            "done" => Self::Done,
            _ => Self::WaitingChild,
        }
    }

    pub fn badge(self) -> &'static str {
        match self {
            Self::WaitingChild => "⇄ WORKING",
            Self::WaitingParent => "⇄ WAITING",
            Self::ChangesRequested => "▲ CHANGES REQ",
            Self::Approved => "✓ APPROVED",
            Self::Done => "✓ DONE",
        }
    }

    pub fn is_completed(self) -> bool {
        matches!(self, Self::Approved | Self::Done)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskMessage {
    pub seq: i64,
    pub task_id: String,
    pub sender: String,
    pub sender_agent: String,
    pub verdict: String,
    pub body: String,
    pub round: u32,
    pub created_at: i64,
}

impl TaskMessage {
    pub fn to_json(&self) -> Value {
        json!({
            "seq": self.seq,
            "task_id": self.task_id,
            "sender": self.sender,
            "sender_agent": self.sender_agent,
            "verdict": self.verdict,
            "body": self.body,
            "round": self.round,
            "created_at": self.created_at,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub task_id: String,
    pub parent_terminal_key: String,
    pub child_terminal_key: String,
    pub parent_agent: Option<Agent>,
    pub child_agent: Agent,
    pub role: TaskRole,
    pub goal: String,
    pub status: TaskStatus,
    pub round: u32,
    pub cwd: PathBuf,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_message: Option<TaskMessage>,
}

impl Task {
    pub fn to_json(&self, messages: Option<&[TaskMessage]>) -> Value {
        let mut obj = json!({
            "task_id": self.task_id,
            "parent_terminal_key": self.parent_terminal_key,
            "child_terminal_key": self.child_terminal_key,
            "parent_agent": self.parent_agent.map(Agent::name),
            "child_agent": self.child_agent.name(),
            "role": self.role.as_str(),
            "goal": self.goal,
            "status": self.status.as_str(),
            "round": self.round,
            "cwd": self.cwd,
            "created_at": self.created_at,
            "updated_at": self.updated_at,
            "last_message": self.last_message.as_ref().map(TaskMessage::to_json),
        });
        if let Some(msgs) = messages {
            obj["messages"] = Value::Array(msgs.iter().map(TaskMessage::to_json).collect());
        }
        obj
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn generate_task_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seq = TASK_ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = u64::from(std::process::id());
    let mix = nanos
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(pid.rotate_left(17))
        .wrapping_add(seq);
    format!("t-{:08x}", (mix as u32) ^ ((mix >> 32) as u32))
}

pub fn generate_synthetic_terminal_key() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seq = TASK_ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = u64::from(std::process::id());
    let hi = nanos
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(pid.rotate_left(21));
    let lo = nanos
        .rotate_left(31)
        .wrapping_mul(0xBF58_476D_1CE4_E5B9)
        .wrapping_add(seq);
    format!(
        "{:08x}-{:04x}-4{:03x}-8{:03x}-{:012x}",
        (hi >> 32) as u32,
        ((hi >> 16) & 0xffff) as u16,
        (hi & 0x0fff) as u16,
        ((lo >> 48) & 0x0fff) as u16,
        lo & 0xffff_ffff_ffff
    )
}

pub fn recommended_child_agent(parent: Option<Agent>) -> Agent {
    match parent {
        Some(Agent::Codex) => Agent::Claude,
        Some(Agent::Claude | Agent::Grok | Agent::Agy | Agent::Opencode) | None => Agent::Codex,
    }
}

fn sanitize_text(input: &str, max_chars: usize) -> String {
    input
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

#[allow(clippy::too_many_arguments)]
pub fn create_task(
    store: &Store,
    task_id: &str,
    parent_terminal_key: &str,
    child_terminal_key: &str,
    parent_agent: Option<Agent>,
    child_agent: Agent,
    role: TaskRole,
    goal: &str,
    cwd: &Path,
) -> Result<(Task, i64)> {
    let clean_goal = sanitize_text(goal, 8192);
    if clean_goal.is_empty() {
        return Err(invalid("task goal/prompt must not be empty"));
    }
    let parent_key = canonical_terminal_key(parent_terminal_key);
    let child_key = canonical_terminal_key(child_terminal_key);
    let now = unix_now();
    let parent_agent_str = parent_agent.map(Agent::name).unwrap_or("shell");
    let cwd_str = cwd
        .to_str()
        .ok_or_else(|| invalid("task working directory is not valid UTF-8"))?;

    let db = store
        .connect(true)?
        .ok_or_else(|| invalid("state database unavailable"))?;
    db.execute("BEGIN IMMEDIATE", [])?;
    let res = (|| -> Result<i64> {
        db.execute(
            "INSERT INTO tasks (
                task_id, parent_terminal_key, child_terminal_key, parent_agent, child_agent,
                role, goal, status, round, cwd, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, ?9, ?10, ?10)",
            params![
                task_id,
                parent_key,
                child_key,
                parent_agent.map(Agent::name).unwrap_or(""),
                child_agent.name(),
                role.as_str(),
                clean_goal,
                TaskStatus::WaitingChild.as_str(),
                cwd_str,
                now,
            ],
        )?;
        db.execute(
            "INSERT INTO task_messages (
                task_id, sender, sender_agent, verdict, body, round, created_at
            ) VALUES (?1, 'parent', ?2, '', ?3, 1, ?4)",
            params![task_id, parent_agent_str, clean_goal, now],
        )?;
        Ok(db.last_insert_rowid())
    })();
    match res {
        Ok(seq) => {
            db.execute("COMMIT", [])?;
            let msg = TaskMessage {
                seq,
                task_id: task_id.to_owned(),
                sender: "parent".into(),
                sender_agent: parent_agent_str.into(),
                verdict: String::new(),
                body: clean_goal.clone(),
                round: 1,
                created_at: now,
            };
            Ok((
                Task {
                    task_id: task_id.to_owned(),
                    parent_terminal_key: parent_key,
                    child_terminal_key: child_key,
                    parent_agent,
                    child_agent,
                    role,
                    goal: clean_goal,
                    status: TaskStatus::WaitingChild,
                    round: 1,
                    cwd: cwd.to_path_buf(),
                    created_at: now,
                    updated_at: now,
                    last_message: Some(msg),
                },
                seq,
            ))
        }
        Err(e) => {
            let _ = db.execute("ROLLBACK", []);
            Err(e)
        }
    }
}

pub fn record_parent_message(store: &Store, task_id: &str, body: &str) -> Result<(Task, i64)> {
    let clean_body = sanitize_text(body, 16384);
    if clean_body.is_empty() {
        return Err(invalid("message body must not be empty"));
    }
    let now = unix_now();
    let db = store
        .connect(true)?
        .ok_or_else(|| invalid("state database unavailable"))?;
    db.execute("BEGIN IMMEDIATE", [])?;
    let res = (|| -> Result<i64> {
        let (parent_agent_str, current_round): (String, u32) = db
            .query_row(
                "SELECT parent_agent, round FROM tasks WHERE task_id = ?1",
                params![task_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| invalid(format!("unknown task: {task_id}")))?;

        // Idempotency guard: if the parent retries the exact same message after a wait timeout,
        // do not duplicate the message or overwrite an already-arrived child reply.
        let mut last_stmt = db.prepare(
            "SELECT seq, sender, body FROM task_messages WHERE task_id = ?1 ORDER BY seq DESC LIMIT 2",
        )?;
        let recent: Vec<(i64, String, String)> = last_stmt
            .query_map(params![task_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(last_stmt);
        if let Some((last_seq, last_sender, last_body)) = recent.first() {
            if last_sender == "parent" && last_body == &clean_body {
                return Ok(*last_seq);
            }
            if last_sender == "child"
                && let Some((prev_seq, prev_sender, prev_body)) = recent.get(1)
                && prev_sender == "parent"
                && prev_body == &clean_body
            {
                return Ok(*prev_seq);
            }
        }

        let next_round = current_round.saturating_add(1);
        let sender_agent = if parent_agent_str.is_empty() {
            "parent".to_owned()
        } else {
            parent_agent_str
        };
        db.execute(
            "UPDATE tasks SET status = ?1, round = ?2, updated_at = ?3 WHERE task_id = ?4",
            params![TaskStatus::WaitingChild.as_str(), next_round, now, task_id],
        )?;
        db.execute(
            "INSERT INTO task_messages (
                task_id, sender, sender_agent, verdict, body, round, created_at
            ) VALUES (?1, 'parent', ?2, '', ?3, ?4, ?5)",
            params![task_id, sender_agent, clean_body, next_round, now],
        )?;
        Ok(db.last_insert_rowid())
    })();
    match res {
        Ok(seq) => {
            db.execute("COMMIT", [])?;
            let (task, _) = get_task(store, task_id)?
                .ok_or_else(|| invalid(format!("unknown task: {task_id}")))?;
            Ok((task, seq))
        }
        Err(e) => {
            let _ = db.execute("ROLLBACK", []);
            Err(e)
        }
    }
}

pub fn record_child_reply(
    store: &Store,
    task_id: &str,
    verdict: ReplyVerdict,
    body: &str,
) -> Result<(Task, i64)> {
    let clean_body = sanitize_text(body, 16384);
    if clean_body.is_empty() {
        return Err(invalid("reply message body must not be empty"));
    }
    let now = unix_now();
    let next_status = match verdict {
        ReplyVerdict::ChangesRequested => TaskStatus::ChangesRequested,
        ReplyVerdict::Approved => TaskStatus::Approved,
        ReplyVerdict::Done => TaskStatus::Done,
        ReplyVerdict::Comment => TaskStatus::WaitingParent,
    };
    let db = store
        .connect(true)?
        .ok_or_else(|| invalid("state database unavailable"))?;
    db.execute("BEGIN IMMEDIATE", [])?;
    let res = (|| -> Result<i64> {
        let (child_agent_str, round): (String, u32) = db
            .query_row(
                "SELECT child_agent, round FROM tasks WHERE task_id = ?1",
                params![task_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| invalid(format!("unknown task: {task_id}")))?;

        // Idempotency guard: if the child retries the exact same reply after a bash timeout,
        // do not duplicate the row or clobber a newer parent round that arrived in the meantime.
        let mut last_stmt = db.prepare(
            "SELECT seq, sender, verdict, body FROM task_messages WHERE task_id = ?1 ORDER BY seq DESC LIMIT 2",
        )?;
        let recent: Vec<(i64, String, String, String)> = last_stmt
            .query_map(params![task_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(last_stmt);
        if let Some((last_seq, last_sender, last_verdict, last_body)) = recent.first() {
            if last_sender == "child"
                && last_verdict == verdict.as_str()
                && last_body == &clean_body
            {
                return Ok(*last_seq);
            }
            if last_sender == "parent"
                && let Some((prev_seq, prev_sender, prev_verdict, prev_body)) = recent.get(1)
                && prev_sender == "child"
                && prev_verdict == verdict.as_str()
                && prev_body == &clean_body
            {
                return Ok(*prev_seq);
            }
        }

        db.execute(
            "UPDATE tasks SET status = ?1, updated_at = ?2 WHERE task_id = ?3",
            params![next_status.as_str(), now, task_id],
        )?;
        db.execute(
            "INSERT INTO task_messages (
                task_id, sender, sender_agent, verdict, body, round, created_at
            ) VALUES (?1, 'child', ?2, ?3, ?4, ?5, ?6)",
            params![
                task_id,
                child_agent_str,
                verdict.as_str(),
                clean_body,
                round,
                now
            ],
        )?;
        Ok(db.last_insert_rowid())
    })();
    match res {
        Ok(seq) => {
            db.execute("COMMIT", [])?;
            let (task, _) = get_task(store, task_id)?
                .ok_or_else(|| invalid(format!("unknown task: {task_id}")))?;
            Ok((task, seq))
        }
        Err(e) => {
            let _ = db.execute("ROLLBACK", []);
            Err(e)
        }
    }
}

pub fn list_tasks(store: &Store) -> Result<Vec<Task>> {
    let Some(db) = store.connect(false)? else {
        return Ok(Vec::new());
    };
    let has_table: bool = db.query_row(
        "SELECT count(*)>0 FROM sqlite_master WHERE type='table' AND name='tasks'",
        [],
        |row| row.get(0),
    )?;
    if !has_table {
        return Ok(Vec::new());
    }
    let mut stmt = db.prepare(
        "SELECT
            t.task_id, t.parent_terminal_key, t.child_terminal_key, t.parent_agent, t.child_agent,
            t.role, t.goal, t.status, t.round, t.cwd, t.created_at, t.updated_at,
            m.seq, m.sender, m.sender_agent, m.verdict, m.body, m.round, m.created_at
         FROM tasks t
         LEFT JOIN task_messages m ON m.seq = (
            SELECT MAX(seq) FROM task_messages WHERE task_id = t.task_id
         )
         ORDER BY t.updated_at DESC, COALESCE(m.seq, 0) DESC, t.rowid DESC",
    )?;
    let rows = stmt.query_map([], |row| {
        let task_id: String = row.get(0)?;
        let parent_key: String = row.get(1)?;
        let child_key: String = row.get(2)?;
        let parent_agent_str: String = row.get(3)?;
        let child_agent_str: String = row.get(4)?;
        let role_str: String = row.get(5)?;
        let goal: String = row.get(6)?;
        let status_str: String = row.get(7)?;
        let round: u32 = row.get(8)?;
        let cwd_str: String = row.get(9)?;
        let created_at: i64 = row.get(10)?;
        let updated_at: i64 = row.get(11)?;
        let msg_seq: Option<i64> = row.get(12)?;
        let last_message = if let Some(seq) = msg_seq {
            Some(TaskMessage {
                seq,
                task_id: task_id.clone(),
                sender: row.get(13)?,
                sender_agent: row.get(14)?,
                verdict: row.get(15)?,
                body: row.get(16)?,
                round: row.get(17)?,
                created_at: row.get(18)?,
            })
        } else {
            None
        };
        Ok((
            task_id,
            parent_key,
            child_key,
            parent_agent_str,
            child_agent_str,
            role_str,
            goal,
            status_str,
            round,
            cwd_str,
            created_at,
            updated_at,
            last_message,
        ))
    })?;
    let mut out = Vec::new();
    for r in rows {
        let (
            task_id,
            parent_terminal_key,
            child_terminal_key,
            parent_agent_str,
            child_agent_str,
            role_str,
            goal,
            status_str,
            round,
            cwd_str,
            created_at,
            updated_at,
            last_message,
        ) = r?;
        let parent_agent = if parent_agent_str.is_empty() {
            None
        } else {
            Agent::parse(&parent_agent_str).ok()
        };
        let Ok(child_agent) = Agent::parse(&child_agent_str) else {
            continue;
        };
        out.push(Task {
            task_id,
            parent_terminal_key,
            child_terminal_key,
            parent_agent,
            child_agent,
            role: TaskRole::parse(&role_str),
            goal,
            status: TaskStatus::parse(&status_str),
            round,
            cwd: PathBuf::from(cwd_str),
            created_at,
            updated_at,
            last_message,
        });
    }
    Ok(out)
}

pub fn get_task(store: &Store, task_id: &str) -> Result<Option<(Task, Vec<TaskMessage>)>> {
    let tasks = list_tasks(store)?;
    let Some(task) = tasks.into_iter().find(|t| t.task_id == task_id) else {
        return Ok(None);
    };
    let Some(db) = store.connect(false)? else {
        return Ok(Some((task, Vec::new())));
    };
    let mut stmt = db.prepare(
        "SELECT seq, task_id, sender, sender_agent, verdict, body, round, created_at
         FROM task_messages
         WHERE task_id = ?1
         ORDER BY seq ASC",
    )?;
    let rows = stmt.query_map(params![task_id], |row| {
        Ok(TaskMessage {
            seq: row.get(0)?,
            task_id: row.get(1)?,
            sender: row.get(2)?,
            sender_agent: row.get(3)?,
            verdict: row.get(4)?,
            body: row.get(5)?,
            round: row.get(6)?,
            created_at: row.get(7)?,
        })
    })?;
    let mut messages = Vec::new();
    for m in rows {
        messages.push(m?);
    }
    Ok(Some((task, messages)))
}

mod caller;
pub use caller::*;

/// Waits for a Child reply after `after_seq`, returning either the formatted reply or a recoverable wait-timeout guidance message.
pub fn wait_or_timeout_for_parent(
    store: &Store,
    exe: &Path,
    task: Task,
    after_seq: i64,
    timeout: Duration,
) -> Result<String> {
    match wait_for_turn(store, &task.task_id, after_seq, "child", timeout) {
        Ok((updated, reply)) => Ok(format_reply_for_parent_with_cmd(
            exe,
            &store.directory,
            &updated,
            &reply,
        )),
        Err(_) => {
            let latest_task = get_task(store, &task.task_id)?
                .map(|(t, _)| t)
                .unwrap_or(task);
            Ok(format_wait_timeout(
                exe,
                &store.directory,
                &latest_task,
                "child",
            ))
        }
    }
}

/// Waits for a Parent revision after `after_seq`, returning either the formatted update or a recoverable wait-timeout guidance message.
pub fn wait_or_timeout_for_child(
    store: &Store,
    exe: &Path,
    task: Task,
    after_seq: i64,
    timeout: Duration,
) -> Result<String> {
    match wait_for_turn(store, &task.task_id, after_seq, "parent", timeout) {
        Ok((updated, reply)) => Ok(format_ask_for_child_with_cmd(
            exe,
            &store.directory,
            &updated,
            &reply,
        )),
        Err(_) => {
            let latest_task = get_task(store, &task.task_id)?
                .map(|(t, _)| t)
                .unwrap_or(task);
            Ok(format_wait_timeout(
                exe,
                &store.directory,
                &latest_task,
                "parent",
            ))
        }
    }
}

/// Claims the earliest child reply among `task_ids` that a previous multi-task wait has not returned.
fn claim_earliest_unreturned_child(
    store: &Store,
    task_ids: &[String],
) -> Result<Option<TaskMessage>> {
    if task_ids.is_empty() {
        return Ok(None);
    }
    let db = store
        .connect(true)?
        .ok_or_else(|| invalid("state database unavailable"))?;
    let placeholders = std::iter::repeat_n("?", task_ids.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT seq, task_id, sender, sender_agent, verdict, body, round, created_at
         FROM task_messages
         WHERE sender = 'child' AND fanout_returned = 0 AND task_id IN ({placeholders})
         ORDER BY seq ASC
         LIMIT 1"
    );
    db.execute("BEGIN IMMEDIATE", [])?;
    let claimed = (|| -> Result<Option<TaskMessage>> {
        let msg = db
            .query_row(&sql, rusqlite::params_from_iter(task_ids), |row| {
                Ok(TaskMessage {
                    seq: row.get(0)?,
                    task_id: row.get(1)?,
                    sender: row.get(2)?,
                    sender_agent: row.get(3)?,
                    verdict: row.get(4)?,
                    body: row.get(5)?,
                    round: row.get(6)?,
                    created_at: row.get(7)?,
                })
            })
            .optional()?;
        let Some(msg) = msg else {
            return Ok(None);
        };
        db.execute(
            "UPDATE task_messages SET fanout_returned = 1 WHERE seq = ?1",
            params![msg.seq],
        )?;
        Ok(Some(msg))
    })();
    match claimed {
        Ok(msg) => {
            db.execute("COMMIT", [])?;
            Ok(msg)
        }
        Err(err) => {
            let _ = db.execute("ROLLBACK", []);
            Err(err)
        }
    }
}

/// Waits across several tasks and returns the earliest child reply not already handed back.
/// A later call returns a different reply. Single-task waits do not use this cursor.
pub fn wait_for_fanout_formatted(
    store: &Store,
    exe: &Path,
    task_ids: &[String],
    timeout: Duration,
) -> Result<String> {
    if task_ids.len() < 2 {
        return Err(invalid(
            "a multi-task wait needs at least two task ids; pass one task to the single-task wait",
        ));
    }
    let started = Instant::now();
    loop {
        if let Some(msg) = claim_earliest_unreturned_child(store, task_ids)? {
            let (task, _) = get_task(store, &msg.task_id)?
                .ok_or_else(|| invalid(format!("unknown task: {}", msg.task_id)))?;
            return Ok(format_reply_for_parent_with_cmd(
                exe,
                &store.directory,
                &task,
                &msg,
            ));
        }
        if started.elapsed() >= timeout {
            for task_id in task_ids {
                if let Some((task, _)) = get_task(store, task_id)? {
                    return Ok(format_wait_timeout(exe, &store.directory, &task, "child"));
                }
            }
            return Err(invalid("unknown task"));
        }
        std::thread::sleep(Duration::from_millis(220));
    }
}

/// Waits for the peer (`expected_sender` = `"child"` or `"parent"`) to respond (or returns its latest message immediately),
/// falling back to a recoverable wait-timeout guidance message if the timeout elapses.
pub fn wait_for_peer_formatted(
    store: &Store,
    exe: &Path,
    task_id: &str,
    expected_sender: &str,
    timeout: Duration,
) -> Result<String> {
    match wait_for_peer_or_latest(store, task_id, expected_sender, timeout) {
        Ok((updated, msg)) => {
            if expected_sender == "child" {
                Ok(format_reply_for_parent_with_cmd(
                    exe,
                    &store.directory,
                    &updated,
                    &msg,
                ))
            } else {
                Ok(format_ask_for_child_with_cmd(
                    exe,
                    &store.directory,
                    &updated,
                    &msg,
                ))
            }
        }
        Err(_) => {
            let (latest_task, _) = get_task(store, task_id)?
                .ok_or_else(|| invalid(format!("unknown task: {task_id}")))?;
            Ok(format_wait_timeout(
                exe,
                &store.directory,
                &latest_task,
                expected_sender,
            ))
        }
    }
}
