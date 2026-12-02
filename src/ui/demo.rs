//! A sample fleet for `graveyard --demo`. Nothing here touches a real session.

use std::path::PathBuf;

use super::model::{Coordinator, Snapshot, Status, Viewport};
use crate::acpee::Subagent;
use crate::activity;
use crate::sessions::Agent;

struct Sample {
    index: u8,
    agent: Agent,
    project: &'static str,
    branch: &'static str,
    status: Status,
    detail: &'static str,
    /// Seconds since the status began.
    age: Option<i64>,
    slot: Option<&'static str>,
}

fn coordinator(sample: Sample) -> Coordinator {
    let Sample {
        index,
        agent,
        project,
        branch,
        status,
        detail,
        age,
        slot,
    } = sample;
    Coordinator {
        key: format!("0195f2b0-7c10-7000-8000-0000000000{index:02}"),
        agent,
        project: project.into(),
        cwd: PathBuf::from(format!("/Users/you/code/{project}")),
        branch: Some(branch.into()),
        status,
        detail: detail.into(),
        since: age.map(|ago| activity::now() - ago),
        session_id: Some(format!("0195f2b0-7c10-7000-8000-0000000001{index:02}")),
        viewport: slot.map(|slot| Viewport {
            slot: slot.into(),
            terminal: None,
        }),
        running: !matches!(status, Status::Failed | Status::Saved),
        created_at: i64::from(index),
        workers: Vec::new(),
        held_by: Vec::new(),
    }
}

/// A sample subagent: its name and role, the agent, model and effort it runs
/// with, and the tool it is running, or `None` when it is waiting for an answer.
fn worker(
    coordinator: &Coordinator,
    (name, role): (&str, &str),
    runs: (&str, &str, &str),
    tool: Option<&str>,
) -> Subagent {
    let (profile, model, effort) = runs;
    Subagent {
        id: format!("{}-{name}-{role}", coordinator.key),
        coordinator_key: coordinator.key.clone(),
        name: name.into(),
        profile_id: profile.into(),
        role: role.into(),
        status: "running_turn".into(),
        cwd: coordinator.cwd.display().to_string(),
        current_tool: tool.map(str::to_owned),
        last_line: None,
        waiting: tool.is_none(),
        model: Some(model.into()),
        effort: Some(effort.into()),
    }
}

pub fn snapshot() -> Snapshot {
    let mut billing = coordinator(Sample {
        index: 2,
        agent: Agent::Codex,
        project: "billing",
        branch: "stripe-v4",
        status: Status::Working,
        detail: "running cargo",
        age: None,
        slot: Some("g0-01"),
    });
    billing.workers = vec![
        worker(
            &billing,
            ("webhooks", "builder"),
            ("codex", "gpt-5.4", "high"),
            Some("Edit src/webhooks.rs"),
        ),
        worker(
            &billing,
            ("webhooks", "reviewer"),
            ("claude", "Opus 5.5", "max"),
            None,
        ),
    ];
    Snapshot {
        coordinators: vec![
            coordinator(Sample {
                index: 1,
                agent: Agent::Claude,
                project: "api-gateway",
                branch: "main",
                status: Status::Waiting,
                detail: "your turn",
                age: Some(252),
                slot: Some("g0-00"),
            }),
            billing,
            coordinator(Sample {
                index: 3,
                agent: Agent::Claude,
                project: "mobile-app",
                branch: "release/2.4",
                status: Status::Working,
                detail: "thinking",
                age: Some(18),
                slot: None,
            }),
            coordinator(Sample {
                index: 4,
                agent: Agent::Grok,
                project: "infra-k8s",
                branch: "staging",
                status: Status::Idle,
                detail: "",
                age: None,
                slot: None,
            }),
            coordinator(Sample {
                index: 5,
                agent: Agent::Opencode,
                project: "edge-router",
                branch: "fix/rate-limit",
                status: Status::Failed,
                detail: "Working directory is missing. Restore it, then retry.",
                age: None,
                slot: None,
            }),
        ],
        notices: Vec::new(),
    }
}
