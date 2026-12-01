use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use uuid::Uuid;

use crate::acpee::Subagent;
use crate::macos::SpawnDisposition;
use crate::runtime::{self, Task, TaskRole};
use crate::sessions::{Agent, shell_quote};

use super::canvas::{Rgb, activity_colors, palette};
use super::snapshot::{Activity, FleetItem, FleetSnapshot};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewMode {
    Board,
    Fleet,
    Sidebar,
}

impl ViewMode {
    pub fn next(self) -> Self {
        match self {
            Self::Board => Self::Fleet,
            Self::Fleet => Self::Sidebar,
            Self::Sidebar => Self::Board,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarGroup {
    Status,
    Project,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridLayout {
    Single,
    TwoCols,
    TwoRows,
    Grid2x2,
    Grid3x3,
}

impl GridLayout {
    pub const ALL: [Self; 5] = [
        Self::Single,
        Self::TwoCols,
        Self::TwoRows,
        Self::Grid2x2,
        Self::Grid3x3,
    ];

    pub const fn dimensions(self) -> (u8, u8) {
        match self {
            Self::Single => (1, 1),
            Self::TwoCols => (1, 2),
            Self::TwoRows => (2, 1),
            Self::Grid2x2 => (2, 2),
            Self::Grid3x3 => (3, 3),
        }
    }

    pub const fn cells(self) -> usize {
        let (r, c) = self.dimensions();
        (r as usize) * (c as usize)
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Single => "1×1",
            Self::TwoCols => "1×2",
            Self::TwoRows => "2×1",
            Self::Grid2x2 => "2×2",
            Self::Grid3x3 => "3×3",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Single => Self::TwoCols,
            Self::TwoCols => Self::TwoRows,
            Self::TwoRows => Self::Grid2x2,
            Self::Grid2x2 => Self::Grid3x3,
            Self::Grid3x3 => Self::Single,
        }
    }
}

fn session_rows(rows: &[SidebarRow<'_>]) -> usize {
    rows.iter()
        .filter(|row| matches!(row, SidebarRow::Session { .. }))
        .count()
}

pub enum SidebarRow<'a> {
    Session {
        idx: usize,
        item: &'a FleetItem,
        child_info: Option<(&'a Task, bool)>,
    },
    Worker {
        worker: &'a Subagent,
        is_last: bool,
    },
}

pub struct SidebarSection<'a> {
    pub title: String,
    pub fg: Rgb,
    pub rows: Vec<SidebarRow<'a>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Modal {
    None,
    Help,
    Filter,
    RenameTitle {
        terminal_key: String,
        buffer: String,
    },
    Spawn {
        cwd: PathBuf,
        cwd_buffer: String,
        editing_cwd: bool,
        target_terminal: Option<Uuid>,
        disposition: SpawnDisposition,
        choice_index: usize,
    },
    SpawnChild {
        parent_key: String,
        parent_agent: Option<Agent>,
        cwd: PathBuf,
        role: TaskRole,
        agent_index: usize,
        prompt_buffer: String,
    },
    /// Right-click menu for one fleet row. Stays open across fleet refreshes.
    Session {
        terminal_key: String,
    },
}

pub const CHILD_AGENT_CHOICES: [Agent; 5] = [
    Agent::Claude,
    Agent::Codex,
    Agent::Agy,
    Agent::Opencode,
    Agent::Grok,
];

pub fn child_agent_label(agent: Agent) -> &'static str {
    match agent {
        Agent::Claude => "Claude Code (claude)",
        Agent::Codex => "OpenAI Codex (codex)",
        Agent::Agy => "Antigravity CLI (agy)",
        Agent::Opencode => "OpenCode TUI (opencode)",
        Agent::Grok => "Grok Build (grok)",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnTargetChoice {
    Shell,
    Claude,
    Codex,
    Agy,
    Opencode,
    Grok,
}

impl SpawnTargetChoice {
    pub const ALL: [Self; 6] = [
        Self::Shell,
        Self::Claude,
        Self::Codex,
        Self::Agy,
        Self::Opencode,
        Self::Grok,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Shell => "Interactive Shell ($SHELL)",
            Self::Claude => "Claude Code (claude)",
            Self::Codex => "OpenAI Codex (codex)",
            Self::Agy => "Antigravity CLI (agy)",
            Self::Opencode => "OpenCode TUI (opencode)",
            Self::Grok => "Grok Build (grok)",
        }
    }

    pub fn command_name(self) -> Option<&'static str> {
        match self {
            Self::Shell => None,
            Self::Claude => Some("claude"),
            Self::Codex => Some("codex"),
            Self::Agy => Some("agy"),
            Self::Opencode => Some("opencode"),
            Self::Grok => Some("grok"),
        }
    }
}

pub enum UiEffect {
    None,
    Refresh,
    Focus(Uuid),
    RenameTitle(Uuid, String),
    Spawn {
        target: Option<Uuid>,
        disposition: SpawnDisposition,
        cwd: PathBuf,
        command: Option<String>,
        /// Set when this spawn is a new acpee coordinator. The key is already in `command`.
        coordinator: Option<CoordinatorSpawn>,
    },
    SpawnChild {
        parent_key: String,
        parent_agent: Option<Agent>,
        child_agent: Agent,
        role: TaskRole,
        goal: String,
        cwd: PathBuf,
    },
    Retry(Option<String>),
    DockSidebar,
    CopyCommand(String),
    HideSession(usize),
    CloseSession(usize),
    SwapSessions(usize, usize),
    /// Show `item` in a current grid slot. The session already there keeps running.
    PlaceInSlot {
        item: usize,
        slot: usize,
    },
    ApplyGridLayout(GridLayout),
    AttachHiddenPty {
        pty_id: String,
        cwd: PathBuf,
        title: String,
    },
}

pub struct CoordinatorSpawn {
    pub key: String,
    pub agent: Agent,
}

pub struct AppState {
    pub snapshot: FleetSnapshot,
    pub view: ViewMode,
    pub auto_sidebar: bool,
    pub sidebar_group: SidebarGroup,
    pub grid_layout: GridLayout,
    pub agents_only: bool,
    pub show_saved: bool,
    pub status_filter: Option<Activity>,
    pub filter_query: String,
    pub selected_index: usize,
    pub selected_key: Option<String>,
    /// ACP worker highlighted under the selected coordinator. It is not a grid cell.
    pub selected_worker: Option<String>,
    pub hover_pos: Option<(u16, u16)>,
    pub drag_source: Option<usize>,
    pub drag_active: bool,
    /// First visible row when the list is scrolled with the wheel.
    pub list_scroll: usize,
    /// Keyboard movement keeps the selection on screen. Wheel scrolling does not.
    pub stick_to_selection: bool,
    pub last_wheel_at: Option<Instant>,
    pub wheel_accum: i32,
    pub modal: Modal,
    pub toast: Option<(String, bool, Instant)>,
    pub tick: usize,
    pub should_quit: bool,
    pub self_key: Option<String>,
    pub state_dir: Option<PathBuf>,
    /// Directory where this `graveyard` process was started.
    pub launch_cwd: PathBuf,
    pub demo_mode: bool,
}

fn update_pair_modal_role(role: &mut TaskRole, prompt_buffer: &mut String, next_role: TaskRole) {
    *role = next_role;
    if prompt_buffer.starts_with("Review the current changes")
        || prompt_buffer.starts_with("Implement the requested")
        || prompt_buffer.starts_with("Analyze the current")
    {
        *prompt_buffer = match next_role {
            TaskRole::Reviewer => {
                "Review the current changes in this repository and report any bugs or approval."
                    .into()
            }
            TaskRole::Worker => {
                "Implement the requested task in this repository and report when complete.".into()
            }
            TaskRole::Advisor => {
                "Analyze the current architecture/problem and provide concrete recommendations."
                    .into()
            }
        };
    }
}

impl AppState {
    pub fn new(snapshot: FleetSnapshot, force_sidebar: bool, self_key: Option<String>) -> Self {
        let show_saved = !force_sidebar && snapshot.saved_count <= 5;
        let selected_key = crate::runtime_env::var("SELECT_KEY")
            .ok()
            .filter(|s| !s.is_empty());
        let state_dir = crate::runtime_env::var("STATE_DIR")
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let mut state = Self {
            snapshot,
            view: if force_sidebar {
                ViewMode::Sidebar
            } else {
                ViewMode::Board
            },
            auto_sidebar: !force_sidebar,
            sidebar_group: SidebarGroup::Status,
            grid_layout: GridLayout::Single,
            agents_only: false,
            show_saved,
            status_filter: None,
            filter_query: String::new(),
            selected_index: 0,
            selected_key,
            selected_worker: None,
            hover_pos: None,
            drag_source: None,
            drag_active: false,
            list_scroll: 0,
            stick_to_selection: true,
            last_wheel_at: None,
            wheel_accum: 0,
            modal: Modal::None,
            toast: None,
            tick: 0,
            should_quit: false,
            self_key,
            state_dir,
            launch_cwd: process_launch_directory(),
            demo_mode: false,
        };
        if state.selected_key.is_none()
            && force_sidebar
            && let Some(right_key) = state
                .snapshot
                .items
                .iter()
                .find(|i| state.is_in_right_pane(i))
                .map(|i| i.terminal_key.clone())
        {
            state.selected_key = Some(right_key);
        }
        state.clamp_selection();
        state
    }

    pub fn self_tab_location(&self) -> Option<(u32, u32)> {
        let self_item = if let Some(ref sk) = self.self_key {
            self.snapshot
                .items
                .iter()
                .find(|i| i.terminal_key.eq_ignore_ascii_case(sk))
        } else {
            self.snapshot.items.iter().find(|i| i.is_self_ui)
        }?;
        Some((self_item.window_index?, self_item.tab_index?))
    }

    pub fn is_in_right_pane(&self, item: &FleetItem) -> bool {
        !item.is_self_ui
            && self
                .self_tab_location()
                .is_some_and(|(w, t)| item.window_index == Some(w) && item.tab_index == Some(t))
    }

    pub fn current_tab_right_pane_uuid(&self) -> Option<Uuid> {
        if let Some(sel) = self.selected_item()
            && self.is_in_right_pane(sel)
            && let Ok(uuid) = Uuid::parse_str(&sel.terminal_key)
        {
            return Some(uuid);
        }
        if let Some(item) = self
            .snapshot
            .items
            .iter()
            .find(|i| self.is_in_right_pane(i))
            && let Ok(uuid) = Uuid::parse_str(&item.terminal_key)
        {
            return Some(uuid);
        }
        self.self_key
            .as_deref()
            .and_then(|k| Uuid::parse_str(k).ok())
    }

    pub fn child_task_for(&self, terminal_key: &str) -> Option<&Task> {
        let pty_alias = self
            .snapshot
            .items
            .iter()
            .find(|i| i.terminal_key.eq_ignore_ascii_case(terminal_key))
            .and_then(|i| i.pty_id.as_deref());
        self.snapshot.tasks.iter().find(|t| {
            t.child_terminal_key.eq_ignore_ascii_case(terminal_key)
                || pty_alias.is_some_and(|p| t.child_terminal_key.eq_ignore_ascii_case(p))
        })
    }

    pub fn parent_tasks_for(&self, terminal_key: &str) -> Vec<&Task> {
        let pty_alias = self
            .snapshot
            .items
            .iter()
            .find(|i| i.terminal_key.eq_ignore_ascii_case(terminal_key))
            .and_then(|i| i.pty_id.as_deref());
        self.snapshot
            .tasks
            .iter()
            .filter(|t| {
                t.parent_terminal_key.eq_ignore_ascii_case(terminal_key)
                    || pty_alias.is_some_and(|p| t.parent_terminal_key.eq_ignore_ascii_case(p))
            })
            .collect()
    }

    pub fn is_attached_child_in(&self, item: &FleetItem, visible: &[(usize, &FleetItem)]) -> bool {
        let Some(task) = self.child_task_for(&item.terminal_key) else {
            return false;
        };
        !item.matches_key(&task.parent_terminal_key)
            && visible
                .iter()
                .any(|(_, p)| p.matches_key(&task.parent_terminal_key))
    }

    pub fn attached_children_of<'a>(
        &self,
        parent_key: &str,
        visible: &[(usize, &'a FleetItem)],
    ) -> Vec<(usize, &'a FleetItem)> {
        let parent_pty = self
            .snapshot
            .items
            .iter()
            .find(|i| i.terminal_key.eq_ignore_ascii_case(parent_key))
            .and_then(|i| i.pty_id.as_deref());
        visible
            .iter()
            .copied()
            .filter(|(_, candidate)| {
                !candidate.terminal_key.eq_ignore_ascii_case(parent_key)
                    && self
                        .child_task_for(&candidate.terminal_key)
                        .is_some_and(|t| {
                            t.parent_terminal_key.eq_ignore_ascii_case(parent_key)
                                || parent_pty
                                    .is_some_and(|p| t.parent_terminal_key.eq_ignore_ascii_case(p))
                        })
            })
            .collect()
    }

    pub fn effective_view(&self, width: u16) -> ViewMode {
        if self.auto_sidebar && width < 64 && self.view == ViewMode::Board {
            ViewMode::Sidebar
        } else {
            self.view
        }
    }

    pub fn visible_items(&self) -> Vec<(usize, &FleetItem)> {
        let has_any_live = self
            .snapshot
            .items
            .iter()
            .any(|i| i.activity != Activity::Saved && !i.is_self_ui);
        let hide_saved = !self.show_saved
            && self.status_filter != Some(Activity::Saved)
            && !self.demo_mode
            && has_any_live;

        self.snapshot
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                if item.is_self_ui {
                    return false;
                }
                if hide_saved && item.activity == Activity::Saved {
                    return false;
                }
                if self.agents_only && item.agent.is_none() {
                    return false;
                }
                if let Some(status) = self.status_filter
                    && item.activity != status
                {
                    return false;
                }
                item.matches_filter(&self.filter_query)
            })
            .collect()
    }

    /// Single source of truth for Sidebar grouping and Parent -> Child tree ordering,
    /// shared by both keyboard navigation (`visual_order`) and rendering (`render_sidebar_view`).
    pub fn sidebar_sections<'a>(&'a self) -> Vec<SidebarSection<'a>> {
        let visible = self.visible_items();
        let expand_section_rows = |roots: Vec<(usize, &'a FleetItem)>| -> Vec<SidebarRow<'a>> {
            let mut out = Vec::new();
            for (idx, item) in roots {
                out.push(SidebarRow::Session {
                    idx,
                    item,
                    child_info: None,
                });
                let children = self.attached_children_of(&item.terminal_key, &visible);
                let total_c = children.len();
                for (ci, (c_idx, c_item)) in children.into_iter().enumerate() {
                    let is_last = ci + 1 == total_c;
                    let task = self.child_task_for(&c_item.terminal_key);
                    out.push(SidebarRow::Session {
                        idx: c_idx,
                        item: c_item,
                        child_info: task.map(|task| (task, is_last)),
                    });
                }
                let workers = self.workers_for(item);
                let total_w = workers.len();
                for (wi, worker) in workers.into_iter().enumerate() {
                    out.push(SidebarRow::Worker {
                        worker,
                        is_last: wi + 1 == total_w,
                    });
                }
            }
            out
        };

        match self.sidebar_group {
            SidebarGroup::Status => {
                let mut out = Vec::new();
                for act in [
                    Activity::Working,
                    Activity::Waiting,
                    Activity::Attention,
                    Activity::Shell,
                    Activity::Saved,
                ] {
                    let roots: Vec<_> = visible
                        .iter()
                        .copied()
                        .filter(|(_, item)| {
                            item.activity == act && !self.is_attached_child_in(item, &visible)
                        })
                        .collect();
                    let rows = expand_section_rows(roots);
                    if !rows.is_empty() {
                        let (fg, _) = activity_colors(act);
                        out.push(SidebarSection {
                            title: format!("▾ {} ({})", act.label(), session_rows(&rows)),
                            fg,
                            rows,
                        });
                    }
                }
                out
            }
            SidebarGroup::Project => {
                let mut map: BTreeMap<String, Vec<(usize, &FleetItem)>> = BTreeMap::new();
                for pair in &visible {
                    if !self.is_attached_child_in(pair.1, &visible) {
                        map.entry(pair.1.project.clone()).or_default().push(*pair);
                    }
                }
                map.into_iter()
                    .filter_map(|(proj, roots)| {
                        let rows = expand_section_rows(roots);
                        (!rows.is_empty()).then(|| SidebarSection {
                            title: format!("▾ {} ({})", proj, session_rows(&rows)),
                            fg: palette::BRANCH_FG,
                            rows,
                        })
                    })
                    .collect()
            }
        }
    }

