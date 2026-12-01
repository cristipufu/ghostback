use crate::{Result, invalid};
use rusqlite::{Connection, OpenFlags, params};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Agent {
    Agy,
    Codex,
    Claude,
    Grok,
    Opencode,
}

impl Agent {
    pub const ALL: [Self; 5] = [
        Self::Claude,
        Self::Codex,
        Self::Agy,
        Self::Opencode,
        Self::Grok,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Agy => "agy",
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Grok => "grok",
            Self::Opencode => "opencode",
        }
    }

    pub fn resume_flag(self) -> &'static str {
        match self {
            Self::Agy => "--conversation",
            Self::Codex => "resume",
            Self::Claude | Self::Grok => "--resume",
            Self::Opencode => "--session",
        }
    }

    pub fn parse(name: &str) -> Result<Self> {
        match name {
            "agy" => Ok(Self::Agy),
            "codex" => Ok(Self::Codex),
            "claude" => Ok(Self::Claude),
            "grok" => Ok(Self::Grok),
            "opencode" => Ok(Self::Opencode),
            _ => Err(invalid(format!("unsupported agent: {name}"))),
        }
    }
}

impl std::str::FromStr for Agent {
    type Err = crate::Error;

    fn from_str(name: &str) -> Result<Self> {
        Self::parse(name)
    }
}

impl std::fmt::Display for Agent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(String);

