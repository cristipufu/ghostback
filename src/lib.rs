pub mod acpee;
pub mod agents;
pub mod app;
pub mod applescript;
pub mod bridges;
pub mod capture;
pub mod catalog;
pub mod distribution;
pub mod enroll;
pub mod files;
pub mod install;
pub mod lifecycle;
pub mod macos;
pub mod native;
pub mod process;
pub mod runtime;
pub mod runtime_env;
pub mod sessions;
pub mod ui;

pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultKind {
    Invalid,
    Automation,
    /// No Ghostty process is available to inventory.
    Offline,
    RateLimit,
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
