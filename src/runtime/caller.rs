use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::{
    AgentLaunchOptions, Task, TaskMessage, TaskRole, build_attach_command,
    build_child_launch_command_with_options, child_reply_protocol, create_task,
    ensure_mcp_config_file_for_task, extract_inline_launch_options_for_role,
    format_child_terminal_title, generate_synthetic_terminal_key, generate_task_id, get_task,
    kill_pty, list_tasks, spawn_managed_pty,
};
use crate::macos;
use crate::native;
use crate::sessions::{Agent, Store, canonical_terminal_key, shell_quote};
use crate::{Result, invalid};

/// Facts [`select_caller_key`] uses. A published tty row wins over environment keys.
#[derive(Clone, Copy, Debug, Default)]
pub struct CallerHints<'a> {
    /// UUID the watcher published for this process's controlling tty.
    pub catalog_key: Option<&'a str>,
    /// `GRAVEYARD_TERMINAL_KEY`. Accepted only when the host is a strict ancestor.
    pub inherited_key: Option<&'a str>,
    /// `GRAVEYARD_HOST_KEY` matches a parent process, and not this process.
    pub host_is_strict_ancestor: bool,
    /// `GRAVEYARD_PARENT_KEY`, used when the catalog missed and this is not a child session.
    pub parent_key: Option<&'a str>,
    /// `GRAVEYARD_TASK_ID` is set, so a parent key is not this caller's terminal.
    pub task_id_set: bool,
    /// Birth-time binding match, used after the other sources miss.
    pub binding_key: Option<&'a str>,
}

/// Chooses the caller's terminal. Catalog identity beats a spoofed environment key.
pub fn select_caller_key(hints: CallerHints<'_>) -> Option<String> {
    if let Some(key) = present(hints.catalog_key) {
        return Some(canonical_terminal_key(key));
    }
    if hints.host_is_strict_ancestor
        && let Some(key) = present(hints.inherited_key)
    {
        return Some(canonical_terminal_key(key));
    }
    if !hints.task_id_set
        && let Some(key) = present(hints.parent_key)
    {
        return Some(canonical_terminal_key(key));
    }
    present(hints.binding_key).map(canonical_terminal_key)
}

fn present(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|text| !text.is_empty())
}

pub fn resolve_caller_terminal_key(store: &Store) -> Option<String> {
    let inherited = crate::runtime_env::var("TERMINAL_KEY").ok();
    let parent_key = crate::runtime_env::var("PARENT_KEY").ok();
    let host = crate::runtime_env::var("HOST_KEY").ok();
    let task_id_set = crate::runtime_env::var_os("TASK_ID").is_some_and(|value| !value.is_empty());

    let own_tty = macos::current_tty();
    let catalog_key = own_tty
        .as_deref()
        .and_then(|tty| crate::catalog::lookup(&store.directory, tty));
    if catalog_key.is_some() {
        return select_caller_key(CallerHints {
            catalog_key: catalog_key.as_deref(),
            ..CallerHints::default()
        });
    }

    let (ancestor_pids, ancestor_tty) = if own_tty.is_none() {
        macos::ancestor_pids_and_tty(std::process::id())
    } else {
        (Vec::new(), None)
    };
    let catalog_key = ancestor_tty
        .as_deref()
        .and_then(|tty| crate::catalog::lookup(&store.directory, tty));
    if catalog_key.is_some() {
        return select_caller_key(CallerHints {
            catalog_key: catalog_key.as_deref(),
            ..CallerHints::default()
        });
    }

    let inherited_present = present(inherited.as_deref()).is_some();
    let host_is_strict_ancestor = inherited_present && trusted_host(host.as_deref());
    let parent_present = !task_id_set && present(parent_key.as_deref()).is_some();
    let binding_key = if host_is_strict_ancestor || parent_present {
        None
    } else {
        let pids = if ancestor_pids.is_empty() {
            macos::ancestor_pids_and_tty(std::process::id()).0
        } else {
            ancestor_pids
        };
        binding_key_from_ancestors(store, &pids)
    };
    select_caller_key(CallerHints {
        catalog_key: None,
        inherited_key: inherited.as_deref(),
        host_is_strict_ancestor,
        parent_key: parent_key.as_deref(),
        task_id_set,
        binding_key: binding_key.as_deref(),
    })
}

/// A process can set `GRAVEYARD_HOST_KEY` to its own birth key. Only a parent counts.
fn trusted_host(host: Option<&str>) -> bool {
    let Some(host) = present(host) else {
        return false;
    };
    let Ok(self_proc) = native::process_identity(std::process::id()) else {
        return false;
    };
    self_proc.key() != host && native::has_ancestor_key(self_proc.parent, host)
}

