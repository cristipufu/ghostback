use std::path::PathBuf;

use uuid::Uuid;

use crate::macos::SpawnDisposition;

use super::super::canvas::{Canvas, HitTarget};
use super::super::demo::demo_snapshot;
use super::super::input::{KeyEvent, MouseEvent, MouseKind};
use super::{
    CHILD_AGENT_CHOICES, Modal, SidebarGroup, SpawnTargetChoice, UiEffect, ViewMode,
    shell_launch_command, update_pair_modal_role,
};

impl super::AppState {
    pub fn handle_key(&mut self, key: KeyEvent, width: u16) -> UiEffect {
        if let Some(effect) = self.handle_modal_key(&key) {
            return effect;
        }
        self.handle_view_key(key, width)
    }

    fn handle_modal_key(&mut self, key: &KeyEvent) -> Option<UiEffect> {
        if matches!(self.modal, Modal::Spawn { .. }) {
            return Some(self.handle_spawn_modal_key(key));
        }
        match &mut self.modal {
            Modal::None => None,
            Modal::Help => {
                if matches!(
                    key,
                    KeyEvent::Escape | KeyEvent::Enter | KeyEvent::Char('?' | 'q')
                ) {
                    self.modal = Modal::None;
                }
                Some(UiEffect::None)
            }
            Modal::Filter => {
                match *key {
                    KeyEvent::Escape | KeyEvent::Enter => {
                        self.modal = Modal::None;
                    }
                    KeyEvent::Backspace => {
                        self.filter_query.pop();
                        self.clamp_selection();
                    }
                    KeyEvent::Char(ch) if !ch.is_control() => {
                        self.filter_query.push(ch);
                        self.clamp_selection();
                    }
                    KeyEvent::CtrlC => self.should_quit = true,
                    _ => {}
                }
                Some(UiEffect::None)
            }
            Modal::RenameTitle { buffer, .. } => {
                match *key {
                    KeyEvent::Escape => {
                        self.modal = Modal::None;
                    }
                    KeyEvent::Enter => {
                        return Some(self.confirm_active_modal());
                    }
                    KeyEvent::Backspace => {
                        buffer.pop();
                    }
                    KeyEvent::Char('\u{15}') => {
                        buffer.clear();
                    }
                    KeyEvent::Char(ch) if !ch.is_control() && buffer.len() < 120 => {
                        buffer.push(ch);
                    }
                    KeyEvent::CtrlC => self.should_quit = true,
                    _ => {}
                }
                Some(UiEffect::None)
            }
            Modal::Spawn { .. } => Some(UiEffect::None),
            Modal::Session { terminal_key } => {
                let terminal_key = terminal_key.clone();
                let Some(index) = self.session_index(&terminal_key) else {
                    self.modal = Modal::None;
                    return Some(UiEffect::None);
                };
                Some(self.session_menu_key(key, index))
            }
            Modal::SpawnChild {
                role,
                agent_index,
                prompt_buffer,
                ..
            } => {
                match *key {
                    KeyEvent::Escape => {
                        self.modal = Modal::None;
                    }
                    KeyEvent::Tab | KeyEvent::Right => {
                        let next = role.next();
                        update_pair_modal_role(role, prompt_buffer, next);
                    }
                    KeyEvent::BackTab | KeyEvent::Left => {
                        let prev = role.prev();
                        update_pair_modal_role(role, prompt_buffer, prev);
                    }
                    KeyEvent::Down => {
                        *agent_index = (*agent_index + 1) % CHILD_AGENT_CHOICES.len();
                    }
                    KeyEvent::Up => {
                        *agent_index = (*agent_index + CHILD_AGENT_CHOICES.len() - 1)
                            % CHILD_AGENT_CHOICES.len();
                    }
                    KeyEvent::Char(c @ '1'..='6') if prompt_buffer.is_empty() => {
                        let idx = (c as usize) - ('1' as usize);
                        if idx < CHILD_AGENT_CHOICES.len() {
                            *agent_index = idx;
                        }
                    }
                    KeyEvent::Backspace => {
                        prompt_buffer.pop();
                    }
                    KeyEvent::Char('\u{15}') => {
                        prompt_buffer.clear();
                    }
                    KeyEvent::Char(ch) if !ch.is_control() && prompt_buffer.len() < 400 => {
                        prompt_buffer.push(ch);
                    }
                    KeyEvent::Enter => {
                        return Some(self.confirm_active_modal());
                    }
                    KeyEvent::CtrlC => self.should_quit = true,
                    _ => {}
                }
                Some(UiEffect::None)
            }
        }
    }