    pub fn visual_order(&self, width: u16) -> Vec<usize> {
        if self.effective_view(width) == ViewMode::Sidebar {
            self.sidebar_sections()
                .into_iter()
                .flat_map(|section| {
                    section.rows.into_iter().filter_map(|row| match row {
                        SidebarRow::Session { idx, .. } => Some(idx),
                        SidebarRow::Worker { .. } => None,
                    })
                })
                .collect()
        } else {
            self.visible_items().into_iter().map(|(i, _)| i).collect()
        }
    }

    pub fn sync_selected_key(&mut self) {
        self.selected_key = self.selected_item().map(|item| item.terminal_key.clone());
    }

    pub fn select_worker(&mut self, id: &str) {
        let Some(worker) = self.snapshot.workers.iter().find(|worker| worker.id == id) else {
            return;
        };
        let coordinator = worker.coordinator_key.clone();
        let selected = self.visible_items().into_iter().find_map(|(idx, item)| {
            item.binding_key()
                .eq_ignore_ascii_case(&coordinator)
                .then(|| (idx, item.terminal_key.clone()))
        });
        if let Some((idx, key)) = selected {
            self.selected_index = idx;
            self.selected_key = Some(key);
        }
        self.selected_worker = Some(id.to_owned());
    }

    pub fn workers_for(&self, item: &FleetItem) -> Vec<&Subagent> {
        let key = item.binding_key();
        self.snapshot
            .workers
            .iter()
            .filter(|worker| worker.coordinator_key.eq_ignore_ascii_case(key))
            .collect()
    }

