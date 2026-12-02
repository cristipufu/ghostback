//! What an agent's hook reports, in each agent's own spelling.
//!
//! The agents name the same things differently, and one of them does not put
//! its answer in the hook at all. This is the one place that knows:
//!
//! | | event | prompt | final answer |
//! | --- | --- | --- | --- |
//! | Claude Code, Codex, Grok | `hook_event_name` | `prompt`, in `UserPromptSubmit` | `last_assistant_message`, in `Stop` |
//! | agy | `hookEventName` | `lastUserInput`, in the first `PreInvocation` of a turn | the last model row of the transcript its `Stop` names |

use crate::files;
use crate::sessions::Agent;
use serde_json::Value;
use std::path::Path;

/// How much of the end of a transcript is read to find the last answer.
const TRANSCRIPT_TAIL: u64 = 512 * 1024;

fn text<'a>(payload: &'a Value, name: &str) -> &'a str {
    payload.get(name).and_then(Value::as_str).unwrap_or("")
}

/// The event a payload reports, as its agent names it.
pub fn event(payload: &Value) -> &str {
    match text(payload, "hook_event_name") {
        "" => text(payload, "hookEventName"),
        name => name,
    }
}

/// The prompt a turn starts on, when this payload reports the start of one.
pub fn prompt(agent: Agent, payload: &Value) -> Option<&str> {
    let said = match (agent, event(payload)) {
        // agy reports before each model call. The first of a turn is numbered zero.
        (Agent::Agy, "PreInvocation")
            if payload.get("invocationNum").and_then(Value::as_u64) == Some(0) =>
        {
            text(payload, "lastUserInput")
        }
        (Agent::Claude | Agent::Codex | Agent::Grok, "UserPromptSubmit") => text(payload, "prompt"),
        _ => return None,
    };
    Some(said).filter(|said| !said.trim().is_empty())
}

/// True when this payload reports that the agent finished a turn by itself.
pub fn ends_turn(agent: Agent, payload: &Value) -> bool {
    if event(payload) != "Stop" {
        return false;
    }
    match agent {
        // Grok reports one more stop when the session itself ends.
        Agent::Grok => matches!(text(payload, "reason"), "" | "end_turn"),
        Agent::Claude | Agent::Codex | Agent::Agy => true,
        Agent::Opencode => false,
    }
}

/// The agent's final answer to the turn this payload ends.
pub fn answer(agent: Agent, payload: &Value) -> Option<String> {
    if !ends_turn(agent, payload) {
        return None;
    }
    let said = match agent {
        Agent::Agy => last_reply(
            Path::new(text(payload, "transcriptPath")),
            text(payload, "conversationId"),
        )?,
        _ => text(payload, "last_assistant_message").to_owned(),
    };
    Some(said).filter(|said| !said.trim().is_empty())
}

/// The model's last reply in an agy transcript, after the person's last
/// message. A turn that produced no reply has none, whatever came before it.
///
/// The path is the one agy's own hook names. It is used only when it is a
/// regular `.jsonl` file under a directory named after the conversation the
/// same payload names, and only its end is read.
fn last_reply(transcript: &Path, conversation: &str) -> Option<String> {
    let names_conversation = !conversation.is_empty()
        && transcript
            .components()
            .any(|part| part.as_os_str() == conversation);
    let is_transcript = transcript.is_absolute()
        && transcript.extension().is_some_and(|ext| ext == "jsonl")
        && transcript
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_file());
    if !names_conversation || !is_transcript {
        return None;
    }
    let bytes = files::read_tail(transcript, TRANSCRIPT_TAIL).ok()?;
    let mut reply = None;
    // A tail can begin inside a row. That row does not parse and is skipped.
    for row in String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
    {
        match (text(&row, "source"), text(&row, "type")) {
            (_, "USER_INPUT") => reply = None,
            ("MODEL", "PLANNER_RESPONSE") if !text(&row, "content").trim().is_empty() => {
                reply = Some(text(&row, "content").to_owned());
            }
            _ => {}
        }
    }
    reply
}
