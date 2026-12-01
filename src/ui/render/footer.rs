use std::time::Duration;

use super::super::canvas::{Canvas, Rect, Style, palette};
use super::super::state::{AppState, ViewMode};

pub(super) fn render_footer(state: &AppState, view: ViewMode, y: u16, canvas: &mut Canvas) {
    let w = canvas.width;
    canvas.fill_rect(Rect::new(0, y, w, 1), palette::BG_HEADER);

    if let Some((msg, is_error, at)) = &state.toast
        && at.elapsed() < Duration::from_secs(5)
    {
        let fg = if *is_error {
            palette::ATTENTION_FG
        } else {
            palette::WORKING_FG
        };
        let prefix = if *is_error { " ▲ " } else { " ✓ " };
        canvas.put_str(
            1,
            y,
            w.saturating_sub(2),
            &format!("{prefix}{msg}"),
            Style::new(fg, palette::BG_HEADER).bold(),
        );
        return;
    }

    let hint = if state.drag_active {
        " Drop on a pane to swap. Both agents keep running. Release elsewhere to cancel. "
    } else {
        match view {
            ViewMode::Sidebar => {
                " click selects  right-click a coordinator for a screen  drag swaps coordinators  n:new  q:quit "
            }
            ViewMode::Board => {
                " Drag to swap panes  right-click: add to a screen, hide, or close  1×1–3×3 or m  n:spawn  q:quit "
            }
            ViewMode::Fleet => {
                " Right-click a row to add it to a screen  drag or J/K: swap  2×2/3×3 or m  n:spawn  q:quit "
            }
        }
    };
    canvas.put_str(
        1,
        y,
        w.saturating_sub(2),
        hint,
        Style::new(palette::FG_SECONDARY, palette::BG_HEADER),
    );
}
