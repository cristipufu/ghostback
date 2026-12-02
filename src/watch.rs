//! The capture watcher.
//!
//! Every pass it looks at the sessions Graveyard launched, finds the agent
//! running in each, and records the exact conversation the agent owns. It also
//! notices sessions that ended and resumes that never confirmed. It reads the
//! process table and the agents' own files; it never talks to a terminal
//! application.

use crate::capture::{self, Cache, Evidence, Roots};
use crate::lifecycle::{Binding, CaptureOutcome, Phase};
use crate::runtime::{self, PtyMeta};
use crate::sessions::{Agent, Store};
use crate::{FaultKind, Result, activity, enroll, files, is_fault, native};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// A resume is given this long to start an agent under its host.
const CLAIM_START_SECS: i64 = 30;
/// A running resumed agent is given this long to confirm its conversation.
const CLAIM_CONFIRM_SECS: i64 = 120;
/// An agent a session was handed to is given this long. It may be new to the
/// folder and ask the person a question first, such as whether to trust it,
/// and it reports nothing until that is answered.
const HANDOVER_CONFIRM_SECS: i64 = 15 * 60;
/// A claim whose launcher died is given this long before it counts as interrupted.
const CLAIM_ORPHAN_SECS: i64 = 10;
/// A claim with a live launcher but no host is given this long.
const CLAIM_HOST_SECS: i64 = 60;
/// Retired rows nobody enrolled are kept this long.
const RETIRED_KEEP_SECS: i64 = 30 * 24 * 60 * 60;
/// How long a session that never reported a conversation is kept after its host is gone.
const UNCAPTURED_KEEP_SECS: i64 = 120;

