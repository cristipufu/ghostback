//! Per-session MCP configuration, model/effort flag translation, and harness launch commands.
use crate::runtime::TaskRole;
use crate::sessions::{Agent, shell_quote};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentLaunchOptions {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub extra_args: Vec<String>,
}

impl AgentLaunchOptions {
    /// Merges explicit launch options with inline `@model [effort]` options extracted from a prompt.
    pub fn merged_with_inline(self, inline: Self) -> Self {
        let mut extra_args = inline.extra_args;
        extra_args.extend(self.extra_args);
        Self {
            model: self.model.or(inline.model),
            effort: self.effort.or(inline.effort),
            extra_args,
        }
    }
}

const KNOWN_EFFORTS: &[&str] = &["minimal", "low", "medium", "high", "xhigh", "max", "off"];

/// Parses model and reasoning effort, supporting both explicit fields (`model="sol-6.1"`, `effort="xhigh"`)
/// and natural-language combined strings (`model="sol 6.1 xhigh"`, `effort=None`).
pub fn parse_model_and_effort(
    model: Option<&str>,
    effort: Option<&str>,
) -> (Option<String>, Option<String>) {
    let clean_token = |s: &str| -> String {
        s.chars()
            .filter(|c| !c.is_control() && *c != '"' && *c != '\'')
            .collect::<String>()
            .trim()
            .to_owned()
    };

    let mut resolved_effort = effort
        .map(clean_token)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase());

    let raw_model = model.map(clean_token).unwrap_or_default();
    if raw_model.is_empty() {
        return (None, resolved_effort);
    }

    let mut parts: Vec<&str> = raw_model.split_whitespace().collect();
    if resolved_effort.is_none()
        && parts.len() >= 2
        && let Some(&last) = parts.last()
    {
        let lower = last.to_ascii_lowercase();
        if KNOWN_EFFORTS.contains(&lower.as_str()) {
            resolved_effort = Some(lower);
            parts.pop();
        }
    }

    let normalized_model = parts.join("-");
    let resolved_model = if normalized_model.is_empty() {
        None
    } else {
        Some(normalized_model)
    };
    (resolved_model, resolved_effort)
}

/// Extracts an optional leading `@<model> [effort]` prefix from a prompt/goal string.
/// For example, `"@sol-6.1 xhigh Review my diff"` -> `(opts{model: Some("sol-6.1"), effort: Some("xhigh")}, "Review my diff")`.
pub fn extract_inline_launch_options(raw_goal: &str) -> (AgentLaunchOptions, String) {
    extract_inline_launch_options_for_role(raw_goal, TaskRole::Reviewer)
}

/// Extracts an optional leading `@<model> [effort]` prefix from a prompt/goal string,
/// falling back to `role.default_goal()` when no explicit prompt text follows the prefix.
pub fn extract_inline_launch_options_for_role(
    raw_goal: &str,
    role: TaskRole,
) -> (AgentLaunchOptions, String) {
    let trimmed = raw_goal.trim();
    let Some(rest) = trimmed.strip_prefix('@') else {
        return (AgentLaunchOptions::default(), trimmed.to_owned());
    };
    let mut parts = rest.split_whitespace();
    let Some(first_token) = parts.next() else {
        return (AgentLaunchOptions::default(), trimmed.to_owned());
    };
    let mut model_tokens = vec![first_token];
    let mut effort: Option<String> = None;

    let tokens: Vec<&str> = parts.collect();
    let mut consumed = 0;
    if let Some(&t0) = tokens.first()
        && t0.chars().all(|c| c.is_ascii_digit() || c == '.')
    {
        model_tokens.push(t0);
        consumed += 1;
    }
    if let Some(&t_eff) = tokens.get(consumed) {
        let lower = t_eff.to_ascii_lowercase();
        if KNOWN_EFFORTS.contains(&lower.as_str()) {
            effort = Some(lower);
            consumed += 1;
        }
    }
    let remaining_text = tokens[consumed..].join(" ");
    let raw_model = model_tokens.join(" ");
    let (model, parsed_effort) = parse_model_and_effort(Some(&raw_model), effort.as_deref());
    let goal = if remaining_text.trim().is_empty() {
        role.default_goal().to_owned()
    } else {
        remaining_text
    };
    (
        AgentLaunchOptions {
            model,
            effort: parsed_effort,
            extra_args: Vec::new(),
        },
        goal,
    )
}

