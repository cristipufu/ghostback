mod board;
mod fleet;
mod footer;
mod header;
mod inspector;
mod sidebar;

use super::canvas::{Canvas, Rect, Style, palette};
use super::modals::render_active_modal;
use super::state::{AppState, ViewMode};

pub fn render_app(state: &AppState, canvas: &mut Canvas) {
    canvas.fill_rect(
        Rect::new(0, 0, canvas.width, canvas.height),
        palette::BG_CANVAS,
    );
    if canvas.width < 24 || canvas.height < 8 {
        canvas.put_str(
            1,
            1,
            canvas.width.saturating_sub(2),
            "Resize Ghostty pane (min 24x8)",
            Style::new(palette::FG_PRIMARY, palette::BG_CANVAS).bold(),
        );
        return;
    }

    let view = state.effective_view(canvas.width);
    header::render_header(state, canvas);

    let body_top = 2u16;
    let footer_h = 1u16;
    let body_h = canvas.height.saturating_sub(body_top + footer_h);
    let body_rect = Rect::new(0, body_top, canvas.width, body_h);

    match view {
        ViewMode::Board => board::render_board_view(state, body_rect, canvas),
        ViewMode::Fleet => fleet::render_fleet_view(state, body_rect, canvas),
        ViewMode::Sidebar => sidebar::render_sidebar_view(state, body_rect, canvas),
    }

    footer::render_footer(state, view, canvas.height.saturating_sub(1), canvas);
    render_active_modal(state, canvas);
}
