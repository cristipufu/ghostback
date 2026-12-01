use crate::macos::SIDEBAR_PANE_TITLE;

use super::super::canvas::{Canvas, HitTarget, Rect, Rgb, Style, activity_colors, palette};
use super::super::snapshot::Activity;
use super::super::state::{AppState, GridLayout, Modal};

pub(super) fn render_header(state: &AppState, canvas: &mut Canvas) {
    let w = canvas.width;
    canvas.fill_rect(Rect::new(0, 0, w, 1), palette::BG_HEADER);
    canvas.fill_rect(Rect::new(0, 1, w, 1), palette::BG_TOOLBAR);

    // Row 0: Brand + Status summary pills + Watcher telemetry
    let mut x = 1u16;
    let brand = if w < 52 {
        SIDEBAR_PANE_TITLE
    } else {
        "◈ GRAVEYARD"
    };
    let used = canvas.draw_pill(
        x,
        0,
        w.saturating_sub(x),
        brand,
        Style::new(palette::FG_BRIGHT, palette::BG_BRAND).bold(),
    );
    x = x.saturating_add(used + 1);

    let pills = [
        (
            Activity::Working,
            format!(
                "{} {}",
                Activity::Working.icon(state.tick),
                state.snapshot.working_count
            ),
            format!(
                "{} {} Working",
                Activity::Working.icon(state.tick),
                state.snapshot.working_count
            ),
        ),
        (
            Activity::Waiting,
            format!("◆ {}", state.snapshot.waiting_count),
            format!("◆ {} Waiting", state.snapshot.waiting_count),
        ),
        (
            Activity::Attention,
            format!("▲ {}", state.snapshot.attention_count),
            format!("▲ {} Attention", state.snapshot.attention_count),
        ),
        (
            Activity::Shell,
            format!("○ {}", state.snapshot.shell_count),
            format!("○ {} Shells", state.snapshot.shell_count),
        ),
    ];

    for (act, compact, full) in pills {
        if x.saturating_add(6) >= w {
            break;
        }
        let label = if w < 78 { &compact } else { &full };
        let (fg, mut bg) = activity_colors(act);
        let active_filter = state.status_filter == Some(act);
        if active_filter {
            bg = palette::BG_CARD_SELECTED;
        }
        let pw = canvas.draw_pill(
            x,
            0,
            w.saturating_sub(x),
            label,
            Style::new(fg, bg).with_bold(active_filter),
        );
        let next_filter = if active_filter { None } else { Some(act) };
        canvas.register_hit(Rect::new(x, 0, pw, 1), HitTarget::FilterStatus(next_filter));
        x = x.saturating_add(pw + 1);
    }

    if state.snapshot.saved_count > 0 && x.saturating_add(8) < w {
        let saved_label = if w < 78 {
            format!("◇ {}", state.snapshot.saved_count)
        } else if state.show_saved {
            format!("◇ {} Saved:ON (s)", state.snapshot.saved_count)
        } else {
            format!("◇ {} Saved (s)", state.snapshot.saved_count)
        };
        let (fg, bg) = if state.show_saved {
            (palette::FG_BRIGHT, palette::BG_CARD_SELECTED)
        } else {
            (palette::SAVED_FG, palette::SAVED_BG)
        };
        let pw = canvas.draw_pill(
            x,
            0,
            w.saturating_sub(x),
            &saved_label,
            Style::new(fg, bg).with_bold(state.show_saved),
        );
        canvas.register_hit(Rect::new(x, 0, pw, 1), HitTarget::ToggleShowSaved);
        x = x.saturating_add(pw + 1);
    }

    // Right side of Row 0: Watcher status + Help button
    if w >= 48 {
        let help_label = " ? Help ";
        let hx = w.saturating_sub(help_label.len() as u16 + 1);
        if hx > x {
            canvas.put_str(
                hx,
                0,
                help_label.len() as u16,
                help_label,
                Style::new(palette::FG_SECONDARY, palette::BG_PILL),
            );
            canvas.register_hit(
                Rect::new(hx, 0, help_label.len() as u16, 1),
                HitTarget::ToggleHelp,
            );
            let watcher_text = if state.snapshot.watcher_alive {
                "● watcher live "
            } else {
                "○ watcher idle "
            };
            let watcher_fg = if state.snapshot.watcher_alive {
                palette::WORKING_FG
            } else {
                palette::FG_MUTED
            };
            let wx = hx.saturating_sub(watcher_text.chars().count() as u16 + 1);
            if wx > x {
                canvas.put_str(
                    wx,
                    0,
                    watcher_text.chars().count() as u16,
                    watcher_text,
                    Style::new(watcher_fg, palette::BG_HEADER),
                );
            }
        }
    }

    // Row 1: grid and actions. Board and Fleet stay compiled, but the live app is the sidebar.
    let mut tx = 1u16;
    if state.modal == Modal::Filter || !state.filter_query.is_empty() {
        let prompt = format!(" / {}█ ", state.filter_query);
        let fw = canvas.put_str(
            tx,
            1,
            w.saturating_sub(tx + 1),
            &prompt,
            Style::new(palette::WAITING_FG, palette::BG_INPUT).bold(),
        );
        canvas.register_hit(Rect::new(tx, 1, fw.max(8), 1), HitTarget::OpenFilterBar);
        return;
    }

    if w >= 96 {
        tx = render_grid_pills(state, canvas, tx, w);
    }

    let actions: &[(&str, HitTarget, Rgb)] = if w < 64 {
        &[
            ("+New", HitTarget::OpenSpawnModal, palette::WORKING_FG),
            ("⚡Next", HitTarget::JumpNextWaiting, palette::WAITING_FG),
            ("/Find", HitTarget::OpenFilterBar, palette::FG_SECONDARY),
        ]
    } else {
        &[
            (
                "⚡ u:Next Waiting",
                HitTarget::JumpNextWaiting,
                palette::WAITING_FG,
            ),
            ("+ n:New", HitTarget::OpenSpawnModal, palette::WORKING_FG),
            (
                "✎ t:Title",
                HitTarget::OpenTitleModal,
                palette::FG_SECONDARY,
            ),
            (
                "↻ r:Retry",
                HitTarget::TriggerRetrySelected,
                palette::ATTENTION_FG,
            ),
            ("◧ d:Dock", HitTarget::TriggerDockSidebar, palette::SHELL_FG),
            (
                if state.agents_only {
                    "a:Agents Only"
                } else {
                    "a:All Panes"
                },
                HitTarget::ToggleAgentsOnly,
                palette::BRANCH_FG,
            ),
            ("/ Filter", HitTarget::OpenFilterBar, palette::FG_SECONDARY),
        ]
    };

    for (label, target, fg) in actions {
        if tx.saturating_add(label.chars().count() as u16 + 3) >= w {
            break;
        }
        let aw = canvas.draw_pill(
            tx,
            1,
            w.saturating_sub(tx),
            label,
            Style::new(*fg, palette::BG_PILL),
        );
        canvas.register_hit(Rect::new(tx, 1, aw, 1), target.clone());
        tx = tx.saturating_add(aw + 1);
    }
}

fn render_grid_pills(state: &AppState, canvas: &mut Canvas, mut tx: u16, w: u16) -> u16 {
    for layout in GridLayout::ALL {
        let label = layout.short_label();
        if tx.saturating_add(label.len() as u16 + 3) >= w {
            break;
        }
        let active = state.grid_layout == layout;
        let (fg, bg) = if active {
            (palette::FG_BRIGHT, palette::ACCENT_BRAND)
        } else {
            (palette::FG_SECONDARY, palette::BG_PILL)
        };
        let pw = canvas.draw_pill(
            tx,
            1,
            w.saturating_sub(tx),
            label,
            Style::new(fg, bg).with_bold(active),
        );
        canvas.register_hit(Rect::new(tx, 1, pw, 1), HitTarget::ApplyGrid(layout));
        tx = tx.saturating_add(pw + 1);
    }
    tx
}
