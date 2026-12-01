//! Reads `GRAVEYARD_` environment variables and the account home. Empty values count as unset.

use std::ffi::OsString;

pub fn var(suffix: &str) -> Result<String, std::env::VarError> {
    match std::env::var(name(suffix)) {
        Ok(value) if !value.is_empty() => Ok(value),
        Ok(_) => Err(std::env::VarError::NotPresent),
        Err(error) => Err(error),
    }
}

pub fn var_os(suffix: &str) -> Option<OsString> {
    std::env::var_os(name(suffix)).filter(|item| !item.is_empty())
}

fn name(suffix: &str) -> String {
    format!("GRAVEYARD_{suffix}")
}

/// The account's home directory.
pub fn home() -> crate::Result<std::path::PathBuf> {
    std::env::var_os("HOME")
        .filter(|path| !path.is_empty())
        .map(std::path::PathBuf::from)
        .ok_or_else(|| crate::invalid("HOME is missing"))
}