    fn handle_view_key(&mut self, key: KeyEvent, width: u16) -> UiEffect {
        let view = self.effective_view(width);
        match key {
            KeyEvent::CtrlC | KeyEvent::Char('q') => {
                self.should_quit = true;
            }
            KeyEvent::Escape => {
                if !self.filter_query.is_empty() || self.status_filter.is_some() {
                    self.filter_query.clear();
                    self.status_filter = None;
                    self.clamp_selection();
                } else {
                    self.set_toast("Press q or Ctrl+C to quit Graveyard", false);
                }
            }
            KeyEvent::Down | KeyEvent::Char('j') => {
                if view == ViewMode::Board {
                    self.move_within_board_column(1);
                } else {
                    self.move_selection_in_view(1, width);
                }
            }
            KeyEvent::Up | KeyEvent::Char('k') => {
                if view == ViewMode::Board {
                    self.move_within_board_column(-1);
                } else {
                    self.move_selection_in_view(-1, width);
                }
            }
            KeyEvent::PageDown => {
                self.move_selection_in_view(5, width);
            }
            KeyEvent::PageUp => {
                self.move_selection_in_view(-5, width);
            }
            KeyEvent::Home => {
                let ordered = self.visual_order(width);
                if let Some(&first) = ordered.first() {
                    self.stick_to_selection = true;
                    self.selected_worker = None;
                    self.selected_index = first;
                    self.sync_selected_key();
                }
            }
            KeyEvent::End | KeyEvent::Char('G') => {
                let ordered = self.visual_order(width);
                if let Some(&last) = ordered.last() {
                    self.stick_to_selection = true;
                    self.selected_worker = None;
                    self.selected_index = last;
                    self.sync_selected_key();
                }
            }
            KeyEvent::Right | KeyEvent::Char('l') => {
                if view == ViewMode::Board {
                    self.move_board_column(1);
                } else {
                    self.move_selection_in_view(1, width);
                }
            }
            KeyEvent::Left | KeyEvent::Char('h') => {
                if view == ViewMode::Board {
                    self.move_board_column(-1);
                } else {
                    self.move_selection_in_view(-1, width);
                }
            }
            KeyEvent::Enter => {
                if view == ViewMode::Sidebar {
                    self.set_toast("Right-click a session to add it to a screen.", false);
                    return UiEffect::None;
                }
                return self.focus_or_resume_item(self.selected_index);
            }
            KeyEvent::Char('u' | ' ') => {
                if let Some(idx) = self.jump_next_waiting() {
                    if let Some(item) = self.snapshot.items.get(idx)
                        && item.window_index.is_some()
                        && let Ok(uuid) = Uuid::parse_str(&item.terminal_key)
                    {
                        return UiEffect::Focus(uuid);
                    }
                } else {
                    self.set_toast("No waiting or attention agents right now", false);
                }
            }
            KeyEvent::Char('n') => self.open_spawn_modal(),
            KeyEvent::Char('t') => self.open_title_modal(),
            KeyEvent::Char('/') => {
                self.modal = Modal::Filter;
            }
            KeyEvent::Char('?') => {
                self.modal = Modal::Help;
            }
            KeyEvent::Char('a') => {
                self.agents_only = !self.agents_only;
                self.clamp_selection();
                self.set_toast(
                    if self.agents_only {
                        "Filter: Showing agent sessions only"
                    } else {
                        "Filter: Showing all Ghostty terminals & sessions"
                    },
                    false,
                );
            }
            KeyEvent::Char('s') => {
                self.show_saved = !self.show_saved;
                self.clamp_selection();
                self.set_toast(
                    if self.show_saved {
                        format!(
                            "Showing {} saved/retired sessions (press s to hide)",
                            self.snapshot.saved_count
                        )
                    } else {
                        "Hiding historical retired sessions (press s to show)".to_owned()
                    },
                    false,
                );
            }
            KeyEvent::Char('g') => {
                self.sidebar_group = match self.sidebar_group {
                    SidebarGroup::Status => SidebarGroup::Project,
                    SidebarGroup::Project => SidebarGroup::Status,
                };
            }
            KeyEvent::Char('r') => {
                if let Some(item) = self.selected_item() {
                    return UiEffect::Retry(Some(item.binding_key().to_owned()));
                }
            }
            KeyEvent::Char('R') => {
                return UiEffect::Retry(None);
            }
            KeyEvent::Char('w') => {
                self.demo_mode = false;
                return UiEffect::Refresh;
            }
            KeyEvent::Char('D') => {
                self.demo_mode = !self.demo_mode;
                if self.demo_mode {
                    self.update_snapshot(demo_snapshot());
                    self.selected_index = 0;
                    self.sync_selected_key();
                    self.set_toast(
                        "Demo mode enabled (8 sample agents). Press Shift+D or w for live Ghostty.",
                        false,
                    );
                } else {
                    return UiEffect::Refresh;
                }
            }
            KeyEvent::Char('d') => {
                return UiEffect::DockSidebar;
            }
            KeyEvent::Char('c') => {
                if let Some(item) = self.selected_item() {
                    if let Some(cmd) = &item.resume_command {
                        return UiEffect::CopyCommand(cmd.clone());
                    }
                    self.set_toast("Selected terminal has no saved resume command", true);
                }
            }
            KeyEvent::Char('-' | 'z') => {
                if self.selected_item().is_some() {
                    return UiEffect::HideSession(self.selected_index);
                }
            }
            KeyEvent::Char('x') => {
                if self.selected_item().is_some() {
                    return UiEffect::CloseSession(self.selected_index);
                }
            }
            KeyEvent::Char('J') => {
                return self.swap_with_neighbor(1, width);
            }
            KeyEvent::Char('K') => {
                return self.swap_with_neighbor(-1, width);
            }
            KeyEvent::Char('m') => {
                let next = self.grid_layout.next();
                self.grid_layout = next;
                return UiEffect::ApplyGridLayout(next);
            }
            _ => {}
        }
        UiEffect::None
    }