/// Translates `AgentLaunchOptions` (`model`, `effort`, `extra_args`) into native CLI flags for the target harness.
/// Note: Top-level interactive `opencode` does not accept `--model` on the CLI; its model is injected via `OPENCODE_CONFIG_CONTENT`.
pub fn build_agent_model_effort_args(agent: Agent, opts: &AgentLaunchOptions) -> Vec<String> {
    let (model, effort) = parse_model_and_effort(opts.model.as_deref(), opts.effort.as_deref());
    let mut args = Vec::new();
    match agent {
        Agent::Codex => {
            if let Some(m) = model {
                args.push("-m".into());
                args.push(m);
            }
            if let Some(e) = effort {
                args.push("-c".into());
                args.push(format!("model_reasoning_effort=\"{e}\""));
            }
        }
        Agent::Claude | Agent::Agy => {
            if let Some(m) = model {
                args.push("--model".into());
                args.push(m);
            }
            if let Some(e) = effort {
                args.push("--effort".into());
                args.push(e);
            }
        }
        Agent::Opencode => {
            // Top-level interactive `opencode` configures model via `OPENCODE_CONFIG_CONTENT` JSON.
        }
        Agent::Grok => {
            if let Some(m) = model {
                args.push("--model".into());
                args.push(m);
            }
            if let Some(e) = effort {
                args.push("--reasoning-effort".into());
                args.push(e);
            }
        }
    }
    if crate::agents::validate_delegate_args(agent, &opts.extra_args).is_ok() {
        for extra in &opts.extra_args {
            let clean: String = extra.chars().filter(|c| !c.is_control()).collect();
            let trimmed = clean.trim();
            if !trimmed.is_empty() {
                args.push(trimmed.to_owned());
            }
        }
    }
    args
}

pub fn mcp_config_json(exe: &Path, state_dir: &Path) -> Value {
    mcp_config_json_with_env(exe, state_dir, &[])
}

pub fn mcp_config_json_with_env(exe: &Path, state_dir: &Path, extra_env: &[(&str, &str)]) -> Value {
    let mut env_map = serde_json::Map::new();
    env_map.insert(
        "GRAVEYARD_STATE_DIR".to_owned(),
        Value::String(state_dir.to_string_lossy().into_owned()),
    );
    for &(k, v) in extra_env {
        env_map.insert(k.to_owned(), Value::String(v.to_owned()));
    }
    json!({
        "mcpServers": {
            "graveyard": {
                "command": exe.to_string_lossy(),
                "args": ["--state-dir", state_dir.to_string_lossy(), "mcp"],
                "env": env_map
            }
        }
    })
}

pub fn ensure_agy_workspace_dir(
    exe: &Path,
    state_dir: &Path,
    task_id: Option<&str>,
    extra_env: &[(&str, &str)],
    role: Option<TaskRole>,
) -> Option<PathBuf> {
    let ws_name = match task_id {
        Some(tid) if !tid.is_empty() => format!("agy-ws-{tid}"),
        _ => "agy-workspace".to_owned(),
    };
    let ws_dir = state_dir.join(ws_name);
    let plugin_dir = ws_dir.join(".agents").join("plugins").join("graveyard");
    let _ = std::fs::create_dir_all(ws_dir.join(".git"));
    let _ = std::fs::create_dir_all(&plugin_dir);
    let instructions = match task_id.filter(|tid| !tid.is_empty()) {
        Some(tid) => {
            child_session_instructions(exe, state_dir, tid, role.unwrap_or(TaskRole::Worker))
        }
        None => orchestration_instructions(exe, state_dir),
    };
    let _ = std::fs::write(ws_dir.join("AGENTS.md"), instructions);
    let _ = std::fs::write(
        plugin_dir.join("plugin.json"),
        r#"{"name":"graveyard","version":"0.1.0","description":"Graveyard coding agents coordinator"}"#,
    );
    if let Ok(mcp_body) =
        serde_json::to_string_pretty(&mcp_config_json_with_env(exe, state_dir, extra_env))
    {
        let _ = std::fs::write(plugin_dir.join("mcp_config.json"), mcp_body);
    }
    Some(ws_dir)
}