    pub fn clamp_selection(&mut self) {
        let visible = self.visible_items();
        if visible.is_empty() {
            self.selected_index = 0;
            self.selected_key = None;
            return;
        }
        if let Some(ref key) = self.selected_key
            && let Some((idx, _)) = visible.iter().find(|(_, item)| item.matches_key(key))
        {
            self.selected_index = *idx;
            return;
        }
        if !visible.iter().any(|(idx, _)| *idx == self.selected_index) {
            self.selected_index = visible[0].0;
        }
        self.sync_selected_key();
    }

    pub fn update_snapshot(&mut self, snapshot: FleetSnapshot) {
        let open_menu = match &self.modal {
            Modal::Session { terminal_key } => Some(terminal_key.clone()),
            _ => None,
        };
        self.snapshot = snapshot;
        if self
            .selected_worker
            .as_ref()
            .is_some_and(|id| !self.snapshot.workers.iter().any(|worker| &worker.id == id))
        {
            self.selected_worker = None;
        }
        if let Some(terminal_key) = open_menu {
            if self.session_index(&terminal_key).is_none() {
                self.modal = Modal::None;
            } else {
                self.modal = Modal::Session { terminal_key };
            }
        }
        self.clamp_selection();
    }

    pub fn adopt_view(&mut self, view: ViewMode) {
        self.auto_sidebar = false;
        self.view = view;
        self.stick_to_selection = true;
        self.list_scroll = 0;
        self.wheel_accum = 0;
        self.clamp_selection();
    }