impl SessionId {
    pub fn new(agent: Agent, value: &str) -> Result<Self> {
        let value = match agent {
            Agent::Opencode => {
                if value.is_empty()
                    || value.len() > 256
                    || value.len() <= 4
                    || !value.starts_with("ses_")
                    || !value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                    || !value.as_bytes()[0].is_ascii_alphanumeric()
                    || !value.as_bytes()[value.len() - 1].is_ascii_alphanumeric()
                {
                    return Err(invalid("invalid agent conversation ID"));
                }
                value.to_owned()
            }
            _ => {
                let id = Uuid::parse_str(value)
                    .map_err(|_| invalid("session ID must be an exact conversation UUID"))?;
                if id.is_nil() {
                    return Err(invalid("conversation UUID cannot be nil"));
                }
                id.to_string()
            }
        };
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl std::fmt::Display for SessionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl From<Uuid> for SessionId {
    fn from(id: Uuid) -> Self {
        Self(id.to_string())
    }
}
impl PartialEq<Uuid> for SessionId {
    fn eq(&self, id: &Uuid) -> bool {
        self.0 == id.to_string()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub terminal_key: String,
    pub agent: Agent,
    pub session_id: SessionId,
    pub cwd: PathBuf,
}

impl Session {
    pub fn new(terminal_key: String, agent: Agent, session_id: &str, cwd: PathBuf) -> Result<Self> {
        let session = Self {
            terminal_key: canonical_terminal_key(&terminal_key),
            agent,
            session_id: SessionId::new(agent, session_id)?,
            cwd,
        };
        session.validate()?;
        Ok(session)
    }

    pub fn validate(&self) -> Result<()> {
        if SessionId::new(self.agent, self.session_id.as_str())? != self.session_id {
            return Err(invalid("conversation ID is not canonical"));
        }
        if self.terminal_key.trim().is_empty()
            || self.terminal_key.len() > 256
            || self.terminal_key.chars().any(char::is_control)
        {
            return Err(invalid("a valid native terminal key is required"));
        }
        let cwd = self
            .cwd
            .to_str()
            .ok_or_else(|| invalid("directory is not valid UTF-8"))?;
        if !self.cwd.is_absolute() || cwd.chars().any(char::is_control) {
            return Err(invalid(
                "working directory must be absolute and contain no control characters",
            ));
        }
        Ok(())
    }

    /// `<agent> <resume flag> <exact id>`, without saved launch options.
    pub fn argv(&self) -> Vec<String> {
        vec![
            self.agent.name().into(),
            self.agent.resume_flag().into(),
            self.session_id.to_string(),
        ]
    }

    pub fn command(&self) -> Result<String> {
        self.validate()?;
        let cwd = self
            .cwd
            .to_str()
            .ok_or_else(|| invalid("directory is not valid UTF-8"))?;
        Ok(format!(
            "cd -- {} && {}",
            shell_quote(cwd),
            self.argv()
                .iter()
                .map(|arg| shell_quote(arg))
                .collect::<Vec<_>>()
                .join(" ")
        ))
    }
}

pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

pub(crate) fn canonical_terminal_key(key: &str) -> String {
    Uuid::parse_str(key)
        .map(|id| id.to_string())
        .unwrap_or_else(|_| key.to_owned())
}

pub struct Store {
    pub directory: PathBuf,
}

fn sqlite_busy(error: &crate::Error) -> bool {
    matches!(
        error.downcast_ref::<rusqlite::Error>(),
        Some(rusqlite::Error::SqliteFailure(code, _))
            if matches!(code.code, rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
    )
}

const SCHEMA_VERSION: u32 = 1;

/// `sessions.session_file` is an unused column kept so version 1 files stay readable.
const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS sessions (
        terminal_key TEXT PRIMARY KEY,
        agent TEXT NOT NULL,
        session_id TEXT NOT NULL,
        cwd TEXT NOT NULL,
        recorded_at TEXT NOT NULL,
        session_file TEXT
    );
    CREATE TABLE IF NOT EXISTS runtime (
        terminal_key TEXT PRIMARY KEY,
        shell_key TEXT NOT NULL,
        owner_key TEXT NOT NULL,
        executable TEXT NOT NULL,
        options_json TEXT NOT NULL,
        phase TEXT NOT NULL,
        reason TEXT NOT NULL DEFAULT '',
        claim_shell TEXT NOT NULL DEFAULT '',
        seen_at INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE IF NOT EXISTS observations (
        terminal_key TEXT PRIMARY KEY, owner_key TEXT NOT NULL, tick TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS health (
        key TEXT PRIMARY KEY, value TEXT NOT NULL
    );
";

/// Creates the schema once. Later connections only read `user_version`.
fn initialize(db: &Connection) -> Result<()> {
    db.pragma_update(None, "journal_mode", "WAL")?;
    db.execute_batch("BEGIN IMMEDIATE;")?;
    let created = (|| -> Result<()> {
        // Another process may have created the schema while this one waited for the lock.
        let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        match version {
            0 => {
                db.execute_batch(SCHEMA)?;
                db.pragma_update(None, "user_version", SCHEMA_VERSION)?;
                Ok(())
            }
            SCHEMA_VERSION => Ok(()),
            other => Err(invalid(format!("unsupported state schema: {other}"))),
        }
    })();
    match created {
        Ok(()) => Ok(db.execute_batch("COMMIT;")?),
        Err(error) => {
            let _ = db.execute_batch("ROLLBACK;");
            Err(error)
        }
    }
}

impl Store {
    pub fn new(directory: PathBuf) -> Result<Self> {
        let directory = if directory.is_absolute() {
            directory
        } else {
            std::env::current_dir()?.join(directory)
        };
        Ok(Self { directory })
    }

    pub fn path(&self) -> PathBuf {
        self.directory.join("sessions.sqlite3")
    }

    pub(crate) fn connect(&self, write: bool) -> Result<Option<Connection>> {
        let started = Instant::now();
        loop {
            let remaining = Duration::from_secs(10).saturating_sub(started.elapsed());
            match self.connect_once(write, remaining) {
                Err(error) if remaining > Duration::from_millis(10) && sqlite_busy(&error) => {
                    // WAL initialization can return BUSY without invoking SQLite's
                    // busy handler. Retry the entire connection; Drop rolls back
                    // any partially initialized transaction before another attempt.
                    std::thread::sleep(Duration::from_millis(10));
                }
                result => return result,
            }
        }
    }

    fn connect_once(&self, write: bool, timeout: Duration) -> Result<Option<Connection>> {
        if !write && !self.path().try_exists()? {
            return Ok(None);
        }
        if write {
            crate::files::private_dir(&self.directory)?;
        }
        let flags = if write {
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE
        } else {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        };
        let db = Connection::open_with_flags(self.path(), flags)?;
        db.busy_timeout(timeout)?;
        let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        match version {
            SCHEMA_VERSION => {}
            // A reader can meet a file whose first writer has not committed the schema yet.
            0 if !write => return Ok(None),
            0 => initialize(&db)?,
            other => return Err(invalid(format!("unsupported state schema: {other}"))),
        }
        if write {
            db.pragma_update(None, "synchronous", "FULL")?;
        }
        Ok(Some(db))
    }
}

pub(crate) fn persist_session(db: &Connection, session: &Session) -> Result<()> {
    session.validate()?;
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .to_string();
    // The row is rewritten only when the conversation or directory changed.
    db.execute(
        "INSERT INTO sessions (terminal_key,agent,session_id,cwd,recorded_at) VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(terminal_key) DO UPDATE SET
                agent=excluded.agent, session_id=excluded.session_id,
                cwd=excluded.cwd, recorded_at=excluded.recorded_at, session_file=NULL
            WHERE sessions.agent<>excluded.agent OR sessions.session_id<>excluded.session_id
                OR sessions.cwd<>excluded.cwd OR sessions.session_file IS NOT NULL",
        params![
            canonical_terminal_key(&session.terminal_key),
            session.agent.name(),
            session.session_id.to_string(),
            session.cwd.to_str(),
            timestamp,
        ],
    )?;
    Ok(())
}

pub(crate) fn session_from_row(
    terminal_key: String,
    agent: &str,
    session_id: &str,
    cwd: String,
) -> Result<Session> {
    Session::new(
        terminal_key,
        Agent::parse(agent)?,
        session_id,
        PathBuf::from(cwd),
    )
}

pub fn default_state_dir() -> Result<PathBuf> {
    if let Some(path) = crate::runtime_env::var_os("STATE_DIR") {
        return Ok(path.into());
    }
    let home = || {
        std::env::var_os("HOME")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| invalid("cannot determine home directory; use --state-dir"))
    };
    let home = home()?;
    if cfg!(target_os = "macos") {
        return Ok(home.join("Library/Application Support/Graveyard"));
    }
    if let Some(path) = std::env::var_os("XDG_STATE_HOME").filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(path).join("graveyard"));
    }
    Ok(home.join(".local/state/graveyard"))
}

pub fn hook_session(
    agent: Agent,
    payload: &serde_json::Value,
    terminal_key: &str,
) -> Result<Session> {
    let object = payload
        .as_object()
        .ok_or_else(|| invalid("hook input must be a JSON object"))?;
    if object.get("hook_event_name").and_then(|v| v.as_str()) == Some("SessionEnd") {
        return Err(invalid("SessionEnd events cannot register a conversation"));
    }
    if agent == Agent::Grok {
        return Err(invalid(
            "Grok is captured through its process registry; it does not use lifecycle hooks",
        ));
    }
    let (id, cwd) = if agent == Agent::Agy {
        (
            object.get("conversationId").and_then(|v| v.as_str()),
            object
                .get("workspacePaths")
                .and_then(|v| v.as_array())
                .and_then(|v| v.first())
                .and_then(|v| v.as_str()),
        )
    } else {
        (
            object.get("session_id").and_then(|v| v.as_str()),
            object.get("cwd").and_then(|v| v.as_str()),
        )
    };
    Session::new(
        terminal_key.into(),
        agent,
        id.ok_or_else(|| invalid("hook input has no exact conversation ID"))?,
        PathBuf::from(cwd.ok_or_else(|| invalid("hook input has no working directory"))?),
    )
}

/// Only the UI-owning bridges may explicitly clear a persistent selection.
pub fn unselected(agent: Agent, payload: &serde_json::Value) -> Result<bool> {
    let Some(event) = payload.get("event") else {
        return Ok(false);
    };
    if agent != Agent::Opencode || event.as_str() != Some("unselected") {
        return Err(invalid("unsupported conversation selection event"));
    }
    if payload
        .get("owner_pid")
        .and_then(|v| v.as_u64())
        .is_none_or(|pid| pid <= 1 || pid > i32::MAX as u64)
    {
        return Err(invalid("selection event has no valid owning process"));
    }
    Ok(true)
}
