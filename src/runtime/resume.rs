//! Bringing a saved coordinator back under a new session host.
//!
//! A coordinator's key outlives its processes. After a crash or a reboot the
//! saved binding still names the exact conversation; resuming starts a new host
//! under the same key, with the same wiring, and asks the agent to reopen that
//! conversation. The row moves to `claim` first, so two launchers cannot both
//! start it, and it returns to `active` only when the agent reports the same ID.

use std::path::Path;

use super::launch::{Launch, ResumeTarget, Shell};
use super::pty::{self, PtyMeta};
use crate::lifecycle::{Binding, Decision, Phase, Successor};
use crate::sessions::{Agent, Store};
use crate::{Result, activity, capture, enroll, invalid, native};

#[derive(Debug)]
pub enum Resumed {
    /// A host is running the resume. Acknowledgement comes later, from the agent.
    Launched(PtyMeta),
    /// Nothing was started, for the stated reason.
    Skipped(String),
}

fn exit_marker(state_dir: &Path, key: &str) -> std::path::PathBuf {
    state_dir.join("ptys").join(format!("{key}.exited"))
}

/// Records that a session ended by itself, so it is not mistaken for a crash.
pub fn mark_exited(state_dir: &Path, key: &str) {
    let _ = std::fs::write(exit_marker(state_dir, key), b"");
}

pub fn exited_cleanly(state_dir: &Path, key: &str) -> bool {
    exit_marker(state_dir, key).is_file()
}

pub fn clear_exit(state_dir: &Path, key: &str) {
    let _ = std::fs::remove_file(exit_marker(state_dir, key));
}

/// True when this binding should be brought back: Graveyard launched it, it was
/// running or a retry was asked for, and none of its processes survived.
pub fn is_resumable(state_dir: &Path, binding: &Binding) -> bool {
    let key = &binding.session.terminal_key;
    binding.phase.resumable()
        && enroll::is_enrolled(state_dir, key)
        && pty::live_pty(state_dir, key).is_none()
        && !native::alive(&binding.owner_key)
        && (binding.phase == Phase::Retry || !exited_cleanly(state_dir, key))
}

/// Saved coordinators that should be resumed now.
pub fn resumable(store: &Store) -> Result<Vec<Binding>> {
    Ok(store
        .bindings()?
        .into_iter()
        .filter(|binding| is_resumable(&store.directory, binding))
        .collect())
}

/// The agent a new host starts in place of the saved one, after a hand-over.
#[derive(Clone, Copy, Debug)]
pub struct Incoming<'a> {
    pub agent: Agent,
    /// The conversation that agent already holds in this thread, with the
    /// options it ran with. `None` starts it on a new conversation.
    pub seat: Option<ResumeTarget<'a>>,
    /// Its first prompt.
    pub prompt: &'a str,
}

/// Starts a new host for `binding` and asks its agent to reopen the saved conversation.
pub fn resume(
    store: &Store,
    exe: &Path,
    acpee: &Path,
    shell: &Shell,
    binding: &Binding,
) -> Result<Resumed> {
    start(store, exe, acpee, shell, binding, None)
}

