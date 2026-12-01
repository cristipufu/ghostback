use crate::acpee::Subagent;
use crate::runtime::{Task, TaskStatus};

use super::super::canvas::{
    Canvas, HitTarget, Rect, Rgb, Style, activity_colors, agent_colors, palette,
};
use super::super::snapshot::FleetItem;
use super::super::state::{AppState, GridLayout, SidebarGroup, SidebarRow, SidebarSection};

enum SidebarVLine<'a> {
    SectionHeader {
        title: String,
        fg: Rgb,
    },
    CardTop {
        idx: usize,
        item: &'a FleetItem,
        child_info: Option<(&'a Task, bool)>,
    },
    CardBottom {
        idx: usize,
        item: &'a FleetItem,
        child_info: Option<(&'a Task, bool)>,
    },
    Worker {
        worker: &'a Subagent,
        is_last: bool,
    },
}

fn build_sidebar_vlines<'a>(
    state: &AppState,
    groups: Vec<SidebarSection<'a>>,
) -> (Vec<SidebarVLine<'a>>, Option<(usize, usize)>, usize, usize) {
    let mut vlines = Vec::new();
    let mut selected_span = None;
    let mut selected_ord = 1usize;
    let mut card_counter = 0usize;

    for section in groups {
        let header_line = vlines.len();
        vlines.push(SidebarVLine::SectionHeader {
            title: section.title,
            fg: section.fg,
        });
        for (row_in_sec, row) in section.rows.into_iter().enumerate() {
            match row {
                SidebarRow::Session {
                    idx,
                    item,
                    child_info,
                } => {
                    card_counter += 1;
                    let top_line = vlines.len();
                    vlines.push(SidebarVLine::CardTop {
                        idx,
                        item,
                        child_info,
                    });
                    vlines.push(SidebarVLine::CardBottom {
                        idx,
                        item,
                        child_info,
                    });
                    if state.selected_worker.is_none() && state.selected_index == idx {
                        selected_ord = card_counter;
                        let span_start = if row_in_sec == 0 {
                            header_line
                        } else {
                            top_line
                        };
                        selected_span = Some((span_start, top_line + 2));
                    }
                }
                SidebarRow::Worker { worker, is_last } => {
                    let line = vlines.len();
                    if state.selected_worker.as_deref() == Some(worker.id.as_str()) {
                        selected_span = Some((line, line + 1));
                    }
                    vlines.push(SidebarVLine::Worker { worker, is_last });
                }
            }
        }
    }

    (vlines, selected_span, selected_ord, card_counter)
}