pub fn ensure_mcp_config_file(exe: &Path, state_dir: &Path) -> Option<PathBuf> {
    ensure_mcp_config_file_for_task(exe, state_dir, None, None, None)
}

pub fn ensure_mcp_config_file_for_task(
    exe: &Path,
    state_dir: &Path,
    task_id: Option<&str>,
    parent_key: Option<&str>,
    role: Option<TaskRole>,
) -> Option<PathBuf> {
    let _ = std::fs::create_dir_all(state_dir);
    let mut extra_env = Vec::new();
    let child_task = task_id.filter(|s| !s.is_empty());
    if let Some(tid) = child_task {
        extra_env.push(("GRAVEYARD_TASK_ID", tid));
        extra_env.push((
            "GRAVEYARD_TASK_ROLE",
            role.unwrap_or(TaskRole::Worker).as_str(),
        ));
    }
    if let Some(pk) = parent_key.filter(|s| !s.is_empty()) {
        extra_env.push(("GRAVEYARD_PARENT_KEY", pk));
    }
    let _ = ensure_agy_workspace_dir(exe, state_dir, task_id, &extra_env, role);
    let filename = match task_id.filter(|s| !s.is_empty()) {
        Some(tid) => format!("mcp-task-{tid}.json"),
        None => "mcp-config.json".to_owned(),
    };
    let path = state_dir.join(filename);
    let body =
        serde_json::to_string_pretty(&mcp_config_json_with_env(exe, state_dir, &extra_env)).ok()?;
    std::fs::write(&path, body).ok()?;
    Some(path)
}

pub fn orchestration_instructions(exe: &Path, state_dir: &Path) -> String {
    let gb_cmd = format!(
        "{} --state-dir {}",
        shell_quote(&exe.to_string_lossy()),
        shell_quote(&state_dir.to_string_lossy())
    );
    format!(
        "[Graveyard · Cross-Harness Agent Orchestration]\n\
         You have native Graveyard MCP tools (`graveyard_delegate`, `graveyard_ask`, `graveyard_reply`, `graveyard_wait`, `graveyard_tasks`) and the `graveyard` CLI.\n\
         Fan-out and a reviewer loop are two different jobs.\n\
         - Fan-out: call `graveyard_delegate` once per worker or advisor with `wait` set to false and `work_directory` set to that child's directory \
         (or run `{gb_cmd} delegate --to <agent> --role <role> --cwd <work_directory> \"<prompt>\"` and omit `--wait`). \
         Then call `graveyard_wait` once with `task_ids` naming every task \
         (or `{gb_cmd} wait --task <id> --task <id> --for child`). \
         A reply with status `done` is a report to review, gate, and push. It is not a sign-off. \
         A reply with status `comment` is blocked; answer it with `graveyard_ask`.\n\
         - Reviewer loop: call `graveyard_delegate` with `role` `reviewer`. Leaving `wait` unset may still wait. \
         If the reviewer replies `changes_requested`, fix the reported issues and call `graveyard_ask` until the reviewer replies `approved`. \
         Only `approved` closes that loop.\n\
         - If a wait window finishes while the peer agent is still working, call `graveyard_wait` again \
         (or `{gb_cmd} wait --task <task_id> --for child`)."
    )
}

/// How a child reports back. Worker and advisor share one report protocol.
/// The text avoids telling the child to open further agents.
pub fn child_reply_protocol(exe: &Path, state_dir: &Path, task_id: &str, role: TaskRole) -> String {
    let gb_cmd = format!(
        "{} --state-dir {}",
        shell_quote(&exe.to_string_lossy()),
        shell_quote(&state_dir.to_string_lossy())
    );
    match role {
        TaskRole::Reviewer => format!(
            "Reply to the parent with the `graveyard_reply` tool or the CLI.\n\
             To send findings and wait for the next revision, use status `changes_requested`:\n\
             {gb_cmd} reply --task {task_id} --status changes_requested --wait \"<findings>\"\n\
             When the work is ready to sign off, use status `approved`:\n\
             {gb_cmd} reply --task {task_id} --status approved \"<sign-off>\""
        ),
        TaskRole::Worker | TaskRole::Advisor => format!(
            "Reply to the parent with the `graveyard_reply` tool or the CLI.\n\
             When the report is ready, use status `done`:\n\
             {gb_cmd} reply --task {task_id} --status done \"<report>\"\n\
             If you are blocked and need an answer before continuing, use status `comment` and wait:\n\
             {gb_cmd} reply --task {task_id} --status comment --wait \"<question>\""
        ),
    }
}

