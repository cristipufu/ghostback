use super::super::canvas::{
    Canvas, HitTarget, Rect, Rgb, Style, activity_colors, agent_colors, palette,
};
use super::super::snapshot::{Activity, FleetItem};
use super::super::state::AppState;

pub(super) fn render_board_view(state: &AppState, rect: Rect, canvas: &mut Canvas) {
    let inspector_h = if rect.h >= 16 { 6u16 } else { 0u16 };
    let board_h = rect.h.saturating_sub(inspector_h);
    let col_count = if rect.w >= 104 {
        4u16
    } else if rect.w >= 72 {
        3u16
    } else {
        2u16
    };
    let gap = 1u16;
    let total_gaps = gap * (col_count.saturating_sub(1));
    let col_w = rect.w.saturating_sub(total_gaps) / col_count;

    let columns: [(&str, &str, Activity, Rgb); 4] = [
        (
            "● WORKING",
            "● WORKING",
            Activity::Working,
            palette::WORKING_FG,
        ),
        (
            "◆ WAITING FOR INPUT",
            "◆ WAITING",
            Activity::Waiting,
            palette::WAITING_FG,
        ),
        (
            "▲ NEEDS ATTENTION",
            "▲ ATTENTION",
            Activity::Attention,
            palette::ATTENTION_FG,
        ),
        (
            "○ SHELLS & SAVED",
            "○ SHELLS",
            Activity::Shell,
            palette::SHELL_FG,
        ),
    ];

    let visible = state.visible_items();

    for (c, &(full_title, short_title, _, header_fg)) in
        columns.iter().enumerate().take(usize::from(col_count))
    {
        let col_x = rect.x + (c as u16) * (col_w + gap);
        let cur_w = if c + 1 == usize::from(col_count) {
            rect.w.saturating_sub(col_x)
        } else {
            col_w
        };
        let col_rect = Rect::new(col_x, rect.y, cur_w, board_h);
        canvas.draw_box(
            col_rect,
            palette::BORDER_SUBTLE,
            palette::BG_COLUMN,
            true,
            None,
        );

        let col_items: Vec<(usize, &FleetItem)> = visible
            .iter()
            .copied()
            .filter(|(_, item)| {
                let target_col = item.activity.column_index().min(usize::from(col_count) - 1);
                target_col == c
            })
            .collect();

        let title = if col_count < 4 && c + 1 == usize::from(col_count) {
            "▲ ATTN & SHELLS"
        } else if cur_w < 26 {
            short_title
        } else {
            full_title
        };
        let header_text = format!(" {} ({}) ", title, col_items.len());
        canvas.put_str(
            col_x + 2,
            rect.y,
            cur_w.saturating_sub(4),
            &header_text,
            Style::new(header_fg, palette::BG_COLUMN).bold(),
        );

        let inner_y = rect.y + 1;
        let inner_h = board_h.saturating_sub(2);
        let card_h = 5u16;
        let max_cards = usize::from(inner_h / card_h).max(1);

        if col_items.is_empty() {
            if inner_h >= 3 {
                let empty_label = if cur_w < 29 {
                    "Empty lane"
                } else {
                    "No terminals in this lane"
                };
                canvas.put_str(
                    col_x + 2,
                    inner_y + 1,
                    cur_w.saturating_sub(4),
                    empty_label,
                    Style::new(palette::FG_MUTED, palette::BG_COLUMN).dim(),
                );
            }
            continue;
        }

        let selected_pos = col_items
            .iter()
            .position(|(idx, _)| *idx == state.selected_index)
            .unwrap_or(0);
        let scroll_offset =
            state.scrolled_offset(selected_pos, selected_pos + 1, max_cards, col_items.len());

        for (slot, (item_idx, item)) in col_items
            .iter()
            .skip(scroll_offset)
            .take(max_cards)
            .enumerate()
        {
            let cy = inner_y + (slot as u16) * card_h;
            if cy + card_h > rect.y + board_h {
                break;
            }
            let card_rect = Rect::new(col_x + 1, cy, cur_w.saturating_sub(2), card_h);
            render_board_card(state, *item_idx, item, card_rect, canvas);
        }
    }

    if inspector_h > 0 {
        let insp_rect = Rect::new(rect.x, rect.y + board_h, rect.w, inspector_h);
        super::inspector::render_inspector(state, insp_rect, canvas);
    }
}