pub(super) fn render_sidebar_view(state: &AppState, rect: Rect, canvas: &mut Canvas) {
    canvas.draw_box(rect, palette::BORDER_SUBTLE, palette::BG_COLUMN, true, None);

    let group_label = match state.sidebar_group {
        SidebarGroup::Status => " ◧ SIDEBAR · Group: Status (g) ",
        SidebarGroup::Project => " ◧ SIDEBAR · Group: Project (g) ",
    };
    let gw = canvas.put_str(
        rect.x + 2,
        rect.y,
        rect.w.saturating_sub(4),
        group_label,
        Style::new(palette::FG_SECONDARY, palette::BG_COLUMN).bold(),
    );
    canvas.register_hit(
        Rect::new(rect.x + 2, rect.y, gw, 1),
        HitTarget::ToggleSidebarGroup,
    );

    let show_grid_bar = rect.h >= 12;
    if show_grid_bar {
        let gy = rect.y + 1;
        canvas.fill_rect(
            Rect::new(rect.x + 1, gy, rect.w.saturating_sub(2), 1),
            palette::BG_TOOLBAR,
        );
        let mut gx = rect.x + 2;
        for layout in GridLayout::ALL {
            if gx.saturating_add(3) >= rect.x + rect.w - 1 {
                break;
            }
            let active = state.grid_layout == layout;
            let (fg, bg) = if active {
                (palette::FG_BRIGHT, palette::ACCENT_BRAND)
            } else {
                (palette::FG_SECONDARY, palette::BG_PILL)
            };
            let pw = canvas.put_str(
                gx,
                gy,
                (rect.x + rect.w - 1).saturating_sub(gx),
                layout.short_label(),
                Style::new(fg, bg).with_bold(active),
            );
            canvas.register_hit(Rect::new(gx, gy, pw, 1), HitTarget::ApplyGrid(layout));
            gx = gx.saturating_add(pw + 1);
        }
        if gx.saturating_add(5) < rect.x + rect.w {
            let hw = canvas.put_str(
                gx,
                gy,
                (rect.x + rect.w - 1).saturating_sub(gx),
                "-Hide",
                Style::new(palette::WAITING_FG, palette::BG_PILL).bold(),
            );
            canvas.register_hit(
                Rect::new(gx, gy, hw, 1),
                HitTarget::HideCard(state.selected_index),
            );
            gx = gx.saturating_add(hw + 1);
        }
        if gx.saturating_add(4) < rect.x + rect.w {
            let xw = canvas.put_str(
                gx,
                gy,
                (rect.x + rect.w - 1).saturating_sub(gx),
                "×End",
                Style::new(palette::ATTENTION_FG, palette::BG_PILL).bold(),
            );
            canvas.register_hit(
                Rect::new(gx, gy, xw, 1),
                HitTarget::CloseCard(state.selected_index),
            );
        }
    }

    let groups = state.sidebar_sections();
    if groups.is_empty() {
        canvas.put_str(
            rect.x + 2,
            rect.y + 3,
            rect.w.saturating_sub(4),
            "No matching terminals.",
            Style::new(palette::FG_MUTED, palette::BG_COLUMN),
        );
        return;
    }

    let show_mini_insp = rect.h >= 15 && state.selected_item().is_some();
    let list_top = if show_grid_bar {
        rect.y + 2
    } else {
        rect.y + 1
    };
    let list_bottom = if show_mini_insp {
        rect.y + rect.h.saturating_sub(4)
    } else {
        rect.y + rect.h.saturating_sub(1)
    };
    let list_h = usize::from(list_bottom.saturating_sub(list_top));
    if list_h == 0 {
        return;
    }

    let (vlines, selected_span, selected_ord, card_counter) = build_sidebar_vlines(state, groups);

    let pos_badge = format!(" {selected_ord}/{card_counter} ");
    let pb_w = pos_badge.chars().count() as u16;
    if rect.w > gw + pb_w + 5 {
        let px = rect.x + rect.w - 2 - pb_w;
        canvas.put_str(
            px,
            rect.y,
            pb_w,
            &pos_badge,
            Style::new(palette::FG_MUTED, palette::BG_COLUMN),
        );
    }

    let total_vlines = vlines.len();
    let (span_start, span_end) = selected_span.unwrap_or((0, 0));
    let scroll_y = state.scrolled_offset(span_start, span_end, list_h, total_vlines);

    for (offset, vline) in vlines.iter().skip(scroll_y).take(list_h).enumerate() {
        let y = list_top + offset as u16;
        match vline {
            SidebarVLine::SectionHeader { title, fg } => {
                canvas.put_str(
                    rect.x + 2,
                    y,
                    rect.w.saturating_sub(4),
                    title,
                    Style::new(*fg, palette::BG_COLUMN).bold(),
                );
            }
            SidebarVLine::CardTop {
                idx,
                item,
                child_info,
            } => render_sidebar_card_top(state, rect, y, *idx, item, *child_info, canvas),
            SidebarVLine::CardBottom {
                idx,
                item,
                child_info,
            } => render_sidebar_card_bottom(state, rect, y, *idx, item, *child_info, canvas),
            SidebarVLine::Worker { worker, is_last } => {
                render_sidebar_worker(state, rect, y, worker, *is_last, canvas);
            }
        }
    }

    render_sidebar_scrollbar(
        rect,
        list_top,
        list_bottom,
        list_h,
        scroll_y,
        total_vlines,
        canvas,
    );

    if show_mini_insp {
        if let Some(worker) = state
            .selected_worker
            .as_deref()
            .and_then(|id| state.snapshot.workers.iter().find(|worker| worker.id == id))
        {
            render_sidebar_worker_inspector(rect, list_bottom, worker, canvas);
        } else if let Some(item) = state.selected_item() {
            render_sidebar_mini_inspector(state, rect, list_bottom, item, canvas);
        }
    }
}

