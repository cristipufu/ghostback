//! The conversation each agent holds in a coordinator's thread.

use crate::sessions::{Agent, SessionId};
use crate::{Result, agents, files};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const FILE: &str = "seats.json";

/// What one agent left behind when the coordinator was handed on: enough to
/// reopen its conversation, and to tell it what it missed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seat {
    pub conversation: SessionId,
    pub executable: PathBuf,
    /// The launch options it ran with, as saved for a resume.
    pub options: Vec<String>,
    /// How many entries the thread had when this agent left.
    pub seen: usize,
    /// The commit the repository was at when it left.
    pub head: Option<String>,
    /// Unix seconds.
    pub left_at: i64,
}

/// Seats by agent name. A seat that no longer validates is not returned: a
/// conversation ID or an option this build would refuse is never passed on.
fn load(dir: &Path) -> BTreeMap<String, Seat> {
    let all: BTreeMap<String, Seat> = files::read(&dir.join(FILE), 1_048_576)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    all.into_iter()
        .filter(|(name, seat)| {
            Agent::parse(name).is_ok_and(|agent| {
                SessionId::new(agent, seat.conversation.as_str())
                    .is_ok_and(|id| id == seat.conversation)
                    && agents::validate_options(agent, &seat.options).is_ok()
            })
        })
        .collect()
}

/// The seat `agent` holds in the thread kept in `dir`, if it held one.
pub fn of(dir: &Path, agent: Agent) -> Option<Seat> {
    load(dir).remove(agent.name())
}

/// The agents that hold a seat.
pub fn holders(dir: &Path) -> Vec<Agent> {
    load(dir)
        .keys()
        .filter_map(|name| Agent::parse(name).ok())
        .collect()
}

/// Saves the seat of `agent`, replacing the one it had.
pub fn save(dir: &Path, agent: Agent, seat: Seat) -> Result<()> {
    let mut all = load(dir);
    all.insert(agent.name().to_owned(), seat);
    files::atomic_write(&dir.join(FILE), &serde_json::to_vec_pretty(&all)?)
}