    fn swap_with_neighbor(&mut self, delta: isize, width: u16) -> UiEffect {
        let ordered = self.visual_order(width);
        if ordered.len() < 2 {
            return UiEffect::None;
        }
        let current_pos = ordered
            .iter()
            .position(|&i| i == self.selected_index)
            .unwrap_or(0);
        let len = ordered.len() as isize;
        let neighbor_pos = (current_pos as isize + delta).rem_euclid(len) as usize;
        let src = self.selected_index;
        let dst = ordered[neighbor_pos];
        if src == dst {
            return UiEffect::None;
        }
        UiEffect::SwapSessions(src, dst)
    }

    pub fn handle_mouse(&mut self, ev: MouseEvent, canvas: &Canvas) -> UiEffect {
        match ev.kind {
            MouseKind::Move => {
                self.hover_pos = Some((ev.col, ev.row));
                UiEffect::None
            }
            MouseKind::Drag => {
                self.hover_pos = Some((ev.col, ev.row));
                if let Some(src) = self.drag_source
                    && let Some(HitTarget::SelectCard(dst) | HitTarget::FocusCard(dst)) =
                        canvas.hit_at(ev.col, ev.row)
                    && *dst != src
                {
                    self.drag_active = true;
                }
                UiEffect::None
            }
            MouseKind::RightDown => self.open_session_menu(ev, canvas),
            MouseKind::LeftUp => {
                self.hover_pos = Some((ev.col, ev.row));
                let src = self.drag_source.take();
                let was_dragging = std::mem::replace(&mut self.drag_active, false);
                if was_dragging
                    && let Some(src_idx) = src
                    && let Some(HitTarget::SelectCard(dst_idx) | HitTarget::FocusCard(dst_idx)) =
                        canvas.hit_at(ev.col, ev.row)
                    && *dst_idx != src_idx
                {
                    let dst = *dst_idx;
                    self.selected_index = dst;
                    self.sync_selected_key();
                    return UiEffect::SwapSessions(src_idx, dst);
                }
                UiEffect::None
            }
            MouseKind::ScrollUp => {
                self.apply_wheel(-1, canvas.width);
                UiEffect::None
            }
            MouseKind::ScrollDown => {
                self.apply_wheel(1, canvas.width);
                UiEffect::None
            }
            MouseKind::LeftDown => {
                self.hover_pos = Some((ev.col, ev.row));
                if matches!(self.modal, Modal::Session { .. }) {
                    if let Some(hit) = canvas.hit_at(ev.col, ev.row).cloned()
                        && matches!(
                            hit,
                            HitTarget::HideCard(_)
                                | HitTarget::CloseCard(_)
                                | HitTarget::PlaceInSlot { .. }
                                | HitTarget::ModalCancel
                        )
                    {
                        return self.apply_hit(hit);
                    }
                    self.modal = Modal::None;
                    return UiEffect::None;
                }
                let Some(hit) = canvas.hit_at(ev.col, ev.row).cloned() else {
                    self.drag_source = None;
                    self.drag_active = false;
                    return UiEffect::None;
                };
                if let HitTarget::SelectCard(idx) = hit {
                    self.drag_source = Some(idx);
                    self.drag_active = false;
                } else {
                    self.drag_source = None;
                    self.drag_active = false;
                }
                self.apply_hit(hit)
            }
        }
    }

