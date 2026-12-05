//! Handing a running coordinator to another agent.
//!
//! The outgoing agent is stopped and the incoming one starts under the same
//! session key, in the same directory, with the same acpee wiring. The
//! subagents belong to acpee's daemon, which is left running, so the team
//! carries over to the incoming agent.
//!
//! The order is chosen so that a failure loses nothing. Everything the
//! incoming agent will read is written while the outgoing one still runs. The
//! outgoing conversation stays saved until the incoming agent reports its own.
//! If that never happens, the session can be resumed as it was.

use std::path::{Path, PathBuf};

use super::launch::{Launch, ResumeTarget, Shell, coordinator_dir};
use super::pty::{self, PtyMeta};
use super::resume::{self, Incoming, Resumed};
use crate::acpee::{self, Subagent};
use crate::handoff::note::{self, Member, Note, Team};
use crate::handoff::seats::{self, Seat};
use crate::handoff::thread::{self, Entry};
use crate::handoff::{self, repository};
use crate::lifecycle::{Binding, Phase};
use crate::sessions::{Agent, Store};
use crate::{Result, activity, native};

#[derive(Debug)]
pub enum Handed {
    /// The incoming agent's host is running. Acknowledgement comes later, from the agent.
    Started(PtyMeta),
    /// The hand-over did not happen, for the stated reason. The reason says
    /// whether the outgoing agent is still running.
    Refused(String),
}

/// Why this coordinator cannot be handed to `to` right now, if it cannot.
fn obstacle(state_dir: &Path, binding: &Binding, to: Agent) -> Option<&'static str> {
    if !handoff::successors(binding.session.agent).contains(&to) {
        return Some("a coordinator can be handed between claude, codex, agy and grok");
    }
    let running = binding.phase == Phase::Active
        && pty::live_pty(state_dir, &binding.session.terminal_key).is_some()
        && native::alive(&binding.owner_key);
    (!running).then_some("its agent is not running. r resumes it.")
}

fn member(worker: &Subagent) -> Member {
    let runs: Vec<&str> = [
        Some(worker.profile_id.as_str()),
        worker.model.as_deref(),
        worker.effort.as_deref(),
    ]
    .into_iter()
    .flatten()
    .collect();
    Member {
        agent_id: worker.id.clone(),
        name: worker.name.clone(),
        role: worker.role.clone(),
        runs: runs.join(" "),
        state: if worker.waiting {
            "waiting on an answer".to_owned()
        } else {
            worker.status.clone()
        },
    }
}

/// Sample the handoff cursor and worker list together before releasing the outgoing host.
fn read_team(binary: &Path, dir: &Path, key: &str) -> Option<Team> {
    let mut snapshot = acpee::worker_snapshot(Some(binary), dir, key, &|| false)?;
    snapshot
        .workers
        .sort_by_key(|worker| match worker.status.as_str() {
            _ if worker.waiting => 0,
            "awaiting_interrupt" => 0,
            "running_turn" | "spawning" => 1,
            "idle" => 2,
            _ => 3,
        });
    Some(Team::from_snapshot(
        snapshot.workers.iter().map(member),
        snapshot.seq,
    ))
}

/// What the incoming agent needs to know, gathered while the outgoing one
/// still runs.
struct Briefing {
    /// Where the note for the incoming agent was saved.
    note: PathBuf,
    /// The conversation the incoming agent already holds, if it held one.
    seat: Option<Seat>,
}

fn brief(
    binary: &Path,
    dir: &Path,
    binding: &Binding,
    to: Agent,
    cwd: &Path,
    thread: &[Entry],
) -> Result<Briefing> {
    let seat = seats::of(dir, to);
    let seen = seat.as_ref().map_or(0, |seat| seat.seen.min(thread.len()));
    let repository = repository::describe(cwd, seat.as_ref().and_then(|seat| seat.head.as_deref()));
    let team = read_team(binary, dir, &binding.session.terminal_key);
    let text = note::compose(&Note {
        from: binding.session.agent,
        to,
        returning: seat.is_some(),
        unseen: &thread[seen..],
        thread: &thread::path(dir),
        repository: repository.as_deref(),
        team: team.as_ref(),
    });
    Ok(Briefing {
        note: handoff::save_note(dir, to, &text)?,
        seat,
    })
}

/// Saves what the outgoing agent leaves behind: its conversation, and how far
/// through the thread and the repository it had seen.
fn keep_seat(dir: &Path, binding: &Binding, cwd: &Path, thread: &[Entry]) -> Result<()> {
    seats::save(
        dir,
        binding.session.agent,
        Seat {
            conversation: binding.session.session_id.clone(),
            executable: binding.executable.clone(),
            options: binding.options.clone(),
            seen: thread.len(),
            head: repository::head(cwd),
            left_at: activity::now(),
        },
    )
}

/// Hands the coordinator `key` to `to`.
pub fn hand_over(
    store: &Store,
    exe: &Path,
    acpee: &Path,
    shell: &Shell,
    key: &str,
    to: Agent,
) -> Result<Handed> {
    let state_dir = &store.directory;
    let Some(binding) = store.binding(key)? else {
        return Ok(Handed::Refused(
            "it has no saved conversation yet".to_owned(),
        ));
    };
    if let Some(reason) = obstacle(state_dir, &binding, to) {
        return Ok(Handed::Refused(reason.to_owned()));
    }
    let from = binding.session.agent;
    let dir = coordinator_dir(state_dir, key)?;
    // The daemon is found before anything is stopped. One that cannot be told
    // apart from another process stops the hand-over here, with nothing changed.
    let daemon = acpee::daemon_pid(&dir)?;
    let cwd = Launch::load(state_dir, key)
        .map_or_else(|| binding.session.cwd.clone(), |launch| launch.cwd);
    let thread = thread::read(&dir);
    let briefing = brief(acpee, &dir, &binding, to, &cwd, &thread)?;
    keep_seat(&dir, &binding, &cwd, &thread)?;

    // From here on the outgoing agent is stopped. The session's viewports
    // wait in their panes, and the daemon runs on with the subagents.
    let stopped = pty::stop_for_replacement(state_dir, key, daemon);
    let gone = stopped
        .as_ref()
        .is_ok_and(|stopped| stopped.exited || !stopped.was_running);
    if !gone {
        // No new host is coming, so the viewports stop waiting for one.
        pty::restart_settled(state_dir, key);
        stopped?;
        return Ok(Handed::Refused(format!(
            "{from} did not stop, so it was not handed to {to}"
        )));
    }
    let prompt = handoff::first_prompt(from, &briefing.note);
    let incoming = Incoming {
        agent: to,
        seat: briefing.seat.as_ref().map(|seat| ResumeTarget {
            session_id: &seat.conversation,
            options: &seat.options,
        }),
        prompt: &prompt,
    };
    let started = resume::start(store, exe, acpee, shell, &binding, Some(incoming));
    pty::restart_settled(state_dir, key);
    let saved = format!("{from}'s conversation is saved. r resumes it.");
    Ok(match started {
        Ok(Resumed::Launched(host)) => Handed::Started(host),
        Ok(Resumed::Skipped(reason)) => {
            Handed::Refused(format!("{to} was not started: {reason}. {saved}"))
        }
        Err(error) => Handed::Refused(format!("{to} could not be started: {error}. {saved}")),
    })
}
