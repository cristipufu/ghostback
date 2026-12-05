//! Handing a coordinator to another agent.
//!
//! A coordinator is one thread of work, and more than one agent can hold it in
//! turn. Each agent keeps its own conversation. What ties them together is kept
//! here, as files in the coordinator's private directory:
//!
//! - [`thread`]: what the person asked and what the agent answered, one line
//!   per prompt and per final answer, as the agents' own hooks reported.
//! - [`seats`]: the conversation each agent holds in the thread, and how far
//!   through the thread it had seen when it left.
//! - [`note`]: the text an incoming agent reads first. It is written from
//!   plain data and knows nothing about where that data came from.
//! - [`repository`]: what git says changed.
//!
//! Every function takes the coordinator's directory. This module does not know
//! how a coordinator is launched, stopped or shown; `runtime::handover` puts
//! the pieces together.
//!
//! Nothing here leaves the machine. The directory is private to the account
//! and is removed when the coordinator is closed.

pub mod note;
pub mod repository;
pub mod seats;
pub mod thread;

use crate::sessions::Agent;
use crate::{Result, files, invalid};
use std::path::{Path, PathBuf};

/// How the first prompt of an incoming agent begins. A prompt that starts
/// with it is Graveyard's own, not something the person asked.
pub const MARK: &str = "[Graveyard handoff]";

const NOTES: &str = "handoff";

/// True for the agents a coordinator can be handed between. Each reports its
/// prompts and its final answers through its hooks, and each takes a first
/// prompt together with a resume.
pub const fn supports(agent: Agent) -> bool {
    matches!(
        agent,
        Agent::Claude | Agent::Codex | Agent::Agy | Agent::Grok
    )
}

/// The agents a coordinator held by `from` can be handed to, in the order the
/// sidebar lists agents.
pub fn successors(from: Agent) -> Vec<Agent> {
    Agent::ALL
        .into_iter()
        .filter(|agent| supports(from) && supports(*agent) && *agent != from)
        .collect()
}

/// Saves a note in `dir` and returns where it is. Notes are numbered and
/// never replaced, so each hand-over leaves its own.
pub fn save_note(dir: &Path, to: Agent, text: &str) -> Result<PathBuf> {
    let notes = dir.join(NOTES);
    files::private_dir(&notes)?;
    let taken = std::fs::read_dir(&notes).map_or(0, Iterator::count);
    for number in taken + 1..taken + 64 {
        let path = notes.join(format!("{number:03}-to-{}.md", to.name()));
        if path.symlink_metadata().is_err() {
            files::atomic_write(&path, text.as_bytes())?;
            return Ok(path);
        }
    }
    Err(invalid("no free name for the handoff note"))
}

/// The first prompt of an incoming agent: one fixed sentence and the note's
/// path. The session's own words are in the note, never on a command line.
pub fn first_prompt(from: Agent, note: &Path) -> String {
    format!(
        "{MARK} You are taking over as the coordinator of this session from {}. Before \
         anything else, read the file \"{}\". It says what was asked and done so far, what \
         changed in the repository, and what your subagents are doing. Continue previously assigned \
         work, including open assignments without a live worker. Otherwise wait for the person. Do not start \
         new work on your own.",
        from.name(),
        note.display()
    )
}