    pub fn session_index(&self, terminal_key: &str) -> Option<usize> {
        self.snapshot
            .items
            .iter()
            .position(|item| item.terminal_key == terminal_key)
    }

    /// How many screens the open grid has: 1, 2, 4, or 9.
    pub fn screen_count(&self) -> usize {
        let open = self.viewport_indexes().len();
        let inferred = if open >= 9 {
            9
        } else if open >= 4 {
            4
        } else if open >= 2 {
            2
        } else {
            1
        };
        self.grid_layout.cells().max(inferred)
    }

    pub fn screen_layout_label(&self) -> &'static str {
        match self.screen_count() {
            1 => "1×1",
            2 => match self.grid_layout {
                GridLayout::TwoRows => "2×1",
                _ => "1×2",
            },
            4 => "2×2",
            _ => "3×3",
        }
    }

    /// One entry per screen. `None` means that screen has no viewport yet.
    pub fn screen_occupants(&self) -> Vec<Option<usize>> {
        let mut screens = vec![None; self.screen_count()];
        for (screen, index) in self.viewport_indexes().into_iter().enumerate() {
            if screen >= screens.len() {
                break;
            }
            screens[screen] = Some(index);
        }
        screens
    }

    fn viewport_indexes(&self) -> Vec<usize> {
        let mut indexes: Vec<usize> = self
            .snapshot
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.viewport_slot.is_some() && !item.is_self_ui)
            .map(|(index, _)| index)
            .collect();
        if let Some((window, tab)) = self.self_tab_location() {
            let on_tab: Vec<usize> = indexes
                .iter()
                .copied()
                .filter(|&index| {
                    let item = &self.snapshot.items[index];
                    item.window_index == Some(window) && item.tab_index == Some(tab)
                })
                .collect();
            if !on_tab.is_empty() {
                indexes = on_tab;
            }
        }
        indexes.sort_by(|&left, &right| {
            let a = &self.snapshot.items[left];
            let b = &self.snapshot.items[right];
            a.split_index
                .map(|(split, _)| split)
                .unwrap_or(u32::MAX)
                .cmp(&b.split_index.map(|(split, _)| split).unwrap_or(u32::MAX))
                .then_with(|| {
                    a.viewport_slot
                        .as_deref()
                        .unwrap_or("")
                        .cmp(b.viewport_slot.as_deref().unwrap_or(""))
                })
        });
        indexes
    }

    /// Wheel scrolling uses an independent offset. Keyboard scrolling follows the selection.
    pub fn scrolled_offset(
        &self,
        selected_start: usize,
        selected_end: usize,
        viewport: usize,
        total: usize,
    ) -> usize {
        let max_scroll = total.saturating_sub(viewport);
        if self.stick_to_selection {
            if viewport > 0 && selected_end > viewport {
                (selected_end - viewport)
                    .min(selected_start)
                    .min(max_scroll)
            } else {
                0
            }
        } else {
            self.list_scroll.min(max_scroll)
        }
    }

    pub fn drag_marks(&self, idx: usize, hovered: bool) -> (bool, bool) {
        let source = self.drag_active && self.drag_source == Some(idx);
        let target = self.drag_active && hovered && self.drag_source.is_some_and(|src| src != idx);
        (source, target)
    }

    pub fn selected_item(&self) -> Option<&FleetItem> {
        self.snapshot.items.get(self.selected_index)
    }

    pub fn set_toast(&mut self, msg: impl Into<String>, is_error: bool) {
        self.toast = Some((msg.into(), is_error, Instant::now()));
    }

    pub fn move_selection(&mut self, delta: isize) {
        self.move_selection_in_view(delta, 120);
    }

    pub fn move_selection_in_view(&mut self, delta: isize, width: u16) {
        let ordered = self.visual_order(width);
        if ordered.is_empty() {
            return;
        }
        self.stick_to_selection = true;
        self.selected_worker = None;
        let current_pos = ordered
            .iter()
            .position(|&i| i == self.selected_index)
            .unwrap_or(0);
        let len = ordered.len() as isize;
        let next_pos = (current_pos as isize + delta).rem_euclid(len) as usize;
        self.selected_index = ordered[next_pos];
        self.sync_selected_key();
    }

    /// Trackpad swipes emit a burst of wheel events. A discrete mouse notch still moves one row.
    pub fn apply_wheel(&mut self, delta: i32, width: u16) {
        if delta == 0 {
            return;
        }
        let now = Instant::now();
        let discrete = self
            .last_wheel_at
            .map(|at| now.saturating_duration_since(at) > Duration::from_millis(80))
            .unwrap_or(true);
        self.last_wheel_at = Some(now);
        self.stick_to_selection = false;
        let steps = if discrete {
            self.wheel_accum = 0;
            delta.signum()
        } else {
            self.wheel_accum += delta;
            if self.wheel_accum.abs() < 4 {
                return;
            }
            let steps = self.wheel_accum.signum();
            self.wheel_accum -= steps * 4;
            steps
        };
        let lines = if self.effective_view(width) == ViewMode::Sidebar {
            2
        } else {
            1
        };
        let cap = self
            .snapshot
            .items
            .len()
            .saturating_mul(3)
            .saturating_add(8);
        let next = self.list_scroll as isize + steps as isize * lines;
        self.list_scroll = next.clamp(0, cap as isize) as usize;
    }

    pub fn move_board_column(&mut self, delta_col: isize) {
        self.stick_to_selection = true;
        let visible = self.visible_items();
        if visible.is_empty() {
            return;
        }
        let current_col = self
            .selected_item()
            .map(|item| item.activity.column_index())
            .unwrap_or(0);
        for step in 1..=4 {
            let next_col = (current_col as isize + delta_col * step).rem_euclid(4) as usize;
            if let Some((idx, _)) = visible
                .iter()
                .find(|(_, item)| item.activity.column_index() == next_col)
            {
                self.selected_index = *idx;
                self.sync_selected_key();
                return;
            }
        }
    }

    pub fn move_within_board_column(&mut self, delta: isize) {
        let visible = self.visible_items();
        let Some(current) = self.selected_item() else {
            return;
        };
        let col = current.activity.column_index();
        let col_items: Vec<usize> = visible
            .into_iter()
            .filter(|(_, item)| item.activity.column_index() == col)
            .map(|(i, _)| i)
            .collect();
        if col_items.is_empty() {
            return;
        }
        let pos = col_items
            .iter()
            .position(|&i| i == self.selected_index)
            .unwrap_or(0);
        self.stick_to_selection = true;
        let next = (pos as isize + delta).rem_euclid(col_items.len() as isize) as usize;
        self.selected_index = col_items[next];
        self.sync_selected_key();
    }

    pub fn jump_next_waiting(&mut self) -> Option<usize> {
        let visible = self.visible_items();
        let urgent: Vec<usize> = visible
            .into_iter()
            .filter(|(_, item)| {
                !item.is_self_ui && matches!(item.activity, Activity::Attention | Activity::Waiting)
            })
            .map(|(i, _)| i)
            .collect();
        if urgent.is_empty() {
            return None;
        }
        let next = urgent
            .iter()
            .copied()
            .find(|&i| i > self.selected_index)
            .unwrap_or(urgent[0]);
        self.stick_to_selection = true;
        self.selected_index = next;
        self.sync_selected_key();
        Some(next)
    }

    pub fn current_tab_spawn_target(&self) -> Option<Uuid> {
        self.current_tab_right_pane_uuid()
            .or_else(|| {
                self.self_key
                    .as_deref()
                    .and_then(|k| Uuid::parse_str(k).ok())
            })
            .or_else(|| {
                self.selected_item()
                    .and_then(|item| Uuid::parse_str(&item.terminal_key).ok())
            })
    }

    pub fn open_spawn_modal(&mut self) {
        let cwd = self.launch_cwd.clone();
        let cwd_buffer = cwd.display().to_string();
        let target = self.current_tab_spawn_target();
        self.modal = Modal::Spawn {
            cwd,
            cwd_buffer,
            editing_cwd: false,
            target_terminal: target,
            disposition: SpawnDisposition::SplitRight,
            choice_index: 0,
        };
    }

    pub fn open_pair_modal(&mut self) {
        let Some(item) = self.selected_item() else {
            self.set_toast("Select a parent terminal first to pair a child agent", true);
            return;
        };
        let parent_key = item.binding_key().to_owned();
        let parent_agent = item.agent;
        let cwd = item.cwd.clone();
        let rec = runtime::recommended_child_agent(parent_agent);
        let agent_index = CHILD_AGENT_CHOICES
            .iter()
            .position(|&a| a == rec)
            .unwrap_or(0);
        self.modal = Modal::SpawnChild {
            parent_key,
            parent_agent,
            cwd,
            role: TaskRole::Reviewer,
            agent_index,
            prompt_buffer: String::new(),
        };
    }

    pub fn open_title_modal(&mut self) {
        let Some(item) = self.selected_item() else {
            self.set_toast("No terminal selected", true);
            return;
        };
        if item.window_index.is_none() {
            self.set_toast("Cannot set title override on an offline terminal", true);
            return;
        }
        self.modal = Modal::RenameTitle {
            terminal_key: item.terminal_key.clone(),
            buffer: item.title.clone(),
        };
    }

    pub fn confirm_active_modal(&mut self) -> UiEffect {
        match std::mem::replace(&mut self.modal, Modal::None) {
            Modal::RenameTitle {
                terminal_key,
                buffer,
            } => {
                if let Ok(uuid) = Uuid::parse_str(&terminal_key) {
                    UiEffect::RenameTitle(uuid, buffer.trim().to_owned())
                } else {
                    UiEffect::None
                }
            }
            Modal::Spawn {
                cwd,
                cwd_buffer,
                target_terminal,
                disposition,
                choice_index,
                ..
            } => match resolve_workspace(&cwd_buffer, &self.launch_cwd) {
                Ok(resolved) => {
                    let choice = SpawnTargetChoice::ALL[choice_index];
                    let state_dir = self.state_dir.clone();
                    let launched = choice
                        .command_name()
                        .map(|bin| coordinator_command(bin, state_dir.as_deref(), &resolved));
                    UiEffect::Spawn {
                        target: target_terminal,
                        disposition,
                        cwd: resolved.clone(),
                        command: launched.as_ref().map(|(command, _)| command.clone()),
                        coordinator: launched.map(|(_, coordinator)| coordinator),
                    }
                }
                Err(message) => {
                    self.modal = Modal::Spawn {
                        cwd,
                        cwd_buffer,
                        editing_cwd: true,
                        target_terminal,
                        disposition,
                        choice_index,
                    };
                    self.set_toast(message, true);
                    UiEffect::None
                }
            },
            Modal::SpawnChild {
                parent_key,
                parent_agent,
                cwd,
                role,
                agent_index,
                prompt_buffer,
            } => {
                let goal = if prompt_buffer.trim().is_empty() {
                    role.default_goal().to_owned()
                } else {
                    prompt_buffer.trim().to_owned()
                };
                UiEffect::SpawnChild {
                    parent_key,
                    parent_agent,
                    child_agent: CHILD_AGENT_CHOICES[agent_index],
                    role,
                    goal,
                    cwd,
                }
            }
            Modal::Help | Modal::Filter | Modal::Session { .. } | Modal::None => UiEffect::None,
        }
    }
}