fn render_board_card(
    state: &AppState,
    idx: usize,
    item: &FleetItem,
    rect: Rect,
    canvas: &mut Canvas,
) {
    let selected = state.selected_index == idx;
    let hovered = state
        .hover_pos
        .is_some_and(|(hx, hy)| rect.contains(hx, hy));
    let (dragging, drop_target) = state.drag_marks(idx, hovered);
    let (act_fg, _) = activity_colors(item.activity);
    let (bg, border_fg) = if drop_target {
        (palette::WORKING_BG, palette::WORKING_FG)
    } else if dragging {
        (palette::BG_CARD_SELECTED, palette::WAITING_FG)
    } else if selected {
        (palette::BG_CARD_SELECTED, palette::BORDER_SELECTED)
    } else if hovered {
        (palette::BG_CARD_HOVER, palette::BORDER_HOVER)
    } else {
        (palette::BG_CARD, palette::BORDER_SUBTLE)
    };

    canvas.draw_box(rect, border_fg, bg, true, Some(act_fg));
    canvas.register_hit(rect, HitTarget::SelectCard(idx));

    let inner_x = rect.x + 2;
    let inner_w = rect.w.saturating_sub(3);
    if inner_w < 6 {
        return;
    }

    // Top border badge: Surface location (`W1·T2`) + focused indicator
    let surf = if drop_target {
        " DROP ".to_owned()
    } else if item.focused_in_ghostty {
        format!(" ★ {} ", item.surface_badge())
    } else {
        format!(" {} ", item.surface_badge())
    };
    let surf_w = surf.chars().count() as u16;
    if rect.w > surf_w + 4 {
        let sx = rect.x + rect.w - surf_w - 2;
        let sfg = if item.focused_in_ghostty {
            palette::WAITING_FG
        } else {
            palette::FG_SECONDARY
        };
        canvas.put_str(sx, rect.y, surf_w, &surf, Style::new(sfg, bg).bold());
    }

    // Row 1 inside card: Agent pill + optional task badge + Project Name
    let (ag_fg, ag_bg) = agent_colors(item.agent);
    let pw = canvas.draw_pill(
        inner_x,
        rect.y + 1,
        inner_w,
        item.agent_label(),
        Style::new(ag_fg, ag_bg).bold(),
    );
    let mut proj_x = inner_x.saturating_add(pw + 1);
    if let Some(ctask) = state.child_task_for(&item.terminal_key) {
        let badge = format!("↳{}·R{}", ctask.role.short_badge(), ctask.round);
        let bw = canvas.put_str(
            proj_x,
            rect.y + 1,
            (rect.x + rect.w - 1).saturating_sub(proj_x),
            &badge,
            Style::new(palette::BRANCH_FG, bg).bold(),
        );
        proj_x = proj_x.saturating_add(bw + 1);
    } else {
        let pcount = state.parent_tasks_for(&item.terminal_key).len();
        if pcount > 0 {
            let badge = format!("⑂{pcount}");
            let bw = canvas.put_str(
                proj_x,
                rect.y + 1,
                (rect.x + rect.w - 1).saturating_sub(proj_x),
                &badge,
                Style::new(palette::WORKING_FG, bg).bold(),
            );
            proj_x = proj_x.saturating_add(bw + 1);
        }
    }
    if proj_x < rect.x + rect.w - 1 {
        canvas.put_str(
            proj_x,
            rect.y + 1,
            (rect.x + rect.w - 1).saturating_sub(proj_x),
            &item.project,
            Style::new(palette::FG_BRIGHT, bg).bold(),
        );
    }

    // Row 2 inside card: Git Branch + Short Conversation ID
    let mut rx = inner_x;
    if let Some(git) = &item.git {
        let branch_txt = if git.is_worktree {
            format!("⎇ {}·wt", git.branch)
        } else {
            format!("⎇ {}", git.branch)
        };
        let bw = canvas.put_str(
            rx,
            rect.y + 2,
            inner_w / 2 + 2,
            &branch_txt,
            Style::new(palette::BRANCH_FG, bg),
        );
        rx = rx.saturating_add(bw + 2);
    }
    if rx < rect.x + rect.w - 1 {
        let id_str = item.short_session_id();
        canvas.put_str(
            rx,
            rect.y + 2,
            (rect.x + rect.w - 1).saturating_sub(rx),
            &id_str,
            Style::new(palette::FG_SECONDARY, bg),
        );
    }

    // Row 3 inside card: Live Activity / Status / Tool
    let icon = item.activity.icon(state.tick);
    let status_line = format!("{icon} {}", item.status_text);
    let status_fg = match item.activity {
        Activity::Working => palette::WORKING_FG,
        Activity::Waiting => palette::WAITING_FG,
        Activity::Attention => palette::ATTENTION_FG,
        Activity::Shell => palette::FG_SECONDARY,
        Activity::Saved => palette::FG_MUTED,
    };
    canvas.put_str(
        inner_x,
        rect.y + 3,
        inner_w,
        &status_line,
        Style::new(status_fg, bg),
    );
}