/// Starts a new host for a coordinator none of whose processes are running.
///
/// Without `incoming` the saved agent reopens the saved conversation. With it,
/// that agent starts instead: the row keeps the saved conversation and the
/// claim names its successor, so the row changes hands only when the incoming
/// agent reports, and a start that fails leaves the saved one resumable.
pub(super) fn start(
    store: &Store,
    exe: &Path,
    acpee: &Path,
    shell: &Shell,
    binding: &Binding,
    incoming: Option<Incoming<'_>>,
) -> Result<Resumed> {
    let state_dir = &store.directory;
    let key = &binding.session.terminal_key;
    if !is_resumable(state_dir, binding) {
        return Ok(Resumed::Skipped(
            "the session is running or was closed".into(),
        ));
    }
    // A coordinator's conversation is filed under the directory it was started
    // in. The agent may report another one after its tools moved around.
    let launched = Launch::load(state_dir, key);
    let cwd = launched
        .as_ref()
        .map_or_else(|| binding.session.cwd.clone(), |launch| launch.cwd.clone());
    if !cwd.is_dir() {
        let reason = "Working directory is missing. Restore it, then retry.";
        store.attention_if(key, binding.seen(), reason)?;
        return Ok(Resumed::Skipped(reason.into()));
    }
    // A marker left by the previous run would read as this resume having exited.
    clear_exit(state_dir, key);
    let claimant = native::brief(std::process::id())?.key();
    let claimed = match incoming {
        Some(incoming) => store.hand_over(
            key,
            &claimant,
            &Successor {
                agent: incoming.agent,
                conversation: incoming.seat.map(|seat| seat.session_id.clone()),
            },
        )?,
        None => store.claim(key, &claimant)?,
    };
    if claimed != Decision::Launch {
        return Ok(Resumed::Skipped("another process is resuming it".into()));
    }
    // What the previous process last said about its turn is not true of this one.
    activity::forget(state_dir, key);
    let (agent, target, prompt) = match incoming {
        Some(incoming) => (incoming.agent, incoming.seat, Some(incoming.prompt)),
        None => (
            binding.session.agent,
            Some(ResumeTarget {
                session_id: &binding.session.session_id,
                options: &binding.options,
            }),
            None,
        ),
    };
    let launch = Launch {
        agent,
        cwd: cwd.clone(),
        ..launched.unwrap_or_else(|| Launch::new(key.clone(), agent, cwd))
    };
    let started = launch
        .prepare(state_dir, acpee)
        .and_then(|()| launch.command(state_dir, acpee, target, prompt, shell))
        .and_then(|command| {
            pty::spawn_host(
                exe,
                state_dir,
                key,
                &launch.cwd,
                &launch.label(),
                Some(&command),
            )
        });
    match started {
        Ok(meta) => Ok(Resumed::Launched(meta)),
        Err(error) => {
            // The claim is ours, so failing it cannot hide another launcher's work.
            store.fail_claim(key, &claimant, &format!("Could not resume: {error}"))?;
            Err(error)
        }
    }
}

/// Resumes `binding` because a person asked for it.
///
/// A failed row is armed for another attempt only once nothing is in its way.
/// A session that still runs an agent is left alone. A shell left over from the
/// failed attempt is stopped, so the key is free for the new host.
pub fn retry(
    store: &Store,
    exe: &Path,
    acpee: &Path,
    shell: &Shell,
    binding: &Binding,
) -> Result<Resumed> {
    let state_dir = &store.directory;
    let key = &binding.session.terminal_key;
    let skipped = |reason: &str| Ok(Resumed::Skipped(reason.into()));
    match binding.phase {
        Phase::Claim => return skipped("it is being resumed right now"),
        Phase::Retired => return skipped("it was closed"),
        Phase::Active | Phase::Retry | Phase::Attention => {}
    }
    let running = "An agent is still running in that session. Exit it first, then retry.";
    if native::alive(&binding.owner_key) {
        return skipped(running);
    }
    if let Some(host) = pty::live_pty(state_dir, key) {
        if binding.phase != Phase::Attention || runs_an_agent(host.child_pid) {
            return skipped(running);
        }
        if !pty::kill_pty(state_dir, key)?.exited {
            return skipped("The session left by the failed attempt did not stop.");
        }
    }
    if binding.phase == Phase::Attention {
        store.retry(Some(key))?;
    }
    let binding = store
        .binding(key)?
        .ok_or_else(|| invalid("the saved session disappeared"))?;
    resume(store, exe, acpee, shell, &binding)
}

/// True when any process in the session is an agent, or when that cannot be told.
fn runs_an_agent(root: u32) -> bool {
    let Ok(table) = native::process_table() else {
        return true;
    };
    let mut level = vec![root];
    for _ in 0..16 {
        let mut next = Vec::new();
        for pid in &level {
            if capture::inspect_process(*pid)
                .is_ok_and(|process| capture::detect_agent(&process).is_some())
            {
                return true;
            }
            next.extend(table.children.get(pid).into_iter().flatten().copied());
        }
        if next.is_empty() {
            return false;
        }
        level = next;
    }
    true
}