fn render_sidebar_card_top(
    state: &AppState,
    rect: Rect,
    y: u16,
    idx: usize,
    item: &FleetItem,
    child_info: Option<(&Task, bool)>,
    canvas: &mut Canvas,
) {
    let selected = state.selected_index == idx;
    let hovered = state.hover_pos.is_some_and(|(hx, hy)| {
        (hy == y || hy == y + 1) && hx > rect.x && hx + 1 < rect.x + rect.w
    });
    let (dragging, drop_target) = state.drag_marks(idx, hovered);
    let bg = if drop_target {
        palette::WORKING_BG
    } else if dragging || selected {
        palette::BG_CARD_SELECTED
    } else if hovered {
        palette::BG_CARD_HOVER
    } else {
        palette::BG_CARD
    };
    let row_rect = Rect::new(rect.x + 1, y, rect.w.saturating_sub(2), 1);
    canvas.fill_rect(row_rect, bg);
    canvas.register_hit(row_rect, HitTarget::SelectCard(idx));

    let (act_fg, _) = activity_colors(item.activity);
    let bar_fg = if drop_target {
        palette::WORKING_FG
    } else if dragging {
        palette::WAITING_FG
    } else if selected {
        palette::BORDER_SELECTED
    } else if child_info.is_some() {
        palette::BRANCH_FG
    } else {
        act_fg
    };
    canvas.set(
        rect.x + 1,
        y,
        if drop_target { '▸' } else { '▎' },
        Style::new(bar_fg, bg).bold(),
    );

    let mut lx = rect.x + 3;
    if let Some((task, is_last)) = child_info {
        let branch = if is_last {
            "└─ ↳ "
        } else {
            "├─ ↳ "
        };
        let bw = canvas.put_str(lx, y, 6, branch, Style::new(palette::BRANCH_FG, bg).bold());
        lx = lx.saturating_add(bw);
        let role_ag = format!(
            "{}·{} R{}",
            task.role.short_badge(),
            item.agent_label(),
            task.round
        );
        let (ag_fg, _) = agent_colors(item.agent);
        let rw = canvas.put_str(lx, y, 16, &role_ag, Style::new(ag_fg, bg).bold());
        lx = lx.saturating_add(rw + 1);
    } else {
        let icon = item.activity.icon(state.tick);
        canvas.set(lx, y, icon, Style::new(act_fg, bg).bold());
        lx += 2;

        let (ag_fg, _) = agent_colors(item.agent);
        let ag_w = canvas.put_str(lx, y, 9, item.agent_label(), Style::new(ag_fg, bg).bold());
        lx = lx.saturating_add(ag_w + 1);
    }

    let in_right = state.is_in_right_pane(item);
    let focus_btn = if item.is_hidden {
        " ◌ HIDDEN ".to_owned()
    } else if in_right {
        " ◉ RIGHT ".to_owned()
    } else {
        format!(" {} ", item.surface_badge())
    };
    let fb_w = focus_btn.chars().count() as u16;
    let max_proj_x = (rect.x + rect.w - 1).saturating_sub(fb_w + 1);
    if lx < max_proj_x && child_info.is_none() {
        let parent_tasks = state.parent_tasks_for(&item.terminal_key);
        let title_str = if parent_tasks.is_empty() {
            item.project.clone()
        } else {
            format!("{} ⑂{}", item.project, parent_tasks.len())
        };
        canvas.put_str(
            lx,
            y,
            max_proj_x - lx,
            &title_str,
            Style::new(palette::FG_BRIGHT, bg).bold(),
        );
    }
    if rect.w > fb_w + 6 {
        let fx = rect.x + rect.w - 1 - fb_w;
        let (fb_fg, fb_bg) = if item.is_hidden {
            (palette::WAITING_FG, palette::WAITING_BG)
        } else if in_right {
            (palette::WORKING_FG, palette::WORKING_BG)
        } else if selected {
            (palette::FG_BRIGHT, palette::BG_BRAND)
        } else {
            (palette::FG_BRIGHT, palette::BG_PILL)
        };
        canvas.put_str(fx, y, fb_w, &focus_btn, Style::new(fb_fg, fb_bg).bold());
    }
}

