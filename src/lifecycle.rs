//! Durable lifecycle and exclusive resume claims, independent of terminal APIs.
//!
//! Every phase change is one guarded statement or one immediate transaction. A
//! caller states the phase and owner it observed; the write applies only when the
//! row still matches, so a slow observer cannot undo a newer fact.
use crate::sessions::{
    Agent, Session, SessionId, Store, canonical_terminal_key, persist_session, session_from_row,
};
use crate::{FaultKind, Result, fault, invalid};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// The exact conversation was observed in a live agent.
    Active,
    /// A resume was launched and its conversation is not acknowledged yet.
    Claim,
    /// Something needs a person. The saved identity is kept.
    Attention,
    /// The agent exited or the session was closed on purpose.
    Retired,
    /// A person asked for another resume attempt.
    Retry,
}

impl Phase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Claim => "claim",
            Self::Attention => "attention",
            Self::Retired => "retired",
            Self::Retry => "retry",
        }
    }

    pub fn parse(text: &str) -> Result<Self> {
        match text {
            "active" => Ok(Self::Active),
            "claim" => Ok(Self::Claim),
            "attention" => Ok(Self::Attention),
            "retired" => Ok(Self::Retired),
            "retry" => Ok(Self::Retry),
            _ => Err(invalid(
                "unknown lifecycle state; refusing automatic recovery",
            )),
        }
    }

    /// A resume may start from these phases.
    pub const fn resumable(self) -> bool {
        matches!(self, Self::Active | Self::Retry)
    }
}

impl std::fmt::Display for Phase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Binding {
    pub session: Session,
    pub shell_key: String,
    pub owner_key: String,
    pub executable: PathBuf,
    pub options: Vec<String>,
    pub phase: Phase,
    pub reason: String,
    /// Process that launched the resume this row is waiting on. Empty outside a claim.
    pub claimant: String,
    /// Unix seconds of the last capture or claim.
    pub changed_at: i64,
}

#[derive(Clone, Debug)]
pub struct Capture {
    pub session: Session,
    pub shell_key: String,
    pub owner_key: String,
    pub executable: PathBuf,
    pub options: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureOutcome {
    Stored,
    /// The row already says exactly this. Nothing was written.
    Unchanged,
    /// The owner is a process this terminal already retired.
    IgnoredRetired,
    /// A newer observation from the same owner was already applied.
    IgnoredStale,
    /// A resumed agent reported another conversation. The saved identity was kept.
    Mismatch,
}

impl CaptureOutcome {
    pub const fn captured(self) -> bool {
        matches!(self, Self::Stored | Self::Unchanged)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Nothing,
    Launch,
}

/// The agent a claim waits for after a person handed the session over: that
/// agent's conversation, in place of the saved one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Successor {
    pub agent: Agent,
    /// The conversation it is asked to reopen. `None` when it starts a new
    /// one, which is then the first one it reports.
    pub conversation: Option<SessionId>,
}

impl Successor {
    /// True when a reported conversation is the one this claim waits for.
    fn is(&self, agent: Agent, session_id: &str) -> bool {
        self.agent == agent
            && self
                .conversation
                .as_ref()
                .is_none_or(|expected| expected.as_str() == session_id)
    }
}

/// Who a claim waits for, when that is not the saved conversation. A row
/// lives from the claim that names a successor to the next claim on the same
/// session or to the successor's first report, whichever comes first.
///
/// The table was added after the first release. It does not change what an
/// older build reads, so the schema version stays, and it is created on the
/// first write that needs it.
pub(crate) const SUCCESSORS: &str = "
    CREATE TABLE IF NOT EXISTS successors (
        terminal_key TEXT PRIMARY KEY,
        agent TEXT NOT NULL,
        session_id TEXT NOT NULL DEFAULT ''
    );
";

/// The successor the claim on `key` waits for, if it names one.
fn successor(tx: &rusqlite::Transaction<'_>, key: &str) -> Result<Option<Successor>> {
    tx.execute_batch(SUCCESSORS)?;
    read_successor(tx, key)
}

/// Reads the successor of `key` from a store that has the table.
fn read_successor(db: &rusqlite::Connection, key: &str) -> Result<Option<Successor>> {
    let row = db
        .query_row(
            "SELECT agent,session_id FROM successors WHERE terminal_key=?1",
            [key],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?;
    row.map(|(agent, id)| {
        let agent = Agent::parse(&agent)?;
        let conversation = (!id.is_empty())
            .then(|| SessionId::new(agent, &id))
            .transpose()?;
        Ok(Successor {
            agent,
            conversation,
        })
    })
    .transpose()
}

/// The row state a caller observed before asking for a transition.
#[derive(Clone, Copy, Debug)]
pub struct Seen<'a> {
    pub owner: &'a str,
    pub phase: Phase,
}

impl Binding {
    pub fn seen(&self) -> Seen<'_> {
        Seen {
            owner: &self.owner_key,
            phase: self.phase,
        }
    }
}