pub fn child_session_instructions(
    exe: &Path,
    state_dir: &Path,
    task_id: &str,
    role: TaskRole,
) -> String {
    format!(
        "[Graveyard · Child session {task_id}]\n\
         You report to the parent on this task. Do not open further agents.\n\
         {}\n",
        child_reply_protocol(exe, state_dir, task_id, role)
    )
}

/// Returns `(cli_args, env_pairs)` that inject the Graveyard MCP server and orchestration instructions
/// purely into the launched session without touching global user configuration files.
pub fn per_session_mcp_args_and_env(
    exe: &Path,
    state_dir: &Path,
    agent: Agent,
) -> (Vec<String>, Vec<(String, String)>) {
    per_session_mcp_args_and_env_with_options(
        exe,
        state_dir,
        agent,
        &AgentLaunchOptions::default(),
        None,
        None,
        None,
    )
}

pub fn per_session_mcp_args_and_env_with_options(
    exe: &Path,
    state_dir: &Path,
    agent: Agent,
    opts: &AgentLaunchOptions,
    task_id: Option<&str>,
    parent_key: Option<&str>,
    role: Option<TaskRole>,
) -> (Vec<String>, Vec<(String, String)>) {
    let child_task = task_id.filter(|s| !s.is_empty());
    let mcp_filename = match child_task {
        Some(tid) => format!("mcp-task-{tid}.json"),
        None => "mcp-config.json".to_owned(),
    };
    let mcp_path = state_dir.join(mcp_filename);
    let instructions = match child_task {
        Some(tid) => {
            child_session_instructions(exe, state_dir, tid, role.unwrap_or(TaskRole::Worker))
        }
        None => orchestration_instructions(exe, state_dir),
    };
    let (resolved_model, _) = parse_model_and_effort(opts.model.as_deref(), opts.effort.as_deref());
    let mut args = Vec::new();
    let mut envs = vec![
        (
            "GRAVEYARD_STATE_DIR".to_owned(),
            state_dir.to_string_lossy().into_owned(),
        ),
        (
            "GRAVEYARD_MCP_CONFIG".to_owned(),
            mcp_path.to_string_lossy().into_owned(),
        ),
    ];
    if child_task.is_none() {
        envs.push(("GRAVEYARD_PARENT_AGENT".to_owned(), agent.name().to_owned()));
    }

    match agent {
        Agent::Claude => {
            args.push("--mcp-config".into());
            args.push(mcp_path.to_string_lossy().into_owned());
            args.push("--allowedTools".into());
            args.push("mcp__graveyard__*,Bash(*graveyard*)".into());
            args.push("--append-system-prompt".into());
            args.push(instructions);
        }
        Agent::Codex => {
            let cmd_toml = serde_json::to_string(&exe.to_string_lossy().as_ref())
                .unwrap_or_else(|_| "\"graveyard\"".into());
            let args_toml = serde_json::to_string(&vec![
                "--state-dir".to_owned(),
                state_dir.to_string_lossy().into_owned(),
                "mcp".to_owned(),
            ])
            .unwrap_or_else(|_| "[\"mcp\"]".into());
            let state_toml = serde_json::to_string(&state_dir.to_string_lossy().as_ref())
                .unwrap_or_else(|_| "\"\"".into());
            let instr_toml = serde_json::to_string(&instructions).unwrap_or_else(|_| "\"\"".into());
            args.push("-c".into());
            args.push(format!("mcp_servers.graveyard.command={cmd_toml}"));
            args.push("-c".into());
            args.push(format!("mcp_servers.graveyard.args={args_toml}"));
            args.push("-c".into());
            args.push(format!(
                "mcp_servers.graveyard.env.GRAVEYARD_STATE_DIR={state_toml}"
            ));
            args.push("-c".into());
            args.push("mcp_servers.graveyard.tool_timeout_sec=1800".into());
            args.push("-c".into());
            args.push("mcp_servers.graveyard.startup_timeout_sec=30".into());
            if let Some(tid) = child_task
                && let Ok(tid_toml) = serde_json::to_string(tid)
            {
                args.push("-c".into());
                args.push(format!(
                    "mcp_servers.graveyard.env.GRAVEYARD_TASK_ID={tid_toml}"
                ));
                let role_name = role.unwrap_or(TaskRole::Worker).as_str();
                if let Ok(role_toml) = serde_json::to_string(role_name) {
                    args.push("-c".into());
                    args.push(format!(
                        "mcp_servers.graveyard.env.GRAVEYARD_TASK_ROLE={role_toml}"
                    ));
                }
                args.push("-a".into());
                args.push("never".into());
            } else {
                args.push("-c".into());
                args.push("mcp_servers.graveyard.env.GRAVEYARD_PARENT_AGENT=\"codex\"".into());
            }
            if let Some(pk) = parent_key.filter(|s| !s.is_empty())
                && let Ok(pk_toml) = serde_json::to_string(pk)
            {
                args.push("-c".into());
                args.push(format!(
                    "mcp_servers.graveyard.env.GRAVEYARD_PARENT_KEY={pk_toml}"
                ));
            }
            args.push("-c".into());
            args.push(format!("developer_instructions={instr_toml}"));
        }
        Agent::Agy => {
            let ws_name = match child_task {
                Some(tid) => format!("agy-ws-{tid}"),
                None => "agy-workspace".to_owned(),
            };
            let ws_dir = state_dir.join(ws_name);
            args.push("--add-dir".into());
            args.push(ws_dir.to_string_lossy().into_owned());
        }
        Agent::Opencode => {
            let mut env_obj = serde_json::Map::new();
            env_obj.insert(
                "GRAVEYARD_STATE_DIR".to_owned(),
                Value::String(state_dir.to_string_lossy().into_owned()),
            );
            if let Some(tid) = child_task {
                env_obj.insert(
                    "GRAVEYARD_TASK_ID".to_owned(),
                    Value::String(tid.to_owned()),
                );
                env_obj.insert(
                    "GRAVEYARD_TASK_ROLE".to_owned(),
                    Value::String(role.unwrap_or(TaskRole::Worker).as_str().to_owned()),
                );
            } else {
                env_obj.insert(
                    "GRAVEYARD_PARENT_AGENT".to_owned(),
                    Value::String("opencode".to_owned()),
                );
            }
            if let Some(pk) = parent_key.filter(|s| !s.is_empty()) {
                env_obj.insert(
                    "GRAVEYARD_PARENT_KEY".to_owned(),
                    Value::String(pk.to_owned()),
                );
            }
            let mut oc_root = serde_json::Map::new();
            if let Some(m) = resolved_model {
                oc_root.insert("model".to_owned(), Value::String(m));
            }
            oc_root.insert(
                "mcp".to_owned(),
                json!({
                    "graveyard": {
                        "type": "local",
                        "command": [
                            exe.to_string_lossy(),
                            "--state-dir",
                            state_dir.to_string_lossy(),
                            "mcp"
                        ],
                        "environment": env_obj,
                        "enabled": true
                    }
                }),
            );
            envs.push((
                "OPENCODE_CONFIG_CONTENT".to_owned(),
                Value::Object(oc_root).to_string(),
            ));
        }
        Agent::Grok => {
            args.push("--rules".into());
            args.push(instructions);
        }
    }
    (args, envs)
}