fn render_sidebar_card_bottom(
    state: &AppState,
    rect: Rect,
    y: u16,
    idx: usize,
    item: &FleetItem,
    child_info: Option<(&Task, bool)>,
    canvas: &mut Canvas,
) {
    let selected = state.selected_index == idx;
    let hovered = state.hover_pos.is_some_and(|(hx, hy)| {
        (hy == y || hy + 1 == y) && hx > rect.x && hx + 1 < rect.x + rect.w
    });
    let bg = if selected {
        palette::BG_CARD_SELECTED
    } else if hovered {
        palette::BG_CARD_HOVER
    } else {
        palette::BG_CARD
    };
    let row_rect = Rect::new(rect.x + 1, y, rect.w.saturating_sub(2), 1);
    canvas.fill_rect(row_rect, bg);
    canvas.register_hit(row_rect, HitTarget::SelectCard(idx));

    let (act_fg, _) = activity_colors(item.activity);
    let bar_fg = if selected {
        palette::BORDER_SELECTED
    } else if child_info.is_some() {
        palette::BRANCH_FG
    } else {
        act_fg
    };
    canvas.set(rect.x + 1, y, '▎', Style::new(bar_fg, bg).bold());

    if let Some((task, is_last)) = child_info {
        let prefix = if is_last { "     " } else { "│    " };
        let pw = canvas.put_str(rect.x + 3, y, 5, prefix, Style::new(palette::BRANCH_FG, bg));
        let summary = task
            .last_message
            .as_ref()
            .map(|m| m.body.as_str())
            .unwrap_or(&task.goal);
        let status_fg = match task.status {
            TaskStatus::Approved | TaskStatus::Done => palette::WORKING_FG,
            TaskStatus::ChangesRequested => palette::ATTENTION_FG,
            TaskStatus::WaitingParent => palette::WAITING_FG,
            TaskStatus::WaitingChild => palette::SHELL_FG,
        };
        let line = format!("{} · {}", task.status.badge(), summary);
        canvas.put_str(
            rect.x + 3 + pw,
            y,
            rect.w.saturating_sub(5 + pw),
            &line,
            Style::new(status_fg, bg),
        );
    } else {
        let mut l2 = String::new();
        if let Some(git) = &item.git {
            l2.push_str(&format!("⎇ {} · ", git.branch));
        }
        l2.push_str(&item.status_text);
        canvas.put_str(
            rect.x + 3,
            y,
            rect.w.saturating_sub(5),
            &l2,
            Style::new(palette::FG_SECONDARY, bg),
        );
    }
}

fn render_sidebar_worker(
    state: &AppState,
    rect: Rect,
    y: u16,
    worker: &Subagent,
    is_last: bool,
    canvas: &mut Canvas,
) {
    let selected = state.selected_worker.as_deref() == Some(worker.id.as_str());
    let hovered = state
        .hover_pos
        .is_some_and(|(hx, hy)| hy == y && hx > rect.x && hx + 1 < rect.x + rect.w);
    let bg = if selected {
        palette::BG_CARD_SELECTED
    } else if hovered {
        palette::BG_CARD_HOVER
    } else {
        palette::BG_CARD
    };
    let row_rect = Rect::new(rect.x + 1, y, rect.w.saturating_sub(2), 1);
    canvas.fill_rect(row_rect, bg);
    canvas.register_hit(row_rect, HitTarget::SelectWorker(worker.id.clone()));

    let bar_fg = if worker.waiting {
        palette::WAITING_FG
    } else if selected {
        palette::BORDER_SELECTED
    } else {
        palette::BRANCH_FG
    };
    canvas.set(rect.x + 1, y, '▎', Style::new(bar_fg, bg).bold());
    let branch = if is_last { "└─ " } else { "├─ " };
    let mut lx = rect.x + 3;
    let bw = canvas.put_str(lx, y, 3, branch, Style::new(palette::BRANCH_FG, bg).bold());
    lx = lx.saturating_add(bw);
    let name_w = canvas.put_str(
        lx,
        y,
        16,
        &worker.name,
        Style::new(palette::FG_BRIGHT, bg).bold(),
    );
    lx = lx.saturating_add(name_w + 1);
    let detail_fg = if worker.waiting {
        palette::WAITING_FG
    } else {
        palette::FG_SECONDARY
    };
    canvas.put_str(
        lx,
        y,
        (rect.x + rect.w).saturating_sub(lx + 1),
        &worker.summary(),
        Style::new(detail_fg, bg),
    );
}

fn render_sidebar_worker_inspector(rect: Rect, iy: u16, worker: &Subagent, canvas: &mut Canvas) {
    let bstyle = Style::new(palette::BORDER_SUBTLE, palette::BG_INSPECTOR);
    canvas.fill_rect(
        Rect::new(rect.x + 1, iy, rect.w.saturating_sub(2), 3),
        palette::BG_INSPECTOR,
    );
    for x in (rect.x + 1)..(rect.x + rect.w - 1) {
        canvas.set(x, iy, '─', bstyle);
    }
    canvas.set(rect.x, iy, '├', bstyle);
    canvas.set(rect.x + rect.w - 1, iy, '┤', bstyle);
    let title = format!(" {} · {} ", worker.name, worker.summary());
    canvas.put_str(
        rect.x + 2,
        iy,
        rect.w.saturating_sub(4),
        &title,
        Style::new(palette::BRANCH_FG, palette::BG_INSPECTOR).bold(),
    );
    let line = worker
        .last_line
        .as_deref()
        .unwrap_or("No recent line from acpee");
    canvas.put_str(
        rect.x + 2,
        iy + 1,
        rect.w.saturating_sub(4),
        line,
        Style::new(palette::FG_PRIMARY, palette::BG_INSPECTOR),
    );
    canvas.put_str(
        rect.x + 2,
        iy + 2,
        rect.w.saturating_sub(4),
        "Answer this subagent in the coordinator terminal",
        Style::new(palette::FG_SECONDARY, palette::BG_INSPECTOR),
    );
}