const BINDING_COLUMNS: &str = "s.terminal_key,s.agent,s.session_id,s.cwd,r.shell_key,r.owner_key,\
     r.executable,r.options_json,r.phase,r.reason,r.claim_shell,r.seen_at";

struct Row {
    key: String,
    agent: String,
    session_id: String,
    cwd: String,
    shell_key: String,
    owner_key: String,
    executable: String,
    options: String,
    phase: String,
    reason: String,
    claimant: String,
    changed_at: i64,
}

fn read_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        key: row.get(0)?,
        agent: row.get(1)?,
        session_id: row.get(2)?,
        cwd: row.get(3)?,
        shell_key: row.get(4)?,
        owner_key: row.get(5)?,
        executable: row.get(6)?,
        options: row.get(7)?,
        phase: row.get(8)?,
        reason: row.get(9)?,
        claimant: row.get(10)?,
        changed_at: row.get(11)?,
    })
}

fn binding_from(row: Row) -> Result<Binding> {
    let session = session_from_row(row.key, &row.agent, &row.session_id, row.cwd)?;
    let options: Vec<String> = serde_json::from_str(&row.options)?;
    crate::agents::validate_options(session.agent, &options)?;
    let executable = PathBuf::from(row.executable);
    if !executable.is_absolute() {
        return Err(invalid("saved executable is not absolute"));
    }
    Ok(Binding {
        session,
        shell_key: row.shell_key,
        owner_key: row.owner_key,
        executable,
        options,
        phase: Phase::parse(&row.phase)?,
        reason: row.reason,
        claimant: row.claimant,
        changed_at: row.changed_at,
    })
}

/// Saved rows this build can no longer use, with the reason. They stay on disk.
pub type Unreadable = Vec<(String, String)>;

impl Store {
    /// Every usable binding. A row that fails validation is skipped, not fatal.
    pub fn bindings(&self) -> Result<Vec<Binding>> {
        Ok(self.bindings_checked()?.0)
    }

    /// Bindings plus the saved rows that failed validation.
    pub fn bindings_checked(&self) -> Result<(Vec<Binding>, Unreadable)> {
        let Some(db) = self.connect(false)? else {
            return Ok(Default::default());
        };
        let mut statement = db.prepare(&format!(
            "SELECT {BINDING_COLUMNS} FROM sessions s JOIN runtime r \
             ON r.terminal_key=s.terminal_key ORDER BY s.terminal_key"
        ))?;
        let rows = statement.query_map([], read_row)?;
        let mut bindings = Vec::new();
        let mut unreadable = Vec::new();
        for row in rows {
            let row = row?;
            let key = row.key.clone();
            match binding_from(row) {
                Ok(binding) => bindings.push(binding),
                Err(error) => unreadable.push((key, error.to_string())),
            }
        }
        Ok((bindings, unreadable))
    }

