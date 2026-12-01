//! Terminal activity from a binding and an already-observed process view.
//! No store, process table, filesystem, or Ghostty calls.
use std::collections::BTreeMap;

use crate::lifecycle::Binding;
use crate::sessions::Agent;

use super::Activity;

/// What assembly already learned about the foreground process.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveTerminal {
    pub agent: Option<Agent>,
    pub active_tool: Option<String>,
    pub foreground_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassifiedTerminal {
    pub activity: Activity,
    pub agent: Option<Agent>,
    pub session_id: Option<String>,
    pub phase: String,
    pub status_text: String,
    pub resume_command: Option<String>,
    pub options: Vec<String>,
}

pub fn classify_terminal(
    _key: &str,
    binding: Option<Binding>,
    live: &LiveTerminal,
    is_self_ui: bool,
    _health: &BTreeMap<String, String>,
    owner_alive: bool,
    cwd_exists: bool,
) -> ClassifiedTerminal {
    if let Some(b) = binding {
        let agent = live.agent.or(Some(b.session.agent));
        let session_id = Some(b.session.session_id.to_string());
        let resume_command = b.session.command().ok();
        let options = b.options.clone();

        if matches!(b.phase.as_str(), "attention" | "claim" | "retry") || !cwd_exists {
            let status_text = if !b.reason.is_empty() {
                b.reason
            } else if !cwd_exists {
                "Working directory is missing.".into()
            } else {
                format!("Phase: {}", b.phase)
            };
            return ClassifiedTerminal {
                activity: Activity::Attention,
                agent,
                session_id,
                phase: b.phase,
                status_text,
                resume_command,
                options,
            };
        }

        if owner_alive || live.agent.is_some() {
            if let Some(tool) = &live.active_tool {
                return ClassifiedTerminal {
                    activity: Activity::Working,
                    agent,
                    session_id,
                    phase: "active".into(),
                    status_text: format!("running {tool}"),
                    resume_command,
                    options,
                };
            }
            return ClassifiedTerminal {
                activity: Activity::Waiting,
                agent,
                session_id,
                phase: "active".into(),
                status_text: "ready for prompt · waiting for input".into(),
                resume_command,
                options,
            };
        }

        let status_text = if is_self_ui {
            "graveyard (this view)".to_owned()
        } else {
            let proc_name = live.foreground_name.as_deref().unwrap_or("shell");
            format!("{proc_name} · last session retired")
        };
        return ClassifiedTerminal {
            activity: Activity::Shell,
            agent: Some(b.session.agent),
            session_id,
            phase: b.phase,
            status_text,
            resume_command,
            options,
        };
    }

    let status_text = if is_self_ui {
        "graveyard · fleet controller".to_owned()
    } else if let Some(fg) = &live.foreground_name {
        format!("foreground: {fg}")
    } else {
        "interactive shell".to_owned()
    };
    ClassifiedTerminal {
        activity: Activity::Shell,
        agent: None,
        session_id: None,
        phase: "shell".into(),
        status_text,
        resume_command: None,
        options: Vec::new(),
    }
}