fn binding_key_from_ancestors(store: &Store, pids: &[u32]) -> Option<String> {
    let Ok(bindings) = store.bindings() else {
        return None;
    };
    for pid in pids {
        let Ok(live) = native::process_identity(*pid) else {
            continue;
        };
        let live_key = live.key();
        if let Some(binding) = bindings.iter().find(|binding| {
            native::same_process(&binding.owner_key, &live_key)
                || native::same_process(&binding.shell_key, &live_key)
        }) {
            return Some(canonical_terminal_key(&binding.session.terminal_key));
        }
    }
    None
}

pub fn resolve_terminal_agent(store: &Store, terminal_key: &str) -> Option<Agent> {
    if let Ok(bindings) = store.bindings()
        && let Some(b) = bindings
            .iter()
            .find(|b| b.session.terminal_key.eq_ignore_ascii_case(terminal_key))
    {
        return Some(b.session.agent);
    }
    if let Ok(sessions) = store.list()
        && let Some(s) = sessions
            .iter()
            .find(|s| s.terminal_key.eq_ignore_ascii_case(terminal_key))
    {
        return Some(s.agent);
    }
    if let Ok(raw) = crate::runtime_env::var("PARENT_AGENT")
        && let Ok(agent) = Agent::parse(raw.trim())
    {
        return Some(agent);
    }
    None
}

pub fn resolve_task_id(
    store: &Store,
    explicit_task: Option<&str>,
    terminal_key: Option<&str>,
    as_child: bool,
) -> Result<String> {
    if let Some(id) = explicit_task.filter(|s| !s.trim().is_empty()) {
        return Ok(id.trim().to_owned());
    }
    if as_child
        && let Ok(env_id) = crate::runtime_env::var("TASK_ID")
        && !env_id.trim().is_empty()
    {
        return Ok(env_id.trim().to_owned());
    }
    let resolved_tkey = terminal_key
        .map(str::to_owned)
        .or_else(|| resolve_caller_terminal_key(store));
    let tasks = list_tasks(store)?;
    if let Some(tkey) = resolved_tkey.as_deref() {
        let canon = canonical_terminal_key(tkey);
        let matches_terminal = |t: &Task| {
            if as_child {
                t.child_terminal_key.eq_ignore_ascii_case(&canon)
            } else {
                t.parent_terminal_key.eq_ignore_ascii_case(&canon)
            }
        };
        if let Some(active) = tasks
            .iter()
            .find(|t| matches_terminal(t) && !t.status.is_completed())
        {
            return Ok(active.task_id.clone());
        }
        if let Some(found) = tasks.iter().find(|t| matches_terminal(t)) {
            return Ok(found.task_id.clone());
        }
    }
    if let Ok(env_id) = crate::runtime_env::var("TASK_ID")
        && !env_id.trim().is_empty()
    {
        return Ok(env_id.trim().to_owned());
    }
    if let Some(active) = tasks.iter().find(|t| !t.status.is_completed()) {
        return Ok(active.task_id.clone());
    }
    if let Some(first) = tasks.first() {
        return Ok(first.task_id.clone());
    }
    Err(invalid(
        "could not resolve an active task; pass --task <task_id>",
    ))
}

pub fn wait_for_turn(
    store: &Store,
    task_id: &str,
    after_seq: i64,
    expected_sender: &str,
    timeout: Duration,
) -> Result<(Task, TaskMessage)> {
    let started = Instant::now();
    loop {
        if let Some((task, messages)) = get_task(store, task_id)?
            && let Some(reply) = messages
                .into_iter()
                .find(|m| m.seq > after_seq && m.sender == expected_sender)
        {
            return Ok((task, reply));
        }
        if started.elapsed() >= timeout {
            return Err(invalid(format!(
                "timed out after {}s waiting for {expected_sender} on task {task_id}",
                timeout.as_secs()
            )));
        }
        std::thread::sleep(Duration::from_millis(220));
    }
}

