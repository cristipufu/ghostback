use super::super::canvas::{
    Canvas, HitTarget, Rect, Style, activity_colors, agent_colors, palette,
};
use super::super::state::AppState;

pub(super) fn render_fleet_view(state: &AppState, rect: Rect, canvas: &mut Canvas) {
    let inspector_h = if rect.h >= 14 { 6u16 } else { 0u16 };
    let table_h = rect.h.saturating_sub(inspector_h);
    let table_rect = Rect::new(rect.x, rect.y, rect.w, table_h);
    canvas.draw_box(
        table_rect,
        palette::BORDER_SUBTLE,
        palette::BG_COLUMN,
        true,
        None,
    );

    let w = rect.w.saturating_sub(4);
    let x0 = rect.x + 2;
    let header_style = Style::new(palette::FG_MUTED, palette::BG_COLUMN).bold();
    canvas.put_str(
        x0,
        rect.y + 1,
        w,
        "STATE        AGENT      PROJECT          BRANCH           SURFACE     CONVERSATION ID    ACTIVITY / DIAGNOSTIC",
        header_style,
    );

    let visible = state.visible_items();
    let rows_avail = usize::from(table_h.saturating_sub(3)).max(1);
    let selected_pos = visible
        .iter()
        .position(|(idx, _)| *idx == state.selected_index)
        .unwrap_or(0);
    let scroll = state.scrolled_offset(selected_pos, selected_pos + 1, rows_avail, visible.len());

    for (row_i, (idx, item)) in visible
        .into_iter()
        .skip(scroll)
        .take(rows_avail)
        .enumerate()
    {
        let y = rect.y + 2 + row_i as u16;
        let selected = state.selected_index == idx;
        let hovered = state
            .hover_pos
            .is_some_and(|(hx, hy)| hy == y && hx > rect.x && hx + 1 < rect.x + rect.w);
        let (dragging, drop_target) = state.drag_marks(idx, hovered);
        let row_bg = if drop_target {
            palette::WORKING_BG
        } else if dragging || selected {
            palette::BG_CARD_SELECTED
        } else if hovered {
            palette::BG_CARD_HOVER
        } else {
            palette::BG_COLUMN
        };
        let row_rect = Rect::new(rect.x + 1, y, rect.w.saturating_sub(2), 1);
        canvas.fill_rect(row_rect, row_bg);
        canvas.register_hit(row_rect, HitTarget::SelectCard(idx));

        let (act_fg, _) = activity_colors(item.activity);
        if selected {
            canvas.set(
                rect.x + 1,
                y,
                '▎',
                Style::new(palette::BORDER_SELECTED, row_bg).bold(),
            );
        }
        let state_str = format!(
            "{} {:<9}",
            item.activity.icon(state.tick),
            item.activity.label()
        );
        canvas.put_str(x0, y, 12, &state_str, Style::new(act_fg, row_bg).bold());

        let (ag_fg, _) = agent_colors(item.agent);
        canvas.put_str(
            x0 + 13,
            y,
            10,
            item.agent_label(),
            Style::new(ag_fg, row_bg).bold(),
        );
        canvas.put_str(
            x0 + 24,
            y,
            16,
            &item.project,
            Style::new(palette::FG_BRIGHT, row_bg).bold(),
        );
        let branch = item
            .git
            .as_ref()
            .map(|g| format!("⎇ {}", g.branch))
            .unwrap_or_else(|| "—".into());
        canvas.put_str(
            x0 + 41,
            y,
            16,
            &branch,
            Style::new(palette::BRANCH_FG, row_bg),
        );
        canvas.put_str(
            x0 + 58,
            y,
            11,
            &item.surface_badge(),
            Style::new(palette::FG_SECONDARY, row_bg),
        );
        canvas.put_str(
            x0 + 70,
            y,
            18,
            &item.short_session_id(),
            Style::new(palette::FG_SECONDARY, row_bg),
        );
        let rem = (rect.x + rect.w - 1).saturating_sub(x0 + 89);
        if rem > 0 {
            let fleet_status = if let Some(ctask) = state.child_task_for(&item.terminal_key) {
                format!(
                    "[↳ {}·R{}] {}",
                    ctask.role.short_badge(),
                    ctask.round,
                    item.status_text
                )
            } else {
                let pcount = state.parent_tasks_for(&item.terminal_key).len();
                if pcount > 0 {
                    format!("[⑂{pcount}] {}", item.status_text)
                } else {
                    item.status_text.clone()
                }
            };
            canvas.put_str(
                x0 + 89,
                y,
                rem,
                &fleet_status,
                Style::new(palette::FG_PRIMARY, row_bg),
            );
        }
    }

    if inspector_h > 0 {
        let insp_rect = Rect::new(rect.x, rect.y + table_h, rect.w, inspector_h);
        super::inspector::render_inspector(state, insp_rect, canvas);
    }
}