    pub fn apply_hit(&mut self, hit: HitTarget) -> UiEffect {
        match hit {
            HitTarget::SelectCard(idx) => {
                self.selected_worker = None;
                self.selected_index = idx;
                self.sync_selected_key();
                UiEffect::None
            }
            HitTarget::SelectWorker(id) => {
                self.select_worker(&id);
                UiEffect::None
            }
            HitTarget::FocusCard(idx) => {
                self.selected_worker = None;
                self.selected_index = idx;
                self.sync_selected_key();
                self.focus_or_resume_item(idx)
            }
            HitTarget::HideCard(idx) => {
                self.modal = Modal::None;
                self.selected_index = idx;
                self.sync_selected_key();
                UiEffect::HideSession(idx)
            }
            HitTarget::CloseCard(idx) => {
                self.modal = Modal::None;
                self.selected_index = idx;
                self.sync_selected_key();
                UiEffect::CloseSession(idx)
            }
            HitTarget::PlaceInSlot { item, slot } => {
                self.modal = Modal::None;
                self.selected_index = item;
                self.sync_selected_key();
                UiEffect::PlaceInSlot { item, slot }
            }
            HitTarget::ApplyGrid(layout) => {
                self.grid_layout = layout;
                UiEffect::ApplyGridLayout(layout)
            }
            HitTarget::CycleGrid => {
                let next = self.grid_layout.next();
                self.grid_layout = next;
                UiEffect::ApplyGridLayout(next)
            }
            HitTarget::SetView(v) => {
                self.adopt_view(v);
                UiEffect::None
            }
            HitTarget::FilterStatus(status) => {
                self.status_filter = status;
                self.clamp_selection();
                UiEffect::None
            }
            HitTarget::ToggleAgentsOnly => {
                self.agents_only = !self.agents_only;
                self.clamp_selection();
                UiEffect::None
            }
            HitTarget::ToggleShowSaved => {
                self.show_saved = !self.show_saved;
                self.clamp_selection();
                UiEffect::None
            }
            HitTarget::ToggleSidebarGroup => {
                self.sidebar_group = match self.sidebar_group {
                    SidebarGroup::Status => SidebarGroup::Project,
                    SidebarGroup::Project => SidebarGroup::Status,
                };
                UiEffect::None
            }
            HitTarget::JumpNextWaiting => {
                if let Some(idx) = self.jump_next_waiting()
                    && let Some(item) = self.snapshot.items.get(idx)
                    && item.window_index.is_some()
                    && let Ok(uuid) = Uuid::parse_str(&item.terminal_key)
                {
                    return UiEffect::Focus(uuid);
                }
                UiEffect::None
            }
            HitTarget::OpenSpawnModal => {
                self.open_spawn_modal();
                UiEffect::None
            }
            HitTarget::OpenPairModal => {
                self.open_pair_modal();
                UiEffect::None
            }
            HitTarget::OpenTitleModal => {
                self.open_title_modal();
                UiEffect::None
            }
            HitTarget::OpenFilterBar => {
                self.modal = Modal::Filter;
                UiEffect::None
            }
            HitTarget::ToggleHelp => {
                self.modal = if self.modal == Modal::Help {
                    Modal::None
                } else {
                    Modal::Help
                };
                UiEffect::None
            }
            HitTarget::TriggerRetrySelected => {
                if let Some(item) = self.selected_item() {
                    return UiEffect::Retry(Some(item.binding_key().to_owned()));
                }
                UiEffect::None
            }
            HitTarget::TriggerScan => UiEffect::Refresh,
            HitTarget::TriggerDockSidebar => UiEffect::DockSidebar,
            HitTarget::TriggerCopyCommand => {
                if let Some(item) = self.selected_item()
                    && let Some(cmd) = &item.resume_command
                {
                    return UiEffect::CopyCommand(cmd.clone());
                }
                self.set_toast("No saved resume command for this terminal", true);
                UiEffect::None
            }
            HitTarget::QuickSplitRight => self.quick_spawn(SpawnDisposition::SplitRight),
            HitTarget::QuickSplitDown => self.quick_spawn(SpawnDisposition::SplitDown),
            HitTarget::QuickNewTab => self.quick_spawn(SpawnDisposition::NewTab),
            HitTarget::ModalSelectDisposition(d) => {
                if let Modal::Spawn { disposition, .. } = &mut self.modal {
                    *disposition = d;
                }
                UiEffect::None
            }
            HitTarget::ModalSelectRole(r) => {
                if let Modal::SpawnChild {
                    role,
                    prompt_buffer,
                    ..
                } = &mut self.modal
                {
                    update_pair_modal_role(role, prompt_buffer, r);
                }
                UiEffect::None
            }
            HitTarget::ModalSelectChoice(idx) => {
                match &mut self.modal {
                    Modal::Spawn { choice_index, .. } if idx < SpawnTargetChoice::ALL.len() => {
                        *choice_index = idx;
                    }
                    Modal::SpawnChild { agent_index, .. } if idx < CHILD_AGENT_CHOICES.len() => {
                        *agent_index = idx;
                    }
                    _ => {}
                }
                UiEffect::None
            }
            HitTarget::ModalConfirm => self.confirm_active_modal(),
            HitTarget::ModalCancel => {
                self.modal = Modal::None;
                UiEffect::None
            }
        }
    }