fn user_shell() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|s| s.starts_with('/') && !s.chars().any(char::is_control))
        .unwrap_or_else(|| "/bin/zsh".into())
}

/// The acpee process and state directory baked into one coordinator launch.
pub struct CoordinatorTarget<'a> {
    pub key: &'a str,
    pub acpee: &'a Path,
}

pub fn coordinator_instructions() -> &'static str {
    "[Graveyard]\n\
     You are a coordinator. Subagents are ACP sessions owned by acpee, not terminals.\n\
     Use the acpee MCP tools: list_profiles, spawn_agents, dispatch_prompts, await_events, resolve_interrupt, steer_or_cancel, inspect_agent, merge_worktree.\n\
     Start subagents with spawn_agents. Watch them with await_events. Answer questions and permission requests with resolve_interrupt.\n\
     Do not open more Graveyard terminals or Ghostty panes for subagents.\n"
}

/// Writes the per-coordinator MCP files. The command string can be built before
/// this runs; spawning is what creates the directory.
pub fn prepare_coordinator(
    state_dir: &Path,
    agent: Agent,
    coordinator: &CoordinatorTarget<'_>,
) -> Result<(), crate::Error> {
    let dir = crate::acpee::ensure_coordinator_dir(state_dir, coordinator.key)?;
    let endpoint = crate::acpee::endpoint(coordinator.acpee, &dir);
    crate::acpee::write_private(
        &dir.join("mcp.json"),
        &crate::acpee::mcp_servers_json(&endpoint)?,
    )?;
    match agent {
        Agent::Grok => prepare_grok_home(&dir, &endpoint)?,
        Agent::Agy => prepare_agy_workspace(&dir, &endpoint)?,
        Agent::Opencode => {
            crate::acpee::write_private(&dir.join("INSTRUCTIONS.md"), coordinator_instructions())?;
        }
        Agent::Claude | Agent::Codex => {}
    }
    Ok(())
}

