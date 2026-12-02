//! Graveyard: coding-agent coordinators hosted in detachable ptys, shown in a
//! Ghostty sidebar, and resumed by exact conversation ID.
//!
//! Portable policy (`sessions`, `lifecycle`, `agents`, `capture`, `activity`,
//! `reported`, `handoff`) knows nothing about a terminal application. Terminal automation
//! lives behind [`terminal::Terminals`]; the only implementation is
//! `terminal::ghostty`.

pub mod acpee;
pub mod activity;
pub mod agents;
pub mod bridges;
pub mod capture;
pub mod distribution;
pub mod enroll;
pub mod files;
pub mod handoff;
pub mod hook;
pub mod install;
pub mod lifecycle;
pub mod native;
pub mod process;
pub mod reported;
pub mod runtime;
pub mod runtime_env;
pub mod sessions;
pub mod terminal;
pub mod ui;
pub mod watch;

pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Result<T> = std::result::Result<T, Error>;

/// Why an operation did not happen, for callers that branch on the cause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultKind {
    /// Input or saved state failed validation.
    Invalid,
    /// The terminal application refused or failed an automation request.
    Automation,
    /// The terminal application is not running.
    Offline,
    /// Another Graveyard process holds the lock this operation needs.
    Busy,
    /// A deadline passed before the operation finished.
    Timeout,
    /// The target is not a session Graveyard launched.
    Unmanaged,
    /// A resumed agent reported a different conversation than the one saved.
    Mismatch,
}

#[derive(Debug)]
pub struct Fault {
    pub kind: FaultKind,
    message: String,
}

impl std::fmt::Display for Fault {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for Fault {}

pub fn invalid(message: impl Into<String>) -> Error {
    fault(FaultKind::Invalid, message)
}

pub fn fault(kind: FaultKind, message: impl Into<String>) -> Error {
    Box::new(Fault {
        kind,
        message: message.into(),
    })
}

pub fn fault_kind(error: &Error) -> Option<FaultKind> {
    error.downcast_ref::<Fault>().map(|fault| fault.kind)
}

/// True when `error` is a [`Fault`] of `kind`.
pub fn is_fault(error: &Error, kind: FaultKind) -> bool {
    fault_kind(error) == Some(kind)
}