fn coordinator_command(
    agent_bin: &str,
    explicit_state_dir: Option<&Path>,
    cwd: &Path,
) -> (String, CoordinatorSpawn) {
    let agent = Agent::parse(agent_bin).unwrap_or(Agent::Claude);
    let key = runtime::generate_synthetic_terminal_key();
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("graveyard"));
    let state_dir = explicit_state_dir
        .map(Path::to_path_buf)
        .or_else(|| {
            crate::runtime_env::var("STATE_DIR")
                .ok()
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        })
        .or_else(|| crate::sessions::default_state_dir().ok())
        .unwrap_or_else(|| PathBuf::from("/tmp/graveyard-state"));
    let acpee = crate::acpee::locate();
    let command = runtime::build_parent_launch_command(
        &exe,
        &state_dir,
        agent,
        &runtime::AgentLaunchOptions::default(),
        cwd,
        &runtime::CoordinatorTarget {
            key: &key,
            acpee: &acpee,
        },
    );
    (command, CoordinatorSpawn { key, agent })
}

fn shell_launch_command(command: &str, _explicit_state_dir: Option<&Path>, cwd: &Path) -> String {
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| s.starts_with('/') && !s.chars().any(char::is_control))
        .unwrap_or_else(|| "/bin/zsh".into());
    let directory = shell_quote(&cwd.to_string_lossy());
    format!(
        "{} -lic {}",
        shell_quote(&shell),
        shell_quote(&format!(
            "cd {directory} && {command}; exec {}",
            shell_quote(&shell)
        ))
    )
}

fn process_launch_directory() -> PathBuf {
    std::env::current_dir()
        .ok()
        .map(|dir| dir.canonicalize().unwrap_or(dir))
        .filter(|dir| dir.is_dir())
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn home_dir() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "Home directory is not set".to_owned())
}

/// Resolves a spawn-dialog path against the directory where Graveyard was started.
pub(crate) fn resolve_workspace(raw: &str, launch_cwd: &Path) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Workspace path is empty".to_owned());
    }
    if trimmed.chars().any(char::is_control) {
        return Err("Workspace path contains control characters".to_owned());
    }
    let expanded = if trimmed == "~" {
        home_dir()?
    } else if let Some(rest) = trimmed.strip_prefix("~/") {
        home_dir()?.join(rest)
    } else {
        PathBuf::from(trimmed)
    };
    let absolute = if expanded.is_absolute() {
        expanded
    } else {
        launch_cwd.join(expanded)
    };
    let canonical = absolute
        .canonicalize()
        .map_err(|_| format!("Workspace is not a directory: {}", absolute.display()))?;
    if !canonical.is_dir() {
        return Err(format!(
            "Workspace is not a directory: {}",
            canonical.display()
        ));
    }
    Ok(canonical)
}

mod keys;
