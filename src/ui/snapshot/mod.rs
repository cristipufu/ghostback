mod classify;
mod collect;
mod git;

pub use classify::{ClassifiedTerminal, LiveTerminal, classify_terminal};
pub use collect::{collect_snapshot, collect_snapshot_with_tty};
pub use git::{parse_git_head, resolve_git_info};

use crate::acpee::Subagent;
use crate::capture;
use crate::lifecycle::Binding;
use crate::macos::{self, Terminal};
use crate::native;
use crate::runtime::{self, Task};
use crate::sessions::Agent;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

const SPINNER: &[char] = &['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Activity {
    Working,
    Waiting,
    Attention,
    Shell,
    Saved,
}

impl Activity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Working => "WORKING",
            Self::Waiting => "WAITING",
            Self::Attention => "ATTENTION",
            Self::Shell => "SHELL",
            Self::Saved => "SAVED",
        }
    }

    pub fn icon(self, tick: usize) -> char {
        match self {
            Self::Working => SPINNER[tick % SPINNER.len()],
            Self::Waiting => '◆',
            Self::Attention => '▲',
            Self::Shell => '○',
            Self::Saved => '◇',
        }
    }

    pub fn column_index(self) -> usize {
        match self {
            Self::Working => 0,
            Self::Waiting => 1,
            Self::Attention => 2,
            Self::Shell | Self::Saved => 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitInfo {
    pub branch: String,
    pub is_worktree: bool,
}

#[derive(Clone, Debug)]
pub struct FleetItem {
    pub terminal_key: String,
    pub activity: Activity,
    pub agent: Option<Agent>,
    pub session_id: Option<String>,
    pub phase: String,
    pub status_text: String,
    pub active_tool: Option<String>,
    pub cwd: PathBuf,
    pub project: String,
    pub git: Option<GitInfo>,
    pub window_index: Option<u32>,
    pub tab_index: Option<u32>,
    pub split_index: Option<(u32, u32)>,
    pub tty: String,
    pub pid: Option<u32>,
    pub title: String,
    pub focused_in_ghostty: bool,
    pub is_self_ui: bool,
    pub resume_command: Option<String>,
    pub options: Vec<String>,
    pub pty_id: Option<String>,
    pub viewport_slot: Option<String>,
    pub is_hidden: bool,
}

impl FleetItem {
    pub fn task_identity(&self) -> &str {
        self.pty_id.as_deref().unwrap_or(&self.terminal_key)
    }

    pub fn surface_badge(&self) -> String {
        if self.is_hidden {
            return "◌ HIDDEN".into();
        }
        match (self.window_index, self.tab_index, self.split_index) {
            (Some(w), Some(t), Some((s, total))) if total > 1 => {
                format!("W{w}·T{t}·S{s}/{total}")
            }
            (Some(w), Some(t), _) => format!("W{w}·T{t}"),
            (None, Some(t), _) => format!("T{t}"),
            _ => "offline".into(),
        }
    }

    pub fn agent_label(&self) -> &'static str {
        match self.agent {
            Some(Agent::Claude) => "CLAUDE",
            Some(Agent::Codex) => "CODEX",
            Some(Agent::Agy) => "AGY",
            Some(Agent::Opencode) => "OPENCODE",
            Some(Agent::Grok) => "GROK",
            None => "SHELL",
        }
    }

    pub fn short_session_id(&self) -> String {
        let Some(id) = &self.session_id else {
            return if self.tty.is_empty() {
                short_key(&self.terminal_key)
            } else {
                self.tty.trim_start_matches("/dev/").to_owned()
            };
        };
        if id.len() > 16 {
            let prefix: String = id.chars().take(8).collect();
            let suffix: String = id
                .chars()
                .rev()
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            format!("{prefix}…{suffix}")
        } else {
            id.clone()
        }
    }

    pub fn matches_filter(&self, query: &str) -> bool {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return true;
        }
        self.project.to_ascii_lowercase().contains(&q)
            || self.agent_label().to_ascii_lowercase().contains(&q)
            || self.activity.label().to_ascii_lowercase().contains(&q)
            || self.status_text.to_ascii_lowercase().contains(&q)
            || self.title.to_ascii_lowercase().contains(&q)
            || self.cwd.to_string_lossy().to_ascii_lowercase().contains(&q)
            || self
                .git
                .as_ref()
                .is_some_and(|g| g.branch.to_ascii_lowercase().contains(&q))
            || self
                .session_id
                .as_ref()
                .is_some_and(|id| id.to_ascii_lowercase().contains(&q))
            || self.terminal_key.to_ascii_lowercase().contains(&q)
    }

    pub fn binding_key(&self) -> &str {
        self.pty_id.as_deref().unwrap_or(&self.terminal_key)
    }

    pub fn matches_key(&self, key: &str) -> bool {
        self.terminal_key.eq_ignore_ascii_case(key)
            || self
                .pty_id
                .as_deref()
                .is_some_and(|p| p.eq_ignore_ascii_case(key))
    }
}