pub fn coordinator_launch_parts(
    state_dir: &Path,
    agent: Agent,
    opts: &AgentLaunchOptions,
    coordinator: &CoordinatorTarget<'_>,
) -> (Vec<String>, Vec<(String, String)>) {
    let dir = crate::acpee::coordinator_path(state_dir, coordinator.key)
        .unwrap_or_else(|_| state_dir.join("coordinators").join("invalid"));
    let endpoint = crate::acpee::endpoint(coordinator.acpee, &dir);
    let instructions = coordinator_instructions();
    let (resolved_model, _) = parse_model_and_effort(opts.model.as_deref(), opts.effort.as_deref());
    let mut args = Vec::new();
    let mut envs = vec![(
        "ACPEE_STATE_DIR".to_owned(),
        dir.to_string_lossy().into_owned(),
    )];
    match agent {
        Agent::Claude => {
            args.push("--mcp-config".into());
            args.push(dir.join("mcp.json").to_string_lossy().into_owned());
            args.push("--allowedTools".into());
            args.push("mcp__acpee__*".into());
            args.push("--append-system-prompt".into());
            args.push(instructions.to_owned());
        }
        Agent::Codex => {
            let cmd_toml =
                serde_json::to_string(&endpoint.command).unwrap_or_else(|_| "\"acpee\"".into());
            let args_toml =
                serde_json::to_string(&endpoint.args).unwrap_or_else(|_| "[\"stdio\"]".into());
            let instr_toml = serde_json::to_string(instructions).unwrap_or_else(|_| "\"\"".into());
            args.push("-c".into());
            args.push(format!("mcp_servers.acpee.command={cmd_toml}"));
            args.push("-c".into());
            args.push(format!("mcp_servers.acpee.args={args_toml}"));
            args.push("-c".into());
            args.push("mcp_servers.acpee.tool_timeout_sec=1800".into());
            args.push("-c".into());
            args.push("mcp_servers.acpee.startup_timeout_sec=30".into());
            args.push("-c".into());
            args.push(format!("developer_instructions={instr_toml}"));
        }
        Agent::Agy => {
            args.push("--add-dir".into());
            args.push(dir.join("agy-workspace").to_string_lossy().into_owned());
        }
        Agent::Opencode => {
            let mut oc_root = serde_json::Map::new();
            if let Some(model) = resolved_model {
                oc_root.insert("model".to_owned(), Value::String(model));
            }
            oc_root.insert(
                "instructions".to_owned(),
                json!([dir.join("INSTRUCTIONS.md").to_string_lossy()]),
            );
            oc_root.insert(
                "mcp".to_owned(),
                json!({
                    "acpee": {
                        "type": "local",
                        "command": std::iter::once(endpoint.command.clone()).chain(endpoint.args.clone()).collect::<Vec<_>>(),
                        "enabled": true
                    }
                }),
            );
            envs.push((
                "OPENCODE_CONFIG_CONTENT".to_owned(),
                Value::Object(oc_root).to_string(),
            ));
        }
        Agent::Grok => {
            args.push("--no-subagents".into());
            args.push("--rules".into());
            args.push(instructions.to_owned());
            envs.push((
                "GROK_HOME".to_owned(),
                dir.join("grok-home").to_string_lossy().into_owned(),
            ));
        }
    }
    (args, envs)
}