fn render_sidebar_scrollbar(
    rect: Rect,
    list_top: u16,
    list_bottom: u16,
    list_h: usize,
    scroll_y: usize,
    total_vlines: usize,
    canvas: &mut Canvas,
) {
    if total_vlines <= list_h || list_h < 2 {
        return;
    }
    let thumb_h = ((list_h * list_h) / total_vlines).max(1);
    let thumb_top = (scroll_y * list_h.saturating_sub(thumb_h))
        .checked_div(total_vlines.saturating_sub(list_h))
        .unwrap_or(0);
    for sy in 0..thumb_h {
        let ry = list_top + (thumb_top + sy) as u16;
        if ry < list_bottom {
            canvas.set(
                rect.x + rect.w - 1,
                ry,
                '┃',
                Style::new(palette::ACCENT_BRAND, palette::BG_COLUMN).bold(),
            );
        }
    }
}

fn render_sidebar_mini_inspector(
    state: &AppState,
    rect: Rect,
    iy: u16,
    item: &FleetItem,
    canvas: &mut Canvas,
) {
    let bstyle = Style::new(palette::BORDER_SUBTLE, palette::BG_INSPECTOR);
    canvas.fill_rect(
        Rect::new(rect.x + 1, iy, rect.w.saturating_sub(2), 3),
        palette::BG_INSPECTOR,
    );
    for x in (rect.x + 1)..(rect.x + rect.w - 1) {
        canvas.set(x, iy, '─', bstyle);
    }
    canvas.set(rect.x, iy, '├', bstyle);
    canvas.set(rect.x + rect.w - 1, iy, '┤', bstyle);
    if let Some(task) = state.child_task_for(&item.terminal_key).or_else(|| {
        state
            .parent_tasks_for(&item.terminal_key)
            .into_iter()
            .next()
    }) {
        let parent_lbl = task
            .parent_agent
            .map(|a| a.name().to_ascii_uppercase())
            .unwrap_or_else(|| "PARENT".into());
        let child_lbl = task.child_agent.name().to_ascii_uppercase();
        let title = format!(
            " ⑂ {} ⇄ {} ({}·R{}) ",
            parent_lbl,
            child_lbl,
            task.role.short_badge(),
            task.round
        );
        canvas.put_str(
            rect.x + 2,
            iy,
            rect.w.saturating_sub(4),
            &title,
            Style::new(palette::BRANCH_FG, palette::BG_INSPECTOR).bold(),
        );
        canvas.put_str(
            rect.x + 2,
            iy + 1,
            rect.w.saturating_sub(4),
            &format!("{} · {}", task.task_id, task.status.badge()),
            Style::new(palette::FG_BRIGHT, palette::BG_INSPECTOR),
        );
        let msg = task
            .last_message
            .as_ref()
            .map(|m| m.body.as_str())
            .unwrap_or(&task.goal);
        canvas.put_str(
            rect.x + 2,
            iy + 2,
            rect.w.saturating_sub(4),
            &format!("💬 {msg}"),
            Style::new(palette::FG_SECONDARY, palette::BG_INSPECTOR),
        );
    } else {
        let title = format!(" {} · {} ", item.agent_label(), item.surface_badge());
        canvas.put_str(
            rect.x + 2,
            iy,
            rect.w.saturating_sub(4),
            &title,
            Style::new(palette::FG_BRIGHT, palette::BG_INSPECTOR).bold(),
        );
        canvas.put_str(
            rect.x + 2,
            iy + 1,
            rect.w.saturating_sub(4),
            &format!("{}", item.cwd.display()),
            Style::new(palette::FG_PRIMARY, palette::BG_INSPECTOR),
        );
        let sid = item.short_session_id();
        let l3 = format!("ID: {sid} · {}", item.status_text);
        canvas.put_str(
            rect.x + 2,
            iy + 2,
            rect.w.saturating_sub(4),
            &l3,
            Style::new(palette::FG_SECONDARY, palette::BG_INSPECTOR),
        );
    }
}