pub fn short_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() > 13 {
        let head: String = chars.iter().take(8).collect();
        let tail: String = chars.iter().skip(chars.len() - 4).collect();
        format!("{head}…{tail}")
    } else {
        key.to_owned()
    }
}

#[derive(Clone, Debug, Default)]
pub struct FleetSnapshot {
    pub items: Vec<FleetItem>,
    pub tasks: Vec<Task>,
    /// ACP workers reported by each coordinator's acpee daemon.
    pub workers: Vec<Subagent>,
    pub watcher_alive: bool,
    pub ghostty_online: bool,
    pub ghostty_error: Option<String>,
    pub working_count: usize,
    pub waiting_count: usize,
    pub attention_count: usize,
    pub shell_count: usize,
    pub saved_count: usize,
    pub hidden_count: usize,
}

fn project_name(cwd: &Path) -> String {
    cwd.file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| cwd.to_string_lossy().into_owned())
}

fn inspect_terminal_process(pid: u32, children_map: &HashMap<u32, Vec<u32>>) -> LiveTerminal {
    let Ok(root) = capture::inspect_process(pid) else {
        return LiveTerminal {
            agent: None,
            active_tool: None,
            foreground_name: None,
        };
    };
    let mut current = root;
    for _ in 0..6 {
        if current.name != "graveyard" && !current.is_shell() {
            break;
        }
        let Some(children) = children_map.get(&current.pid) else {
            break;
        };
        let procs: Vec<_> = children
            .iter()
            .filter_map(|&cpid| capture::inspect_process(cpid).ok())
            .collect();
        if let Some(agent_proc) = procs.iter().find(|p| {
            capture::detect_agent(p)
                .is_some_and(|agent| crate::agents::interactive(agent, p.agent_argv(agent)))
        }) {
            current = agent_proc.clone();
            break;
        }
        if let Some(shim_proc) = procs.iter().find(|p| p.name == "graveyard") {
            current = shim_proc.clone();
            continue;
        }
        if procs.len() == 1
            && let Some(first) = procs.into_iter().next()
        {
            current = first;
        } else {
            break;
        }
    }
    if let Some(agent) = capture::detect_agent(&current)
        .filter(|&agent| crate::agents::interactive(agent, current.agent_argv(agent)))
    {
        let active_tool = find_active_tool_child(current.pid, agent, children_map);
        return LiveTerminal {
            agent: Some(agent),
            active_tool,
            foreground_name: Some(agent.name().to_owned()),
        };
    }
    LiveTerminal {
        agent: None,
        active_tool: None,
        foreground_name: Some(current.name),
    }
}

fn describe_tool_process(proc: &native::Process, agent: Agent) -> Option<String> {
    let name = proc.name.trim_start_matches('-');
    if name.is_empty() || name == agent.name() {
        return None;
    }
    if name == "graveyard" {
        for arg in proc.argv.iter().skip(1) {
            if matches!(arg.as_str(), "delegate" | "ask" | "reply" | "wait") {
                return Some(format!("graveyard {arg}"));
            }
        }
        return None;
    }
    Some(name.to_owned())
}

fn find_active_tool_child(
    agent_pid: u32,
    agent: Agent,
    children_map: &HashMap<u32, Vec<u32>>,
) -> Option<String> {
    let children = children_map.get(&agent_pid)?;
    for &cpid in children {
        let Ok(child) = capture::inspect_process(cpid) else {
            continue;
        };
        if child.is_shell()
            && let Some(grandchildren) = children_map.get(&child.pid)
        {
            for &gpid in grandchildren {
                if let Ok(grand) = capture::inspect_process(gpid)
                    && let Some(desc) = describe_tool_process(&grand, agent)
                {
                    return Some(desc);
                }
            }
        }
        if let Some(desc) = describe_tool_process(&child, agent) {
            return Some(desc);
        }
    }
    None
}