    fn open_session_menu(&mut self, ev: MouseEvent, canvas: &Canvas) -> UiEffect {
        self.hover_pos = Some((ev.col, ev.row));
        self.drag_source = None;
        self.drag_active = false;
        let Some(hit) = canvas.hit_at(ev.col, ev.row).cloned() else {
            if matches!(self.modal, Modal::Session { .. }) {
                self.modal = Modal::None;
            }
            return UiEffect::None;
        };
        let idx = match hit {
            HitTarget::SelectWorker(_) => {
                self.set_toast(
                    "This subagent has no screen. Answer it in the coordinator terminal.",
                    false,
                );
                return UiEffect::None;
            }
            HitTarget::SelectCard(idx) | HitTarget::FocusCard(idx) => idx,
            _ => {
                if matches!(self.modal, Modal::Session { .. }) {
                    self.modal = Modal::None;
                }
                return UiEffect::None;
            }
        };
        if self
            .snapshot
            .items
            .get(idx)
            .is_some_and(|item| item.is_self_ui)
        {
            self.set_toast("This pane is Graveyard.", false);
            return UiEffect::None;
        }
        let Some(item) = self.snapshot.items.get(idx) else {
            return UiEffect::None;
        };
        let terminal_key = item.terminal_key.clone();
        self.selected_index = idx;
        self.sync_selected_key();
        self.modal = Modal::Session { terminal_key };
        UiEffect::None
    }