/// Waits for the peer (`expected_sender` = `"parent"` or `"child"`) to send the latest message on `task_id`.
/// If the most recent message on `task_id` is already from `expected_sender`, returns it immediately.
pub fn wait_for_peer_or_latest(
    store: &Store,
    task_id: &str,
    expected_sender: &str,
    timeout: Duration,
) -> Result<(Task, TaskMessage)> {
    let (_, messages) =
        get_task(store, task_id)?.ok_or_else(|| invalid(format!("unknown task: {task_id}")))?;
    if let Some(last) = messages.last()
        && last.sender == expected_sender
    {
        let (task, _) =
            get_task(store, task_id)?.ok_or_else(|| invalid(format!("unknown task: {task_id}")))?;
        return Ok((task, last.clone()));
    }
    let after_seq = messages.last().map(|m| m.seq).unwrap_or(0);
    wait_for_turn(store, task_id, after_seq, expected_sender, timeout)
}

pub fn format_wait_timeout(
    exe: &Path,
    state_dir: &Path,
    task: &Task,
    expected_sender: &str,
) -> String {
    let gb_cmd = format!(
        "{} --state-dir {}",
        shell_quote(&exe.to_string_lossy()),
        shell_quote(&state_dir.to_string_lossy())
    );
    let peer_label = if expected_sender == "parent" {
        task.parent_agent
            .map(|a| a.name().to_ascii_uppercase())
            .unwrap_or_else(|| "PARENT".into())
    } else {
        task.child_agent.name().to_ascii_uppercase()
    };
    format!(
        "[Graveyard · Task {} · Round {} · Still waiting for {}]\n\
         Status: {} is still working on Round {} (task status: {}).\n\
         Next step: Continue waiting for {}'s response by calling the `graveyard_wait` MCP tool (`task_id: \"{}\"`, `for_sender: \"{}\"`) or running:\n  \
         {gb_cmd} wait --task {} --for {}\n",
        task.task_id,
        task.round,
        peer_label,
        peer_label,
        task.round,
        task.status.as_str(),
        peer_label,
        task.task_id,
        expected_sender,
        task.task_id,
        expected_sender
    )
}

pub fn format_reply_for_parent_with_cmd(
    exe: &Path,
    state_dir: &Path,
    task: &Task,
    msg: &TaskMessage,
) -> String {
    let gb_cmd = format!(
        "{} --state-dir {}",
        shell_quote(&exe.to_string_lossy()),
        shell_quote(&state_dir.to_string_lossy())
    );
    let raw_verdict = if msg.verdict.is_empty() {
        task.status.as_str()
    } else {
        msg.verdict.as_str()
    };
    let verdict = raw_verdict.to_ascii_uppercase();
    let child_name = task.child_agent.name().to_ascii_uppercase();
    let role_name = task.role.label().to_ascii_uppercase();
    let mut out = format!(
        "[Graveyard · Task {} · Round {} Reply from {} ({})]\nVerdict: {}\n\n{}\n",
        task.task_id, msg.round, child_name, role_name, verdict, msg.body
    );
    match raw_verdict {
        "done" => {
            out.push_str(
                "\nNext step: review, gate, and push this report. Keep the task open until you accept the work.\n",
            );
        }
        "approved" => {
            out.push_str(&format!(
                "\nTask {} is marked {} — collaboration loop complete.\n",
                task.task_id, verdict
            ));
        }
        _ => {
            out.push_str(&format!(
                "\nNext step: Answer with the `graveyard_ask` MCP tool (`task_id: \"{}\"`) or:\n  {gb_cmd} ask --task {} \"<your answer>\"\n",
                task.task_id, task.task_id
            ));
        }
    }
    out
}

pub fn format_reply_for_parent(task: &Task, msg: &TaskMessage) -> String {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("graveyard"));
    let state_dir = crate::runtime_env::var_os("STATE_DIR")
        .map(PathBuf::from)
        .or_else(|| crate::sessions::default_state_dir().ok())
        .unwrap_or_else(|| PathBuf::from(".graveyard"));
    format_reply_for_parent_with_cmd(&exe, &state_dir, task, msg)
}

pub fn format_ask_for_child_with_cmd(
    exe: &Path,
    state_dir: &Path,
    task: &Task,
    msg: &TaskMessage,
) -> String {
    let parent_name = task
        .parent_agent
        .map(|a| a.name().to_ascii_uppercase())
        .unwrap_or_else(|| "PARENT".into());
    let protocol = child_reply_protocol(exe, state_dir, &task.task_id, task.role);
    format!(
        "[Graveyard · Task {} · Round {} Update from {}]\n\n{}\n\n{protocol}\n",
        task.task_id, msg.round, parent_name, msg.body
    )
}

pub fn format_ask_for_child(task: &Task, msg: &TaskMessage) -> String {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("graveyard"));
    let state_dir = crate::runtime_env::var_os("STATE_DIR")
        .map(PathBuf::from)
        .or_else(|| crate::sessions::default_state_dir().ok())
        .unwrap_or_else(|| PathBuf::from(".graveyard"));
    format_ask_for_child_with_cmd(&exe, &state_dir, task, msg)
}