    pub fn binding(&self, key: &str) -> Result<Option<Binding>> {
        let Some(db) = self.connect(false)? else {
            return Ok(None);
        };
        let row = db
            .query_row(
                &format!(
                    "SELECT {BINDING_COLUMNS} FROM sessions s JOIN runtime r \
                     ON r.terminal_key=s.terminal_key WHERE s.terminal_key=?1"
                ),
                [canonical_terminal_key(key)],
                read_row,
            )
            .optional()?;
        row.map(binding_from).transpose()
    }

    pub fn capture(&self, capture: &Capture) -> Result<CaptureOutcome> {
        self.capture_observed(capture, None)
    }

    pub fn capture_observed(&self, capture: &Capture, tick: Option<u64>) -> Result<CaptureOutcome> {
        capture.session.validate()?;
        let terminal_key = canonical_terminal_key(&capture.session.terminal_key);
        crate::agents::validate_options(capture.session.agent, &capture.options)?;
        let executable = capture
            .executable
            .to_str()
            .filter(|_| capture.executable.is_absolute())
            .ok_or_else(|| invalid("agent executable must be an absolute UTF-8 path"))?;
        let options = serde_json::to_string(&capture.options)?;
        let mut db = self
            .connect(true)?
            .ok_or_else(|| invalid("state unavailable"))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = tx
            .query_row(
                "SELECT r.phase,r.owner_key,r.shell_key,r.executable,r.options_json,r.claim_shell,\
                 s.agent,s.session_id,s.cwd FROM runtime r JOIN sessions s \
                 ON s.terminal_key=r.terminal_key WHERE r.terminal_key=?1",
                [&terminal_key],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, String>(8)?,
                    ))
                },
            )
            .optional()?;
        if let Some((phase, owner, ..)) = &current
            && phase == Phase::Retired.as_str()
            && owner == &capture.owner_key
        {
            return Ok(CaptureOutcome::IgnoredRetired);
        }
        if let Some(tick) = tick
            && !accept_observation(&tx, &terminal_key, &capture.owner_key, tick)?
        {
            return Ok(CaptureOutcome::IgnoredStale);
        }
        let session_id = capture.session.session_id.to_string();
        // A person handed this session to another agent. The claim then waits
        // for that agent's conversation, not the saved one, and the saved one
        // is replaced only now, when the new one is reported.
        let handed_over = current
            .as_ref()
            .is_some_and(|(phase, ..)| phase == Phase::Claim.as_str())
            && successor(&tx, &terminal_key)?
                .is_some_and(|successor| successor.is(capture.session.agent, &session_id));
        if let Some((phase, _, _, _, _, claimant, agent, id, _)) = &current
            && matches!(phase.as_str(), "claim" | "attention")
            && !claimant.is_empty()
            && (agent != capture.session.agent.name() || id != &session_id)
            && !handed_over
        {
            // The reason is written once, when the resume fails. A row already
            // marked keeps the reason it has and costs no further write.
            let marked = tx.execute(
                "UPDATE runtime SET phase='attention',reason='The launched agent reported a different conversation. Saved identity was preserved.' WHERE terminal_key=?1 AND phase='claim'",
                [&terminal_key],
            )?;
            if marked > 0 || tick.is_some() {
                tx.commit()?;
            }
            return Ok(CaptureOutcome::Mismatch);
        }
        if let Some((
            phase,
            owner,
            shell,
            saved_executable,
            saved_options,
            claimant,
            agent,
            id,
            cwd,
        )) = &current
            && phase == Phase::Active.as_str()
            && owner == &capture.owner_key
            && shell == &capture.shell_key
            && saved_executable == executable
            && saved_options == &options
            && claimant.is_empty()
            && agent == capture.session.agent.name()
            && id == &session_id
            && Some(cwd.as_str()) == capture.session.cwd.to_str()
        {
            // Committing a pure observation tick is enough; the binding itself is unchanged.
            tx.commit()?;
            return Ok(CaptureOutcome::Unchanged);
        }
        persist_session(&tx, &capture.session)?;
        tx.execute(
            "INSERT INTO runtime (terminal_key,shell_key,owner_key,executable,options_json,phase,reason,seen_at)
             VALUES (?1,?2,?3,?4,?5,'active','',unixepoch()) ON CONFLICT(terminal_key) DO UPDATE SET
             shell_key=excluded.shell_key,owner_key=excluded.owner_key,executable=excluded.executable,
             options_json=excluded.options_json,phase='active',reason='',claim_shell='',seen_at=unixepoch()",
            params![
                terminal_key,
                capture.shell_key,
                capture.owner_key,
                executable,
                options
            ],
        )?;
        if handed_over {
            // The hand-over is done. Nothing further is accepted in its name.
            tx.execute(
                "DELETE FROM successors WHERE terminal_key=?1",
                [&terminal_key],
            )?;
        }
        tx.commit()?;
        Ok(CaptureOutcome::Stored)
    }

    /// The agent the claim on `key` waits for, when a person handed the
    /// session to another agent and that agent has not reported yet.
    pub fn successor(&self, key: &str) -> Result<Option<Successor>> {
        let Some(db) = self.connect(false)? else {
            return Ok(None);
        };
        // A store that never saw a hand-over has no place for one.
        let known: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='successors')",
            [],
            |row| row.get(0),
        )?;
        if !known {
            return Ok(None);
        }
        read_successor(&db, &canonical_terminal_key(key))
    }

    /// Takes the exclusive right to resume `key`. Only one caller gets `Launch`.
    ///
    /// A row already in `claim` is left alone: the watcher decides when a claim
    /// went stale, so two launchers racing at startup cannot fail each other.
    pub fn claim(&self, key: &str, claimant: &str) -> Result<Decision> {
        self.claim_for(key, claimant, None)
    }

    /// Takes the same exclusive right, to start `successor` in place of the
    /// saved agent. The saved conversation stays in the row until the
    /// successor reports its own, so a hand-over that fails loses nothing.
    pub fn hand_over(&self, key: &str, claimant: &str, successor: &Successor) -> Result<Decision> {
        self.claim_for(key, claimant, Some(successor))
    }

    /// One transaction: the claim, and who it waits for. A claim without a
    /// successor waits for the saved conversation, whatever an earlier claim
    /// on this row was waiting for.
    fn claim_for(
        &self,
        key: &str,
        claimant: &str,
        successor: Option<&Successor>,
    ) -> Result<Decision> {
        let key = canonical_terminal_key(key);
        let mut db = self
            .connect(true)?
            .ok_or_else(|| invalid("state unavailable"))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let claimed = tx.execute(
            "UPDATE runtime SET phase='claim',claim_shell=?2,seen_at=unixepoch(),
             reason='Waiting for exact conversation acknowledgement.'
             WHERE terminal_key=?1 AND phase IN ('active','retry')",
            params![key, claimant],
        )?;
        if claimed != 1 {
            return Ok(Decision::Nothing);
        }
        tx.execute_batch(SUCCESSORS)?;
        tx.execute("DELETE FROM successors WHERE terminal_key=?1", [&key])?;
        if let Some(successor) = successor {
            tx.execute(
                "INSERT INTO successors (terminal_key,agent,session_id) VALUES (?1,?2,?3)",
                params![
                    key,
                    successor.agent.name(),
                    successor
                        .conversation
                        .as_ref()
                        .map_or("", SessionId::as_str)
                ],
            )?;
        }
        tx.commit()?;
        Ok(Decision::Launch)
    }

    /// Fails a claim this caller holds, for example when the launch itself failed.
    pub fn fail_claim(&self, key: &str, claimant: &str, reason: &str) -> Result<bool> {
        let db = self
            .connect(true)?
            .ok_or_else(|| invalid("state unavailable"))?;
        Ok(db.execute(
            "UPDATE runtime SET phase='attention',reason=?3 WHERE terminal_key=?1 AND phase='claim' AND claim_shell=?2",
            params![canonical_terminal_key(key), claimant, reason],
        )? == 1)
    }

    /// Moves a row to `attention` only while it still has the owner and phase the caller saw.
    pub fn attention_if(&self, key: &str, seen: Seen<'_>, reason: &str) -> Result<bool> {
        if seen.phase == Phase::Retired {
            return Ok(false);
        }
        let db = self
            .connect(true)?
            .ok_or_else(|| invalid("state unavailable"))?;
        Ok(db.execute(
            "UPDATE runtime SET phase='attention',reason=?4 WHERE terminal_key=?1 AND owner_key=?2 AND phase=?3",
            params![
                canonical_terminal_key(key),
                seen.owner,
                seen.phase.as_str(),
                reason
            ],
        )? == 1)
    }

    /// Retires a row only while it still has the owner and phase the caller saw.
    pub fn retire_if(&self, key: &str, seen: Seen<'_>, reason: &str) -> Result<bool> {
        let db = self
            .connect(true)?
            .ok_or_else(|| invalid("state unavailable"))?;
        Ok(db.execute(
            "UPDATE runtime SET phase='retired',reason=?4,claim_shell='',seen_at=unixepoch() WHERE terminal_key=?1 AND owner_key=?2 AND phase=?3",
            params![
                canonical_terminal_key(key),
                seen.owner,
                seen.phase.as_str(),
                reason
            ],
        )? == 1)
    }

    /// A person closed this session. Whatever phase it was in, it must not come back by itself.
    pub fn close(&self, key: &str, reason: &str) -> Result<bool> {
        let db = self
            .connect(true)?
            .ok_or_else(|| invalid("state unavailable"))?;
        Ok(db.execute(
            "UPDATE runtime SET phase='retired',reason=?2,claim_shell='',seen_at=unixepoch() WHERE terminal_key=?1 AND phase<>'retired'",
            params![canonical_terminal_key(key), reason],
        )? == 1)
    }

    pub fn clear_selection(&self, key: &str, owner: &str, tick: u64) -> Result<()> {
        let key = canonical_terminal_key(key);
        let mut db = self
            .connect(true)?
            .ok_or_else(|| invalid("state unavailable"))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !accept_observation(&tx, &key, owner, tick)? {
            return Ok(());
        }
        // Only the process that owns the saved conversation can say it let go of it.
        tx.execute(
            "UPDATE runtime SET phase='attention',reason='No persistent conversation is selected. Select a saved conversation in the agent.' WHERE terminal_key=?1 AND owner_key=?2 AND phase='active'",
            params![key, owner],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Arms failed sessions for another resume. A resume under way and a retired
    /// row are not touched. The caller checks first that nothing is still running.
    pub fn retry(&self, key: Option<&str>) -> Result<usize> {
        let key = key.map(canonical_terminal_key);
        let db = self
            .connect(true)?
            .ok_or_else(|| invalid("state unavailable"))?;
        Ok(db.execute(
            "UPDATE runtime SET phase='retry',reason='Retry armed.',claim_shell='' WHERE (?1 IS NULL OR terminal_key=?1) AND phase='attention'",
            [key.as_deref()],
        )?)
    }

    /// Deletes retired rows older than `max_age_secs` whose key `keep` does not list.
    pub fn purge_retired(&self, keep: &[String], max_age_secs: i64) -> Result<usize> {
        let Some(db) = self.connect(false)? else {
            return Ok(0);
        };
        let stale: Vec<String> = {
            let mut statement = db.prepare(
                "SELECT terminal_key FROM runtime WHERE phase='retired' AND seen_at < unixepoch()-?1",
            )?;
            let rows = statement.query_map([max_age_secs], |row| row.get::<_, String>(0))?;
            rows.filter_map(std::result::Result::ok)
                .filter(|key| !keep.iter().any(|kept| kept == key))
                .collect()
        };
        drop(db);
        if stale.is_empty() {
            return Ok(0);
        }
        let mut db = self
            .connect(true)?
            .ok_or_else(|| invalid("state unavailable"))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut removed = 0;
        for key in &stale {
            removed += tx.execute(
                "DELETE FROM runtime WHERE terminal_key=?1 AND phase='retired'",
                [key],
            )?;
            tx.execute(
                "DELETE FROM sessions WHERE terminal_key=?1 AND NOT EXISTS (SELECT 1 FROM runtime WHERE terminal_key=?1)",
                [key],
            )?;
            tx.execute(
                "DELETE FROM observations WHERE terminal_key=?1 AND NOT EXISTS (SELECT 1 FROM runtime WHERE terminal_key=?1)",
                [key],
            )?;
        }
        tx.execute_batch(SUCCESSORS)?;
        tx.execute(
            "DELETE FROM successors WHERE NOT EXISTS (SELECT 1 FROM runtime WHERE runtime.terminal_key=successors.terminal_key)",
            [],
        )?;
        tx.commit()?;
        Ok(removed)
    }

    pub fn health(&self, key: &str, value: &str) -> Result<()> {
        let db = self
            .connect(true)?
            .ok_or_else(|| invalid("state unavailable"))?;
        db.execute(
            "INSERT INTO health VALUES (?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value WHERE health.value<>excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Drops diagnostics for sessions that no longer exist. `keep` lists live terminal keys.
    pub fn prune_terminal_health(&self, keep: &[String]) -> Result<usize> {
        let Some(db) = self.connect(false)? else {
            return Ok(0);
        };
        let stale: Vec<String> = {
            let mut statement = db.prepare("SELECT key FROM health WHERE key LIKE 'terminal.%'")?;
            let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
            rows.filter_map(std::result::Result::ok)
                .filter(|key| {
                    key.strip_prefix("terminal.")
                        .is_none_or(|terminal| !keep.iter().any(|kept| kept == terminal))
                })
                .collect()
        };
        drop(db);
        if stale.is_empty() {
            return Ok(0);
        }
        let db = self
            .connect(true)?
            .ok_or_else(|| invalid("state unavailable"))?;
        let mut removed = 0;
        for key in stale {
            removed += db.execute("DELETE FROM health WHERE key=?1", [key])?;
        }
        Ok(removed)
    }

    pub fn health_status(&self) -> Result<std::collections::BTreeMap<String, String>> {
        let Some(db) = self.connect(false)? else {
            return Ok(Default::default());
        };
        let mut statement = db.prepare("SELECT key,value FROM health ORDER BY key")?;
        let rows = statement.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}

/// A mismatch is a per-session outcome. This turns it into an error for callers
/// that have nothing else to report, such as a strict hook.
pub fn mismatch() -> crate::Error {
    fault(
        FaultKind::Mismatch,
        "restored conversation did not match its claim",
    )
}

// Monotonic UI observations prevent a slow hook from reviving an older selection.
fn accept_observation(
    tx: &rusqlite::Transaction<'_>,
    key: &str,
    owner: &str,
    tick: u64,
) -> Result<bool> {
    let previous = tx
        .query_row(
            "SELECT owner_key,tick FROM observations WHERE terminal_key=?1",
            [key],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?;
    if let Some((previous_owner, previous_tick)) = previous
        && previous_owner == owner
        && previous_tick.parse::<u64>()? >= tick
    {
        return Ok(false);
    }
    tx.execute(
        "INSERT INTO observations (terminal_key,owner_key,tick) VALUES (?1,?2,?3) ON CONFLICT(terminal_key) DO UPDATE SET owner_key=excluded.owner_key,tick=excluded.tick",
        params![key, owner, tick.to_string()],
    )?;
    Ok(true)
}