    fn session_menu_key(&mut self, key: &KeyEvent, index: usize) -> UiEffect {
        match *key {
            KeyEvent::Escape | KeyEvent::Char('q') => {
                self.modal = Modal::None;
                UiEffect::None
            }
            KeyEvent::Char('h' | '-' | 'z') => {
                self.modal = Modal::None;
                UiEffect::HideSession(index)
            }
            KeyEvent::Char('x') => {
                self.modal = Modal::None;
                UiEffect::CloseSession(index)
            }
            KeyEvent::Char(ch @ '1'..='9') => {
                let slot = usize::from(ch as u8 - b'1');
                if slot >= self.screen_count() {
                    return UiEffect::None;
                }
                self.modal = Modal::None;
                UiEffect::PlaceInSlot { item: index, slot }
            }
            KeyEvent::CtrlC => {
                self.should_quit = true;
                UiEffect::None
            }
            _ => UiEffect::None,
        }
    }

    fn focus_or_resume_item(&mut self, idx: usize) -> UiEffect {
        let Some(item) = self.snapshot.items.get(idx) else {
            return UiEffect::None;
        };
        if item.is_hidden
            && let Some(ref pty_id) = item.pty_id
        {
            return UiEffect::AttachHiddenPty {
                pty_id: pty_id.clone(),
                cwd: item.cwd.clone(),
                title: item.title.clone(),
            };
        }
        if item.window_index.is_some()
            && let Ok(uuid) = Uuid::parse_str(&item.terminal_key)
        {
            return UiEffect::Focus(uuid);
        }
        if let Some(resume_cmd) = item.resume_command.clone() {
            let cwd = item.cwd.clone();
            let target = self.current_tab_spawn_target();
            let state_dir = self.state_dir.as_deref();
            let command = shell_launch_command(&resume_cmd, state_dir, &cwd);
            return UiEffect::Spawn {
                target,
                disposition: SpawnDisposition::SplitRight,
                cwd,
                command: Some(command),
                coordinator: None,
            };
        }
        self.set_toast("Session is offline and has no saved resume command.", true);
        UiEffect::None
    }

    fn handle_spawn_modal_key(&mut self, key: &KeyEvent) -> UiEffect {
        if matches!(
            self.modal,
            Modal::Spawn {
                editing_cwd: true,
                ..
            }
        ) {
            self.edit_spawn_directory(key)
        } else {
            self.navigate_spawn_modal(key)
        }
    }

    fn edit_spawn_directory(&mut self, key: &KeyEvent) -> UiEffect {
        let launch = self.launch_cwd.clone();
        let mut quit = false;
        let mut error = None;
        if let Modal::Spawn {
            cwd,
            cwd_buffer,
            editing_cwd,
            ..
        } = &mut self.modal
        {
            match *key {
                KeyEvent::Escape => {
                    *cwd_buffer = cwd.display().to_string();
                    *editing_cwd = false;
                }
                KeyEvent::Enter => match super::resolve_workspace(cwd_buffer, &launch) {
                    Ok(resolved) => {
                        *cwd_buffer = resolved.display().to_string();
                        *cwd = resolved;
                        *editing_cwd = false;
                    }
                    Err(message) => error = Some(message),
                },
                KeyEvent::Backspace => {
                    cwd_buffer.pop();
                }
                KeyEvent::Char('\u{15}') => cwd_buffer.clear(),
                KeyEvent::Char(ch) if !ch.is_control() && cwd_buffer.len() < 1024 => {
                    cwd_buffer.push(ch);
                }
                KeyEvent::CtrlC => quit = true,
                _ => {}
            }
        }
        if quit {
            self.should_quit = true;
        }
        if let Some(message) = error {
            self.set_toast(message, true);
        }
        UiEffect::None
    }