/// High-level specification for delegating a task to a Child agent harness.
#[derive(Clone, Debug)]
pub struct DelegateSpec<'a> {
    pub exe: &'a Path,
    pub parent_key: Option<&'a str>,
    pub parent_agent: Option<Agent>,
    pub target_uuid: Option<uuid::Uuid>,
    pub child_agent: Agent,
    pub role: TaskRole,
    pub raw_prompt: &'a str,
    pub options: AgentLaunchOptions,
    pub cwd: &'a Path,
    pub no_spawn: bool,
    pub sidebar_cmd: Option<&'a str>,
}

/// Unified pipeline for spawning a Child agent surface, writing per-task MCP configuration,
/// and recording the initial Round 1 task and message in SQLite.
pub fn delegate_task(
    store: &Store,
    spec: &DelegateSpec<'_>,
) -> Result<(Task, i64, Option<uuid::Uuid>)> {
    let parent_key = spec
        .parent_key
        .filter(|s| !s.trim().is_empty())
        .map(canonical_terminal_key)
        .or_else(|| resolve_caller_terminal_key(store))
        .or_else(|| crate::runtime_env::var("PARENT_KEY").ok())
        .unwrap_or_else(generate_synthetic_terminal_key);
    let parent_agent = spec
        .parent_agent
        .or_else(|| resolve_terminal_agent(store, &parent_key));

    let (inline_opts, cleaned_prompt) =
        extract_inline_launch_options_for_role(spec.raw_prompt, spec.role);
    let prompt = if cleaned_prompt.trim().is_empty() {
        spec.role.default_goal()
    } else {
        cleaned_prompt.trim()
    };
    let merged_opts = spec.options.clone().merged_with_inline(inline_opts);
    crate::agents::validate_delegate_args(spec.child_agent, &merged_opts.extra_args)?;

    let task_id = generate_task_id();
    let _ = ensure_mcp_config_file_for_task(
        spec.exe,
        &store.directory,
        Some(&task_id),
        Some(&parent_key),
        Some(spec.role),
    );
    let launch_cmd = build_child_launch_command_with_options(
        spec.exe,
        &store.directory,
        &task_id,
        &parent_key,
        parent_agent,
        spec.child_agent,
        spec.role,
        prompt,
        &merged_opts,
    );

    let (child_key, child_uuid) = if spec.no_spawn {
        (generate_synthetic_terminal_key(), None)
    } else {
        let target_uuid = spec
            .target_uuid
            .or_else(|| uuid::Uuid::parse_str(&parent_key).ok());
        let disposition = if spec.sidebar_cmd.is_some() {
            macos::SpawnDisposition::SidebarRight
        } else {
            macos::SpawnDisposition::SplitRight
        };
        let title = format_child_terminal_title(spec.role, spec.child_agent, &task_id);
        let new_pty_id = generate_synthetic_terminal_key();
        crate::enroll::enroll(&store.directory, &new_pty_id)?;
        if let Ok(pty_meta) = spawn_managed_pty(
            spec.exe,
            &store.directory,
            &new_pty_id,
            spec.cwd,
            &title,
            Some(&launch_cmd),
        ) {
            let slot_id = generate_task_id();
            let attach_cmd =
                build_attach_command(spec.exe, &store.directory, &pty_meta.pty_id, &slot_id);
            let spawned_uuid =
                match macos::spawn_surface(target_uuid, disposition, spec.cwd, Some(&attach_cmd)) {
                    Ok(id) => id,
                    Err(err) => {
                        let _ = kill_pty(&store.directory, &pty_meta.pty_id);
                        return Err(err);
                    }
                };
            let _ = macos::set_terminal_title(spawned_uuid, &title);
            (pty_meta.pty_id, Some(spawned_uuid))
        } else {
            let spawned_uuid =
                macos::spawn_surface(target_uuid, disposition, spec.cwd, Some(&launch_cmd))?;
            crate::enroll::enroll(&store.directory, &spawned_uuid.to_string())?;
            let _ = macos::set_terminal_title(spawned_uuid, &title);
            (spawned_uuid.to_string(), Some(spawned_uuid))
        }
    };

    let (task, seq) = create_task(
        store,
        &task_id,
        &parent_key,
        &child_key,
        parent_agent,
        spec.child_agent,
        spec.role,
        prompt,
        spec.cwd,
    )?;
    Ok((task, seq, child_uuid))
}