fn extract_attach_args(
    pid: u32,
    children_map: &HashMap<u32, Vec<u32>>,
) -> Option<(String, String)> {
    let mut candidates = vec![pid];
    if let Some(children) = children_map.get(&pid) {
        candidates.extend(children.iter().copied());
    }
    for cpid in candidates {
        let Ok(proc) = capture::inspect_process(cpid) else {
            continue;
        };
        if proc.name != "graveyard" {
            continue;
        }
        if !proc.argv.iter().any(|a| a == "attach") {
            continue;
        }
        let mut pty_id = None;
        let mut slot_id = None;
        let mut it = proc.argv.iter();
        while let Some(arg) = it.next() {
            if arg == "--pty" {
                pty_id = it.next().cloned();
            } else if arg == "--slot" {
                slot_id = it.next().cloned();
            }
        }
        if let (Some(p), Some(s)) = (pty_id, slot_id) {
            return Some((p, s));
        }
    }
    None
}

pub fn build_snapshot_from_parts(
    terminals: Vec<Terminal>,
    bindings: Vec<Binding>,
    health: &BTreeMap<String, String>,
    self_key: Option<&str>,
    ghostty_online: bool,
    ghostty_error: Option<String>,
) -> FleetSnapshot {
    build_snapshot_from_parts_with_ptys(
        terminals,
        bindings,
        health,
        self_key,
        ghostty_online,
        ghostty_error,
        Vec::new(),
        Vec::new(),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn build_snapshot_from_parts_with_ptys(
    terminals: Vec<Terminal>,
    bindings: Vec<Binding>,
    health: &BTreeMap<String, String>,
    self_key: Option<&str>,
    ghostty_online: bool,
    ghostty_error: Option<String>,
    live_ptys: Vec<runtime::PtySessionMeta>,
    live_viewports: Vec<runtime::ViewportBinding>,
) -> FleetSnapshot {
    build_snapshot_inner(
        terminals,
        bindings,
        health,
        self_key,
        ghostty_online,
        ghostty_error,
        live_ptys,
        live_viewports,
        &HashMap::new(),
    )
}

fn classify_observed(
    key: &str,
    binding: Option<Binding>,
    live: &LiveTerminal,
    is_self_ui: bool,
    health: &BTreeMap<String, String>,
) -> ClassifiedTerminal {
    let owner_alive = binding
        .as_ref()
        .is_some_and(|binding| native::alive(&binding.owner_key));
    let cwd_exists = binding
        .as_ref()
        .is_some_and(|binding| binding.session.cwd.is_dir());
    classify_terminal(
        key,
        binding,
        live,
        is_self_ui,
        health,
        owner_alive,
        cwd_exists,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_snapshot_inner(
    terminals: Vec<Terminal>,
    bindings: Vec<Binding>,
    health: &BTreeMap<String, String>,
    self_key: Option<&str>,
    ghostty_online: bool,
    ghostty_error: Option<String>,
    live_ptys: Vec<runtime::PtySessionMeta>,
    live_viewports: Vec<runtime::ViewportBinding>,
    children_map: &HashMap<u32, Vec<u32>>,
) -> FleetSnapshot {
    let watcher_alive = health
        .get("watcher.process")
        .is_some_and(|key| native::alive(key));

    let mut pty_map: HashMap<String, runtime::PtySessionMeta> = live_ptys
        .into_iter()
        .map(|p| (p.pty_id.clone(), p))
        .collect();
    let mut vp_by_tty: HashMap<String, runtime::ViewportBinding> = HashMap::new();
    let mut vp_by_slot: HashMap<String, runtime::ViewportBinding> = HashMap::new();
    for vp in live_viewports {
        let short_tty = vp.viewport_tty.trim_start_matches("/dev/").to_owned();
        if !short_tty.is_empty() {
            vp_by_tty.insert(short_tty, vp.clone());
        }
        vp_by_slot.insert(vp.slot_id.clone(), vp);
    }

    // Compute window 1-based numbering and split counts per tab.
    let mut window_order: Vec<String> = Vec::new();
    let mut tab_split_counts: HashMap<(String, String), u32> = HashMap::new();
    for t in &terminals {
        if !window_order.contains(&t.window_id) {
            window_order.push(t.window_id.clone());
        }
        let key = (t.window_id.clone(), t.tab_id.clone());
        let count = tab_split_counts.entry(key).or_insert(0);
        *count = count.saturating_add(1);
    }

    let mut binding_map: HashMap<String, Binding> = bindings
        .into_iter()
        .map(|b| (b.session.terminal_key.clone(), b))
        .collect();

    let mut tab_split_seen: HashMap<(String, String), u32> = HashMap::new();
    let mut items = Vec::new();

    for term in terminals {
        let key = term.terminal_key.to_string();
        let win_idx = window_order
            .iter()
            .position(|w| w == &term.window_id)
            .map(|i| (i as u32).saturating_add(1));
        let tab_key = (term.window_id.clone(), term.tab_id.clone());
        let total_splits = tab_split_counts.get(&tab_key).copied().unwrap_or(1);
        let split_seq = {
            let entry = tab_split_seen.entry(tab_key).or_insert(0);
            *entry = entry.saturating_add(1);
            *entry
        };

        let short_term_tty = term.tty.trim_start_matches("/dev/");
        let attach_args = extract_attach_args(term.pid, children_map);
        let matched_vp = vp_by_tty
            .get(short_term_tty)
            .map(|vp| (vp.pty_id.clone(), vp.slot_id.clone()))
            .or_else(|| {
                attach_args
                    .as_ref()
                    .and_then(|(_, s)| vp_by_slot.get(s).map(|vp| (vp.pty_id.clone(), s.clone())))
            });
        if matched_vp.is_none() && attach_args.is_some() {
            continue;
        }

        let (pty_id, viewport_slot, attached_pty) = if let Some((pid_str, slot_str)) = matched_vp {
            let meta = pty_map.remove(&pid_str);
            (Some(pid_str), Some(slot_str), meta)
        } else {
            (None, None, None)
        };

        let binding = pty_id
            .as_deref()
            .and_then(|pid_key| binding_map.remove(pid_key))
            .or_else(|| binding_map.remove(&key));
        let inspect_pid = attached_pty
            .as_ref()
            .map(|m| m.child_pid)
            .unwrap_or(term.pid);
        let live = inspect_terminal_process(inspect_pid, children_map);
        let is_self_ui = self_key.is_some_and(|sk| sk.eq_ignore_ascii_case(&key))
            || term.pid == std::process::id()
            || macos::is_sidebar_pane_title(&term.terminal_title);

        let cwd = if let Some(ref meta) = attached_pty
            && !meta.cwd.as_os_str().is_empty()
        {
            meta.cwd.clone()
        } else if term.cwd.as_os_str().is_empty() {
            binding
                .as_ref()
                .map(|b| b.session.cwd.clone())
                .unwrap_or_else(|| PathBuf::from("/"))
        } else {
            term.cwd.clone()
        };
        let project = project_name(&cwd);
        let git = resolve_git_info(&cwd);
        let title = if !term.terminal_title.is_empty() {
            term.terminal_title.clone()
        } else if let Some(ref meta) = attached_pty
            && !meta.label.is_empty()
        {
            meta.label.clone()
        } else if !term.tab_title.is_empty() {
            term.tab_title.clone()
        } else {
            project.clone()
        };

        let diag_key = pty_id.as_deref().unwrap_or(&key);
        let classified = classify_observed(diag_key, binding, &live, is_self_ui, health);

        items.push(FleetItem {
            terminal_key: key,
            activity: classified.activity,
            agent: classified.agent,
            session_id: classified.session_id,
            phase: classified.phase,
            status_text: classified.status_text,
            active_tool: live.active_tool,
            cwd,
            project,
            git,
            window_index: win_idx,
            tab_index: Some(term.tab_index),
            split_index: Some((split_seq, total_splits)),
            tty: attached_pty
                .as_ref()
                .filter(|m| !m.slave_tty.is_empty())
                .map(|m| m.slave_tty.clone())
                .unwrap_or(term.tty),
            pid: Some(inspect_pid),
            title,
            focused_in_ghostty: term.focused,
            is_self_ui,
            resume_command: classified.resume_command,
            options: classified.options,
            pty_id,
            viewport_slot,
            is_hidden: false,
        });
    }

    // Background / Hidden PTY sessions that are running alive in `pty-host` without an attached Ghostty split.
    let mut hidden_ptys: Vec<runtime::PtySessionMeta> = pty_map.into_values().collect();
    hidden_ptys.sort_by_key(|a| a.created_at);
    for pty_meta in hidden_ptys {
        let key = pty_meta.pty_id.clone();
        let binding = binding_map.remove(&key);
        let live = inspect_terminal_process(pty_meta.child_pid, children_map);
        let cwd = if pty_meta.cwd.as_os_str().is_empty() {
            binding
                .as_ref()
                .map(|b| b.session.cwd.clone())
                .unwrap_or_else(|| PathBuf::from("/"))
        } else {
            pty_meta.cwd.clone()
        };
        let project = project_name(&cwd);
        let git = resolve_git_info(&cwd);
        let title = if !pty_meta.label.is_empty() {
            pty_meta.label.clone()
        } else {
            project.clone()
        };
        let classified = classify_observed(&key, binding, &live, false, health);
        items.push(FleetItem {
            terminal_key: key.clone(),
            activity: classified.activity,
            agent: classified.agent,
            session_id: classified.session_id,
            phase: classified.phase,
            status_text: classified.status_text,
            active_tool: live.active_tool,
            cwd,
            project,
            git,
            window_index: None,
            tab_index: None,
            split_index: None,
            tty: pty_meta.slave_tty,
            pid: Some(pty_meta.child_pid),
            title,
            focused_in_ghostty: false,
            is_self_ui: false,
            resume_command: classified.resume_command,
            options: classified.options,
            pty_id: Some(key),
            viewport_slot: None,
            is_hidden: true,
        });
    }

    // Remaining bindings in SQLite whose terminals are not currently open in Ghostty.
    let mut offline: Vec<Binding> = binding_map.into_values().collect();
    offline.sort_by(|a, b| a.session.terminal_key.cmp(&b.session.terminal_key));

    for b in offline {
        let cwd = b.session.cwd.clone();
        let project = project_name(&cwd);
        let git = resolve_git_info(&cwd);
        let activity = if matches!(b.phase.as_str(), "attention" | "claim" | "retry")
            || !b.session.cwd.is_dir()
        {
            Activity::Attention
        } else {
            Activity::Saved
        };
        let status_text = if !b.reason.is_empty() {
            b.reason.clone()
        } else if !b.session.cwd.is_dir() {
            "Working directory is missing.".into()
        } else if b.phase == "retired" {
            "Retired session · saved in store".into()
        } else {
            "Saved session · ready for Ghostty reopen".into()
        };
        let resume_command = b.session.command().ok();
        items.push(FleetItem {
            terminal_key: b.session.terminal_key,
            activity,
            agent: Some(b.session.agent),
            session_id: Some(b.session.session_id.to_string()),
            phase: b.phase,
            status_text,
            active_tool: None,
            cwd,
            project: project.clone(),
            git,
            window_index: None,
            tab_index: None,
            split_index: None,
            tty: String::new(),
            pid: None,
            title: project,
            focused_in_ghostty: false,
            is_self_ui: false,
            resume_command,
            options: b.options,
            pty_id: None,
            viewport_slot: None,
            is_hidden: false,
        });
    }

    // Sort items by Activity priority, then window/tab/split order, then project name.
    items.sort_by(|a, b| {
        a.activity
            .cmp(&b.activity)
            .then_with(|| a.is_hidden.cmp(&b.is_hidden))
            .then_with(|| {
                a.window_index
                    .unwrap_or(999)
                    .cmp(&b.window_index.unwrap_or(999))
            })
            .then_with(|| a.tab_index.unwrap_or(999).cmp(&b.tab_index.unwrap_or(999)))
            .then_with(|| {
                a.split_index
                    .map(|(s, _)| s)
                    .unwrap_or(999)
                    .cmp(&b.split_index.map(|(s, _)| s).unwrap_or(999))
            })
            .then_with(|| a.project.cmp(&b.project))
            .then_with(|| a.terminal_key.cmp(&b.terminal_key))
    });

    let working_count = items
        .iter()
        .filter(|i| i.activity == Activity::Working)
        .count();
    let waiting_count = items
        .iter()
        .filter(|i| i.activity == Activity::Waiting)
        .count();
    let attention_count = items
        .iter()
        .filter(|i| i.activity == Activity::Attention)
        .count();
    let shell_count = items
        .iter()
        .filter(|i| i.activity == Activity::Shell)
        .count();
    let saved_count = items
        .iter()
        .filter(|i| i.activity == Activity::Saved)
        .count();
    let hidden_count = items.iter().filter(|i| i.is_hidden).count();

    FleetSnapshot {
        items,
        tasks: Vec::new(),
        workers: Vec::new(),
        watcher_alive,
        ghostty_online,
        ghostty_error,
        working_count,
        waiting_count,
        attention_count,
        shell_count,
        saved_count,
        hidden_count,
    }
}