    fn navigate_spawn_modal(&mut self, key: &KeyEvent) -> UiEffect {
        match *key {
            KeyEvent::Escape | KeyEvent::Char('q') => {
                self.modal = Modal::None;
                return UiEffect::None;
            }
            KeyEvent::Enter => return self.confirm_active_modal(),
            KeyEvent::Char('e') => {
                if let Modal::Spawn { editing_cwd, .. } = &mut self.modal {
                    *editing_cwd = true;
                }
                return UiEffect::None;
            }
            KeyEvent::Char('[') => {
                self.cycle_spawn_directory(false);
                return UiEffect::None;
            }
            KeyEvent::Char(']') => {
                self.cycle_spawn_directory(true);
                return UiEffect::None;
            }
            KeyEvent::CtrlC => {
                self.should_quit = true;
                return UiEffect::None;
            }
            _ => {}
        }
        if let Modal::Spawn {
            disposition,
            choice_index,
            ..
        } = &mut self.modal
        {
            match *key {
                KeyEvent::Tab | KeyEvent::Right | KeyEvent::Char('l') => {
                    *disposition = match disposition {
                        SpawnDisposition::SplitRight | SpawnDisposition::SidebarRight => {
                            SpawnDisposition::SplitDown
                        }
                        SpawnDisposition::SplitDown => SpawnDisposition::NewTab,
                        SpawnDisposition::NewTab => SpawnDisposition::NewWindow,
                        SpawnDisposition::NewWindow | SpawnDisposition::SplitLeft => {
                            SpawnDisposition::SplitRight
                        }
                    };
                }
                KeyEvent::BackTab | KeyEvent::Left | KeyEvent::Char('h') => {
                    *disposition = match disposition {
                        SpawnDisposition::SplitRight | SpawnDisposition::SidebarRight => {
                            SpawnDisposition::NewWindow
                        }
                        SpawnDisposition::SplitDown => SpawnDisposition::SplitRight,
                        SpawnDisposition::NewTab => SpawnDisposition::SplitDown,
                        SpawnDisposition::NewWindow | SpawnDisposition::SplitLeft => {
                            SpawnDisposition::NewTab
                        }
                    };
                }
                KeyEvent::Down | KeyEvent::Char('j') => {
                    *choice_index = (*choice_index + 1) % SpawnTargetChoice::ALL.len();
                }
                KeyEvent::Up | KeyEvent::Char('k') => {
                    *choice_index = (*choice_index + SpawnTargetChoice::ALL.len() - 1)
                        % SpawnTargetChoice::ALL.len();
                }
                KeyEvent::Char(c @ '1'..='6') => {
                    let idx = (c as usize) - ('1' as usize);
                    if idx < SpawnTargetChoice::ALL.len() {
                        *choice_index = idx;
                    }
                }
                _ => {}
            }
        }
        UiEffect::None
    }

    fn spawn_directory_choices(&self) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        if self.launch_cwd.is_absolute() {
            dirs.push(self.launch_cwd.clone());
        }
        for item in &self.snapshot.items {
            if item.cwd.as_os_str().is_empty() || !item.cwd.is_absolute() {
                continue;
            }
            if dirs.iter().any(|dir| dir == &item.cwd) {
                continue;
            }
            dirs.push(item.cwd.clone());
        }
        dirs
    }

    fn cycle_spawn_directory(&mut self, forward: bool) {
        let choices = self.spawn_directory_choices();
        if choices.is_empty() {
            return;
        }
        let Modal::Spawn {
            cwd,
            cwd_buffer,
            editing_cwd,
            ..
        } = &mut self.modal
        else {
            return;
        };
        if *editing_cwd {
            return;
        }
        let current = choices.iter().position(|dir| dir == cwd).unwrap_or(0);
        let len = choices.len();
        let next = if forward {
            (current + 1) % len
        } else {
            (current + len - 1) % len
        };
        let chosen = choices[next].clone();
        *cwd = chosen.clone();
        *cwd_buffer = chosen.display().to_string();
    }

    fn quick_spawn(&self, disposition: SpawnDisposition) -> UiEffect {
        let cwd = self.launch_cwd.clone();
        let target = self.current_tab_spawn_target();
        UiEffect::Spawn {
            target,
            disposition,
            cwd,
            command: None,
            coordinator: None,
        }
    }
}