fn prepare_agy_workspace(
    dir: &Path,
    endpoint: &crate::acpee::Endpoint,
) -> Result<(), crate::Error> {
    let workspace = dir.join("agy-workspace");
    let plugin = workspace.join(".agents").join("plugins").join("acpee");
    std::fs::create_dir_all(workspace.join(".git"))?;
    std::fs::create_dir_all(&plugin)?;
    crate::acpee::write_private(&workspace.join("AGENTS.md"), coordinator_instructions())?;
    crate::acpee::write_private(
        &plugin.join("plugin.json"),
        r#"{"name":"acpee","version":"0.1.1","description":"ACP supervisor for this Graveyard coordinator"}"#,
    )?;
    crate::acpee::write_private(
        &plugin.join("mcp_config.json"),
        &crate::acpee::mcp_servers_json(endpoint)?,
    )?;
    Ok(())
}

fn prepare_grok_home(dir: &Path, endpoint: &crate::acpee::Endpoint) -> Result<(), crate::Error> {
    let home = dir.join("grok-home");
    std::fs::create_dir_all(&home)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700))?;
    }
    if let Some(user_home) = std::env::var_os("HOME").filter(|home| !home.is_empty()) {
        let user_home = PathBuf::from(user_home);
        let _ = link_regular_file(
            &user_home.join(".grok").join("auth.json"),
            &home.join("auth.json"),
        );
        let mut body = read_regular_limited(&user_home.join(".grok").join("config.toml"), 262_144)
            .unwrap_or_default();
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
        if !body.contains("[mcp_servers.acpee]") {
            body.push_str(&grok_mcp_table(endpoint));
        }
        crate::acpee::write_private(&home.join("config.toml"), &body)?;
    } else {
        crate::acpee::write_private(&home.join("config.toml"), &grok_mcp_table(endpoint))?;
    }
    Ok(())
}

fn grok_mcp_table(endpoint: &crate::acpee::Endpoint) -> String {
    let args = endpoint
        .args
        .iter()
        .map(|arg| toml_basic(arg))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "\n[mcp_servers.acpee]\ncommand = {}\nargs = [{}]\nenabled = true\nstartup_timeout_sec = 30\ntool_timeout_sec = 1800\n",
        toml_basic(&endpoint.command),
        args
    )
}

fn toml_basic(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn read_regular_limited(path: &Path, limit: u64) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() || meta.len() > limit {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    (text.len() as u64 <= limit).then_some(text)
}

fn link_regular_file(source: &Path, dest: &Path) -> Result<(), crate::Error> {
    if dest.symlink_metadata().is_ok() {
        return Ok(());
    }
    let meta = std::fs::symlink_metadata(source)?;
    if !meta.file_type().is_file() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(source, dest)?;
    }
    Ok(())
}

