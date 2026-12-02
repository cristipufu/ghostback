//! Lifecycle hooks from the agents.
//!
//! The hooks are installed once per account, so they fire for every session of
//! that agent, including the many Graveyard did not launch. A session Graveyard
//! launched carries its key in the environment its session host set. Without
//! that key the hook returns before it opens the database or inspects a process.

use crate::handoff::thread::{self, Kind, Said};
use crate::lifecycle::{Capture, CaptureOutcome};
use crate::runtime::Launch;
use crate::sessions::{Agent, Store, hook_session, unselected};
use crate::{
    FaultKind, Result, activity, capture, enroll, handoff, invalid, is_fault, lifecycle, native,
    reported, runtime_env,
};
use serde_json::Value;
use std::io::Read;

pub const MAX_PAYLOAD_BYTES: u64 = 1_048_576;

/// How a hook invocation treats its own failures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Report nothing to the agent. Failures go to `graveyard status`.
    Quiet,
    /// Return capture failures to the caller, for diagnosis.
    Strict,
    /// The default: a session that is simply not managed is not an error.
    Normal,
}

/// The session a hook belongs to, read from the environment its host set.
struct Identity {
    key: String,
    host: String,
}

fn identity() -> Option<Identity> {
    let key = runtime_env::var("TERMINAL_KEY").ok()?;
    let host = runtime_env::var("HOST_KEY").ok()?;
    let key = uuid::Uuid::parse_str(key.trim()).ok()?.to_string();
    Some(Identity { key, host })
}

/// Reads one hook payload from `input` and applies it.
pub fn run(store: &Store, agent: Agent, input: impl Read, mode: Mode) -> Result<()> {
    let mut bytes = Vec::new();
    input.take(MAX_PAYLOAD_BYTES + 1).read_to_end(&mut bytes)?;
    // The payload is drained first so the agent never sees a closed pipe.
    // The key must name a session Graveyard launched, and this process must
    // descend from that session's host: a copied variable is not an identity.
    let Some(identity) = identity().filter(|id| {
        enroll::is_enrolled(&store.directory, &id.key)
            && native::has_ancestor_key(std::process::id(), &id.host)
    }) else {
        return match mode {
            Mode::Strict => Err(enroll::unmanaged()),
            Mode::Quiet | Mode::Normal => Ok(()),
        };
    };
    let outcome = if bytes.len() as u64 > MAX_PAYLOAD_BYTES {
        Err(invalid("hook payload exceeds the 1 MiB limit"))
    } else {
        serde_json::from_slice::<Value>(&bytes)
            .map_err(Into::into)
            .and_then(|payload| apply(store, agent, &payload, &identity))
    };
    let Err(error) = outcome else {
        return Ok(());
    };
    if is_fault(&error, FaultKind::Unmanaged) {
        // A one-shot run or a nested agent inside a managed session. It is not
        // the session's agent, and that is not a failure worth recording.
        return match mode {
            Mode::Strict => Err(error),
            Mode::Quiet | Mode::Normal => Ok(()),
        };
    }
    // A hook must not disturb the agent's prompt. The reason is kept for `status`.
    let _ = store.health(
        &format!("hook.{}", agent.name()),
        &format!("Capture skipped: {error}"),
    );
    match mode {
        Mode::Quiet => Ok(()),
        // The OpenCode bridge retries on a non-zero exit, so it needs to see failures.
        Mode::Normal if agent != Agent::Opencode => Ok(()),
        Mode::Normal | Mode::Strict => Err(error),
    }
}

/// Events that say how a turn is going. They do not name a conversation to save.
const TURN_EVENTS: [&str; 6] = [
    "Stop",
    "StopCancelled",
    "StopFailure",
    "Notification",
    "SessionEnd",
    "PostToolUse",
];

/// Applies one payload for a managed session.
fn apply(store: &Store, agent: Agent, payload: &Value, identity: &Identity) -> Result<()> {
    // An agent's word about its turns counts once it has reported the end of
    // one. Until then a start with no end would read as working for ever.
    let turn = activity::turn_for_event(agent, payload).filter(|_| {
        reported::ends_turn(agent, payload) || activity::trusted(&store.directory, agent)
    });
    if TURN_EVENTS.contains(&reported::event(payload)) {
        return report_turn(store, agent, payload, identity, turn);
    }
    let cleared = unselected(agent, payload)?;
    let tick = if agent == Agent::Opencode {
        Some(
            payload
                .get("observed_ns")
                .and_then(Value::as_str)
                .ok_or_else(|| invalid("bridge observation has no monotonic timestamp"))?
                .parse::<u64>()?,
        )
    } else {
        None
    };
    // Validate the payload before touching any process or the database.
    let session = if cleared {
        None
    } else {
        Some(hook_session(agent, payload, &identity.key)?)
    };
    let owner = owning_agent(agent, &identity.host)?;
    if agent == Agent::Opencode
        && payload.get("owner_pid").and_then(Value::as_u64) != Some(u64::from(owner.pid))
    {
        return Err(invalid(
            "bridge is not running in its owning interactive agent",
        ));
    }
    let Some(mut session) = session else {
        return store.clear_selection(
            &identity.key,
            &owner.key(),
            tick.ok_or_else(|| invalid("missing bridge timestamp"))?,
        );
    };
    // An agent reports the directory its tools last moved to. The conversation
    // belongs to the directory the coordinator was started in, and that is where
    // a resume has to run.
    if let Some(launch) = Launch::load(&store.directory, &identity.key) {
        session.cwd = launch.cwd;
    }
    let conversation = session.session_id.clone();
    let shell = native::shell_ancestor(&owner)?;
    let outcome = store.capture_observed(
        &Capture {
            session,
            shell_key: shell.key(),
            owner_key: owner.key(),
            executable: crate::watch::agent_executable(agent, &owner),
            options: capture::replay_options(agent, &owner.argv)?,
        },
        tick,
    )?;
    if outcome == CaptureOutcome::Mismatch {
        return Err(lifecycle::mismatch());
    }
    if outcome.captured() {
        if let Some(turn) = turn {
            activity::record(&store.directory, &identity.key, turn, note(payload))?;
        }
        if let Some(asked) = reported::prompt(agent, payload) {
            remember(
                store,
                identity,
                Said {
                    agent,
                    conversation: conversation.as_str(),
                    kind: Kind::Prompt,
                    text: asked,
                },
            );
        }
    }
    store.health(&format!("hook.{}", agent.name()), "captured")?;
    crate::watch::request_scan(&store.directory);
    Ok(())
}