/// What one pass saw of a session, reduced to the facts the lifecycle depends on.
#[derive(Clone, Copy, Debug)]
pub struct Observation {
    pub phase: Phase,
    /// Seconds since the row's last capture or claim.
    pub age_secs: i64,
    pub host_alive: bool,
    /// An interactive agent is running under the host.
    pub agent_running: bool,
    /// The process that owned the saved conversation is still that process.
    pub owner_alive: bool,
    pub claimant_alive: bool,
    /// The host recorded that the session ended by itself.
    pub exited: bool,
    /// The claim waits for another agent than the saved one.
    pub handed_over: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Keep,
    Retire(&'static str),
    Attention(&'static str),
}

/// Decides what a session's row should become when no agent can be captured.
///
/// It never retires a session only because its host vanished: that is what a
/// crash or a reboot looks like, and those sessions are the ones to resume.
pub fn judge(seen: &Observation) -> Verdict {
    match seen.phase {
        Phase::Retired | Phase::Attention | Phase::Retry => Verdict::Keep,
        Phase::Active => {
            if seen.owner_alive {
                Verdict::Keep
            } else if seen.host_alive && !seen.agent_running {
                Verdict::Retire("Agent exited.")
            } else if !seen.host_alive && seen.exited {
                Verdict::Retire("Session ended.")
            } else {
                Verdict::Keep
            }
        }
        Phase::Claim => {
            if seen.host_alive {
                if seen.agent_running {
                    let patience = if seen.handed_over {
                        HANDOVER_CONFIRM_SECS
                    } else {
                        CLAIM_CONFIRM_SECS
                    };
                    if seen.age_secs > patience {
                        Verdict::Attention(
                            "The agent is running, but its conversation could not be confirmed.",
                        )
                    } else {
                        Verdict::Keep
                    }
                } else if seen.age_secs > CLAIM_START_SECS {
                    Verdict::Attention("The agent exited before its conversation was acknowledged.")
                } else {
                    Verdict::Keep
                }
            } else if seen.exited {
                Verdict::Attention("The agent exited before its conversation was acknowledged.")
            } else if !seen.claimant_alive && seen.age_secs > CLAIM_ORPHAN_SECS {
                Verdict::Attention("The resume was interrupted.")
            } else if seen.age_secs > CLAIM_HOST_SECS {
                Verdict::Attention("The session host did not start.")
            } else {
                Verdict::Keep
            }
        }
    }
}

#[derive(Default)]
pub struct WatchState {
    cache: Cache,
    /// The last diagnostic written per health key, so an unchanged one costs no write.
    reported: HashMap<String, String>,
    housekeeping: Option<Instant>,
}

impl WatchState {
    fn report(&mut self, store: &Store, key: &str, value: &str) {
        if self.reported.get(key).map(String::as_str) == Some(value) {
            return;
        }
        if store.health(key, value).is_ok() {
            self.reported.insert(key.to_owned(), value.to_owned());
        }
    }
}

fn request_path(state_dir: &Path) -> PathBuf {
    state_dir.join("scan-request")
}

/// Asks the watcher to scan now instead of at its next tick.
pub fn request_scan(state_dir: &Path) {
    if files::private_dir(state_dir).is_ok() {
        let _ = std::fs::write(request_path(state_dir), b"");
    }
}

fn take_request(state_dir: &Path) -> bool {
    std::fs::remove_file(request_path(state_dir)).is_ok()
}

/// One pass over the live process table. Returns how many sessions have a confirmed conversation.
pub fn scan(store: &Store, roots: &Roots, state: &mut WatchState) -> Result<usize> {
    let enrolled = enroll::list(&store.directory);
    if enrolled.is_empty() {
        return Ok(0);
    }
    let children = native::process_tree()?;
    scan_with(store, roots, state, &enrolled, &children)
}

/// The pass itself, over a given set of sessions and process tree.
pub fn scan_with(
    store: &Store,
    roots: &Roots,
    state: &mut WatchState,
    enrolled: &[String],
    children: &HashMap<u32, Vec<u32>>,
) -> Result<usize> {
    let state_dir = &store.directory;
    let hosts: HashMap<String, PtyMeta> = runtime::list_live_ptys(state_dir)
        .into_iter()
        .map(|meta| (meta.pty_id.clone(), meta))
        .collect();
    let bindings: HashMap<String, Binding> = store
        .bindings()?
        .into_iter()
        .map(|binding| (binding.session.terminal_key.clone(), binding))
        .collect();
    let now = activity::now();
    let mut captured = 0;
    for key in enrolled {
        let host = hosts.get(key);
        let binding = bindings.get(key);
        let agent = host.and_then(|meta| {
            capture::find_agent(meta.child_pid, children, capture::inspect_process)
        });
        let diagnostic = format!("terminal.{key}");
        if let (Some(host), Some((agent, owner))) = (host, &agent) {
            let outcome = observe(
                store,
                &roots.with_grok(runtime::launch::grok_home(state_dir, key)),
                state,
                key,
                host,
                *agent,
                owner,
                binding,
                children,
            );
            let captured_now = matches!(outcome, Ok(Seen::Captured));
            match outcome {
                Ok(Seen::Captured) => {
                    captured += 1;
                    state.report(store, &diagnostic, "captured");
                }
                Ok(Seen::Unclear(reason)) => state.report(store, &diagnostic, reason),
                // A failed read says nothing about the session. Record it and move on;
                // one session's trouble must not stop the pass or demote a good row.
                Err(error) => state.report(store, &diagnostic, &error.to_string()),
            }
            if captured_now || binding.is_some_and(|b| b.phase == Phase::Active) {
                continue;
            }
        }
        let Some(binding) = binding else {
            // Enrolled, never captured, and no longer running: nothing to keep.
            if host.is_none() && launched_before(state_dir, key, now - UNCAPTURED_KEEP_SECS) {
                forget_session(state_dir, key);
            }
            continue;
        };
        if host.is_none() && binding.phase == Phase::Retired {
            // The session is over and will not be resumed. Until it is forgotten
            // the watcher would read the process table for it on every pass.
            forget_session(state_dir, key);
            continue;
        }
        let verdict = judge(&Observation {
            phase: binding.phase,
            age_secs: now.saturating_sub(binding.changed_at),
            host_alive: host.is_some(),
            agent_running: agent.is_some(),
            owner_alive: native::alive(&binding.owner_key),
            claimant_alive: native::alive(&binding.claimant),
            exited: runtime::resume::exited_cleanly(state_dir, key),
            handed_over: binding.phase == Phase::Claim
                && store.successor(key).ok().flatten().is_some(),
        });
        match verdict {
            Verdict::Keep => {}
            // A write that fails is this session's trouble alone.
            Verdict::Retire(reason) => match store.retire_if(key, binding.seen(), reason) {
                Ok(true) => activity::forget(state_dir, key),
                Ok(false) => {}
                Err(error) => state.report(store, &diagnostic, &error.to_string()),
            },
            Verdict::Attention(reason) => {
                if let Err(error) = store.attention_if(key, binding.seen(), reason) {
                    state.report(store, &diagnostic, &error.to_string());
                }
            }
        }
    }
    Ok(captured)
}

/// Drops everything kept for a session that is over: its enrollment, its turn
/// state, its exit marker and its private directory. acpee is asked to end its
/// subagents and remove their worktrees first. The directory stays when acpee
/// kept something in it, and the session is left for the next pass while the
/// sidebar is tearing it down.
fn forget_session(state_dir: &Path, key: &str) {
    match runtime::coordinator_dir(state_dir, key).map(|dir| crate::acpee::retire(&dir)) {
        Ok(retired) if retired.busy => return,
        Ok(retired) if retired.removable => runtime::launch::remove(state_dir, key),
        _ => {}
    }
    enroll::forget(state_dir, key);
    activity::forget(state_dir, key);
    runtime::resume::clear_exit(state_dir, key);
}

/// True when the session was launched before `cutoff`, or has no launch record.
fn launched_before(state_dir: &Path, key: &str, cutoff: i64) -> bool {
    runtime::Launch::load(state_dir, key).is_none_or(|launch| launch.created_at < cutoff)
}

enum Seen {
    Captured,
    Unclear(&'static str),
}

/// Records the conversation one running agent owns, when a source names it.
#[allow(clippy::too_many_arguments)]
fn observe(
    store: &Store,
    roots: &Roots,
    state: &mut WatchState,
    key: &str,
    host: &PtyMeta,
    agent: Agent,
    owner: &native::Process,
    binding: Option<&Binding>,
    children: &HashMap<u32, Vec<u32>>,
) -> Result<Seen> {
    let same_owner = binding.is_some_and(|b| b.owner_key == owner.key());
    match capture::resolve(
        binding,
        roots,
        owner,
        key,
        &host.cwd,
        &mut state.cache,
        children,
    )? {
        Evidence::Fresh(mut observed) => {
            observed.executable = agent_executable(agent, owner);
            match store.capture(&observed)? {
                outcome if outcome.captured() => Ok(Seen::Captured),
                CaptureOutcome::Mismatch => Ok(Seen::Unclear(
                    "The launched agent reported a different conversation. Saved identity was preserved.",
                )),
                _ => Ok(Seen::Unclear("An older observation was ignored.")),
            }
        }
        Evidence::Saved => Ok(Seen::Captured),
        Evidence::None => {
            let reason = if agent == Agent::Opencode {
                "Exact UI selection is unavailable. Restart the agent after graveyard setup; check plugins are enabled."
            } else {
                "Exact conversation identity is unavailable. Start the agent after setup, or inspect graveyard status."
            };
            // Only a row this same process confirmed earlier is demoted: the agent
            // dropped its conversation. A row waiting on a resume is left to `judge`.
            if let Some(binding) = binding.filter(|b| same_owner && b.phase == Phase::Active) {
                store.attention_if(key, binding.seen(), reason)?;
            }
            Ok(Seen::Unclear(reason))
        }
    }
}

/// The launcher on PATH that resolves to the running agent, or the running executable itself.
pub fn agent_executable(agent: Agent, owner: &native::Process) -> PathBuf {
    let actual = owner.executable.canonicalize().ok();
    std::env::var_os("PATH")
        .and_then(|path| {
            std::env::split_paths(&path)
                .filter(|entry| entry.is_absolute())
                .map(|entry| entry.join(agent.name()))
                .find(|candidate| {
                    actual.is_some()
                        && files::is_executable(candidate)
                        && candidate.canonicalize().ok() == actual
                })
        })
        .unwrap_or_else(|| owner.executable.clone())
}

fn housekeeping(store: &Store, state: &mut WatchState) {
    if state
        .housekeeping
        .is_some_and(|at| at.elapsed() < Duration::from_secs(600))
    {
        return;
    }
    state.housekeeping = Some(Instant::now());
    let enrolled = enroll::list(&store.directory);
    let _ = store.prune_terminal_health(&enrolled);
    let _ = store.purge_retired(&enrolled, RETIRED_KEEP_SECS);
    runtime::sweep_sockets(&store.directory);
    // Temporary files a killed writer left behind.
    for folder in ["activity", "ptys", "viewports", "enrolled"] {
        files::sweep_temporaries(&store.directory.join(folder), Duration::from_secs(600));
    }
    files::sweep_temporaries(&store.directory, Duration::from_secs(600));
}

/// Runs the watcher until it is stopped, or one pass with `once`.
pub fn watch(store: &Store, once: bool) -> Result<()> {
    let roots = Roots::from_home(&crate::runtime_env::home()?);
    let mut state = WatchState::default();
    if once {
        // Writes are guarded, so a single pass is safe beside the running watcher.
        let captured = scan(store, &roots, &mut state)?;
        store.health("watcher.last_pass", &format!("{captured} captured"))?;
        return Ok(());
    }
    let _lock = match files::Lock::acquire(&store.directory.join("watch.lock")) {
        Ok(lock) => lock,
        Err(error) if is_fault(&error, FaultKind::Busy) => {
            return Err(crate::fault(
                FaultKind::Busy,
                "the watcher is already running for this state directory",
            ));
        }
        Err(error) => return Err(error),
    };
    store.health("watcher.process", &native::brief(std::process::id())?.key())?;
    let current = std::env::current_exe()?;
    loop {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            match crate::install::homebrew_upgrade(&store.directory, &current) {
                Ok(Some(binary)) => {
                    let error = Command::new(binary)
                        .arg("--state-dir")
                        .arg(&store.directory)
                        .arg("watch")
                        .exec();
                    state.report(store, "watcher.upgrade", &error.to_string());
                }
                Err(error) => state.report(store, "watcher.upgrade", &error.to_string()),
                Ok(None) => {}
            }
        }
        housekeeping(store, &mut state);
        let busy = match scan(store, &roots, &mut state) {
            Ok(_) => {
                // Replaces an earlier error once a pass succeeds again.
                state.report(store, "watcher", "running");
                !enroll::list(&store.directory).is_empty()
            }
            Err(error) => {
                state.report(store, "watcher", &error.to_string());
                true
            }
        };
        // With nothing enrolled there is nothing to capture, so the pass is rare.
        let (step, turns) = if busy { (200, 10) } else { (500, 20) };
        for _ in 0..turns {
            if take_request(&store.directory) {
                break;
            }
            std::thread::sleep(Duration::from_millis(step));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(phase: Phase) -> Observation {
        Observation {
            phase,
            age_secs: 0,
            host_alive: false,
            agent_running: false,
            owner_alive: false,
            claimant_alive: false,
            exited: false,
            handed_over: false,
        }
    }

    #[test]
    fn a_vanished_host_is_never_retired() {
        // A crash or a reboot: nothing survived and nothing said the session ended.
        assert_eq!(judge(&seen(Phase::Active)), Verdict::Keep);
        assert_eq!(judge(&seen(Phase::Retry)), Verdict::Keep);
    }

    #[test]
    fn an_agent_that_exited_under_a_live_host_is_retired() {
        let observation = Observation {
            host_alive: true,
            ..seen(Phase::Active)
        };
        assert_eq!(judge(&observation), Verdict::Retire("Agent exited."));
        let running = Observation {
            agent_running: true,
            owner_alive: true,
            ..observation
        };
        assert_eq!(judge(&running), Verdict::Keep);
    }

    #[test]
    fn a_session_that_ended_by_itself_is_retired_after_its_host_is_gone() {
        let observation = Observation {
            exited: true,
            ..seen(Phase::Active)
        };
        assert_eq!(judge(&observation), Verdict::Retire("Session ended."));
    }

    #[test]
    fn a_claim_is_given_time_and_then_needs_attention() {
        let starting = Observation {
            host_alive: true,
            claimant_alive: true,
            age_secs: CLAIM_START_SECS,
            ..seen(Phase::Claim)
        };
        assert_eq!(judge(&starting), Verdict::Keep);
        let late = Observation {
            age_secs: CLAIM_START_SECS + 1,
            ..starting
        };
        assert!(matches!(judge(&late), Verdict::Attention(_)));
        let unconfirmed = Observation {
            agent_running: true,
            age_secs: CLAIM_CONFIRM_SECS + 1,
            ..starting
        };
        assert!(matches!(judge(&unconfirmed), Verdict::Attention(_)));
        // An agent a session was handed to may first ask the person whether to
        // trust the folder. While it runs it is waited for far longer, and the
        // wait still ends.
        let asking = Observation {
            handed_over: true,
            ..unconfirmed
        };
        assert_eq!(judge(&asking), Verdict::Keep);
        let never = Observation {
            age_secs: HANDOVER_CONFIRM_SECS + 1,
            ..asking
        };
        assert!(matches!(judge(&never), Verdict::Attention(_)));
        // One that never started is not waited for any longer than a resume.
        let absent = Observation {
            handed_over: true,
            ..late
        };
        assert!(matches!(judge(&absent), Verdict::Attention(_)));
    }

    #[test]
    fn a_claim_whose_launcher_died_is_interrupted() {
        let fresh = Observation {
            age_secs: CLAIM_ORPHAN_SECS,
            ..seen(Phase::Claim)
        };
        assert_eq!(judge(&fresh), Verdict::Keep);
        let orphan = Observation {
            age_secs: CLAIM_ORPHAN_SECS + 1,
            ..fresh
        };
        assert_eq!(
            judge(&orphan),
            Verdict::Attention("The resume was interrupted.")
        );
    }

    #[test]
    fn settled_rows_are_left_alone() {
        for phase in [Phase::Retired, Phase::Attention] {
            let observation = Observation {
                host_alive: true,
                exited: true,
                age_secs: 10_000,
                ..seen(phase)
            };
            assert_eq!(judge(&observation), Verdict::Keep);
        }
    }
}
