//! The record of a coordinator's thread: each prompt and each final answer.

use super::MARK;
use crate::sessions::Agent;
use crate::{Result, activity, files};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const FILE: &str = "thread.jsonl";
/// The most text kept of one prompt or one answer, in bytes.
const MAX_TEXT: usize = 32 * 1024;
/// The record stops growing here. A session this long has other problems.
const MAX_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// What the person asked.
    Prompt,
    /// The agent's final answer to it.
    Answer,
    /// The prompt Graveyard gave an incoming agent. Not part of the work.
    Handoff,
}

/// One line of the record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Unix seconds.
    pub at: i64,
    pub agent: Agent,
    pub conversation: String,
    pub kind: Kind,
    pub text: String,
}

/// Where the record of the coordinator in `dir` is kept.
pub fn path(dir: &Path) -> PathBuf {
    dir.join(FILE)
}

/// Text cut to `limit` bytes on a character boundary, saying how much is gone.
fn cut(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n[cut by Graveyard: {} more bytes]",
        &text[..end],
        text.len() - end
    )
}

/// One thing said in a session, as a hook reported it.
#[derive(Clone, Copy, Debug)]
pub struct Said<'a> {
    pub agent: Agent,
    pub conversation: &'a str,
    pub kind: Kind,
    pub text: &'a str,
}

/// Adds one prompt or one answer to the record in `dir`.
///
/// Nothing is recorded without that directory, or for empty text. Graveyard's
/// own first prompt is recorded as what it is.
pub fn record(dir: &Path, said: Said<'_>) -> Result<()> {
    let text = said.text.trim();
    if text.is_empty() || !dir.is_dir() {
        return Ok(());
    }
    let kind = if said.kind == Kind::Prompt && text.starts_with(MARK) {
        Kind::Handoff
    } else {
        said.kind
    };
    let mut line = serde_json::to_vec(&Entry {
        at: activity::now(),
        agent: said.agent,
        conversation: said.conversation.to_owned(),
        kind,
        text: cut(text, MAX_TEXT),
    })?;
    line.push(b'\n');
    files::append_private(&path(dir), &line, MAX_BYTES)
}

/// Every readable line of the record in `dir`, oldest first. A line that does
/// not parse, such as one cut short by a crash, is skipped.
pub fn read(dir: &Path) -> Vec<Entry> {
    let Ok(bytes) = files::read(&path(dir), MAX_BYTES + 4 * MAX_TEXT as u64) else {
        return Vec::new();
    };
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}