fn note(payload: &Value) -> &str {
    payload.get("message").and_then(Value::as_str).unwrap_or("")
}

/// Adds a prompt or an answer to the coordinator's thread, for an agent a
/// coordinator can be handed to or from. A turn that cannot be recorded does
/// not disturb the agent; the reason is kept for `status`.
fn remember(store: &Store, identity: &Identity, said: Said<'_>) {
    if !handoff::supports(said.agent) {
        return;
    }
    let recorded = crate::runtime::coordinator_dir(&store.directory, &identity.key)
        .and_then(|dir| thread::record(&dir, said));
    if let Err(error) = recorded {
        let _ = store.health(
            &format!("thread.{}", said.agent.name()),
            &format!("Turn not recorded: {error}"),
        );
    }
}

/// Records a turn state and, at the end of a turn, the agent's final answer,
/// but only for the process that owns the saved conversation. A one-shot run
/// or a subagent inside the session fires the same hooks, and must not make its
/// coordinator look like it is waiting or speak in its thread.
fn report_turn(
    store: &Store,
    agent: Agent,
    payload: &Value,
    identity: &Identity,
    turn: Option<activity::Turn>,
) -> Result<()> {
    let ended = reported::ends_turn(agent, payload);
    let turn = turn.filter(|turn| {
        *turn == activity::Turn::Blocked
            || activity::load(&store.directory, &identity.key).is_none_or(|now| now.turn != *turn)
    });
    // Nothing would change, so no process is inspected and the database stays closed.
    if turn.is_none() && !ended {
        return Ok(());
    }
    let Ok(owner) = owning_agent(agent, &identity.host) else {
        return Ok(());
    };
    let Some(binding) = store
        .binding(&identity.key)?
        .filter(|binding| binding.owner_key == owner.key())
    else {
        return Ok(());
    };
    if ended {
        activity::trust(&store.directory, agent);
    }
    if let Some(turn) = turn {
        activity::record(&store.directory, &identity.key, turn, note(payload))?;
    }
    if let Some(answer) = reported::answer(agent, payload) {
        remember(
            store,
            identity,
            Said {
                agent,
                conversation: binding.session.session_id.as_str(),
                kind: Kind::Answer,
                text: &answer,
            },
        );
    }
    Ok(())
}

/// The agent process this hook runs under, when that process is the session's
/// own agent: an interactive run of this agent with no other agent between it
/// and the session host. A one-shot run or an agent started inside another one
/// is its own conversation, and is not managed.
fn owning_agent(agent: Agent, host: &str) -> Result<native::Process> {
    let mut pid = native::brief(std::process::id())?.parent;
    let mut owner: Option<native::Process> = None;
    let mut under_another = false;
    for _ in 0..32 {
        if pid <= 1 {
            break;
        }
        let process = capture::inspect_process(pid)?;
        if process.key() == host {
            return owner.ok_or_else(|| {
                if under_another {
                    // Grok also runs the hooks it finds in Claude Code's
                    // settings. A hook that is another agent's is not this
                    // session's, and that is not a failure.
                    enroll::unmanaged()
                } else {
                    invalid("hook has no owning interactive agent process")
                }
            });
        }
        let parent = process.parent;
        match capture::detect_agent(&process) {
            // An agent above the owner means the owner was started inside it.
            Some(_) if owner.is_some() => return Err(enroll::unmanaged()),
            Some(found) if found == agent => {
                if crate::agents::interactive(agent, &process.argv) {
                    owner = Some(process);
                } else if !is_own_server(agent, &process) {
                    return Err(enroll::unmanaged());
                }
            }
            Some(_) => under_another = true,
            None => {}
        }
        pid = parent;
    }
    Err(invalid("hook is not running under its session host"))
}

/// Codex can run its hooks in an app-server child of the interactive process.
fn is_own_server(agent: Agent, process: &native::Process) -> bool {
    agent == Agent::Codex && process.argv.get(1).is_some_and(|arg| arg == "app-server")
}