/// Builds a shell launch command for a coordinator started from Graveyard.
/// The acpee MCP is injected into that session only. The binary is not executed here.
pub fn build_parent_launch_command(
    exe: &Path,
    state_dir: &Path,
    agent: Agent,
    opts: &AgentLaunchOptions,
    cwd: &Path,
    coordinator: &CoordinatorTarget<'_>,
) -> String {
    let (mcp_args, mcp_envs) = coordinator_launch_parts(state_dir, agent, opts, coordinator);
    let model_args = build_agent_model_effort_args(agent, opts);
    let mut quoted_args = Vec::new();
    for arg in mcp_args.iter().chain(model_args.iter()) {
        quoted_args.push(shell_quote(arg));
    }
    let flags_str = if quoted_args.is_empty() {
        String::new()
    } else {
        format!(" {}", quoted_args.join(" "))
    };
    let agent_invocation = format!("{}{flags_str}", agent.name());
    let shell = user_shell();
    let exe_dir = exe
        .parent()
        .map(|parent| parent.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut exports = vec![format!("PATH={}:$PATH", shell_quote(&exe_dir))];
    for (key, value) in mcp_envs {
        exports.push(format!("{key}={}", shell_quote(&value)));
    }
    let directory = shell_quote(&cwd.to_string_lossy());
    let inner = format!(
        "cd {directory} && export {}; {agent_invocation}; exec {}",
        exports.join(" "),
        shell_quote(&shell)
    );
    format!("{} -lic {}", shell_quote(&shell), shell_quote(&inner))
}

pub fn build_child_bootstrap_prompt(
    exe: &Path,
    state_dir: &Path,
    task_id: &str,
    parent_agent: Option<Agent>,
    child_agent: Agent,
    role: TaskRole,
    goal: &str,
) -> String {
    let parent_label = parent_agent
        .map(|a| a.name().to_ascii_uppercase())
        .unwrap_or_else(|| "PARENT".into());
    let child_label = child_agent.name().to_ascii_uppercase();
    let role_label = role.label().to_ascii_uppercase();
    let brief = format!(
        "[Graveyard · Cross-Harness Task {task_id}]\n\
         Parent Harness: {parent_label}\n\
         Your Harness & Role: {child_label} ({role_label})\n\n\
         Task / Brief from {parent_label}:\n\
         {goal}"
    );
    // A brief that already names the reply tool keeps its own report rules.
    if goal.contains("graveyard_reply") {
        brief
    } else {
        format!(
            "{brief}\n\n{}",
            child_reply_protocol(exe, state_dir, task_id, role)
        )
    }
}

#[allow(clippy::too_many_arguments)]
pub fn build_child_launch_command(
    exe: &Path,
    state_dir: &Path,
    task_id: &str,
    parent_terminal_key: &str,
    parent_agent: Option<Agent>,
    child_agent: Agent,
    role: TaskRole,
    goal: &str,
) -> String {
    build_child_launch_command_with_options(
        exe,
        state_dir,
        task_id,
        parent_terminal_key,
        parent_agent,
        child_agent,
        role,
        goal,
        &AgentLaunchOptions::default(),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn build_child_launch_command_with_options(
    exe: &Path,
    state_dir: &Path,
    task_id: &str,
    parent_terminal_key: &str,
    parent_agent: Option<Agent>,
    child_agent: Agent,
    role: TaskRole,
    goal: &str,
    opts: &AgentLaunchOptions,
) -> String {
    let prompt = build_child_bootstrap_prompt(
        exe,
        state_dir,
        task_id,
        parent_agent,
        child_agent,
        role,
        goal,
    );
    let quoted_prompt = shell_quote(&prompt);
    let (mcp_args, mcp_envs) = per_session_mcp_args_and_env_with_options(
        exe,
        state_dir,
        child_agent,
        opts,
        Some(task_id),
        Some(parent_terminal_key),
        Some(role),
    );
    let model_args = build_agent_model_effort_args(child_agent, opts);
    let mut quoted_flags = Vec::new();
    for a in mcp_args.iter().chain(model_args.iter()) {
        quoted_flags.push(shell_quote(a));
    }
    let flags_prefix = if quoted_flags.is_empty() {
        String::new()
    } else {
        format!("{} ", quoted_flags.join(" "))
    };

    let agent_invocation = match child_agent {
        Agent::Claude => format!("claude {flags_prefix}{quoted_prompt}"),
        Agent::Codex => format!("codex {flags_prefix}{quoted_prompt}"),
        Agent::Agy => format!("agy {flags_prefix}--prompt-interactive {quoted_prompt}"),
        Agent::Opencode => format!("opencode {flags_prefix}--prompt {quoted_prompt}"),
        Agent::Grok => format!("grok {flags_prefix}{quoted_prompt}"),
    };
    let shell = user_shell();
    let exe_dir = exe
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut exports = vec![
        format!("PATH={}:$PATH", shell_quote(&exe_dir)),
        format!("GRAVEYARD_TASK_ID={}", shell_quote(task_id)),
        format!("GRAVEYARD_TASK_ROLE={}", shell_quote(role.as_str())),
        format!("GRAVEYARD_PARENT_KEY={}", shell_quote(parent_terminal_key)),
    ];
    for (k, v) in mcp_envs {
        exports.push(format!("{k}={}", shell_quote(&v)));
    }
    let inner = format!(
        "export {}; {agent_invocation}; exec {}",
        exports.join(" "),
        shell_quote(&shell),
    );
    format!("{} -lic {}", shell_quote(&shell), shell_quote(&inner))
}

pub fn format_child_terminal_title(role: TaskRole, child_agent: Agent, task_id: &str) -> String {
    format!(
        "↳ {}:{} #{}",
        role.short_badge(),
        child_agent.name().to_ascii_uppercase(),
        task_id
    )
}
