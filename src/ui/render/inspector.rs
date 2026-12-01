use super::super::canvas::{Canvas, HitTarget, Rect, Rgb, Style, palette};
use super::super::snapshot::short_key;
use super::super::state::AppState;

pub(super) fn render_inspector(state: &AppState, rect: Rect, canvas: &mut Canvas) {
    canvas.draw_box(
        rect,
        palette::BORDER_SUBTLE,
        palette::BG_INSPECTOR,
        true,
        Some(palette::ACCENT_BRAND),
    );
    let Some(item) = state.selected_item() else {
        let x0 = rect.x + 2;
        let max_w = rect.w.saturating_sub(4);
        canvas.put_str(
            x0,
            rect.y,
            max_w,
            " INSPECTOR · EMPTY FLEET ",
            Style::new(palette::FG_BRIGHT, palette::BG_INSPECTOR).bold(),
        );
        canvas.put_str(
            x0,
            rect.y + 1,
            max_w,
            "No Graveyard sessions match the current view.",
            Style::new(palette::FG_PRIMARY, palette::BG_INSPECTOR),
        );
        if let Some(err) = &state.snapshot.ghostty_error {
            canvas.put_str(
                x0,
                rect.y + 2,
                max_w,
                &format!("Ghostty inventory note: {err}"),
                Style::new(palette::WAITING_FG, palette::BG_INSPECTOR),
            );
        }
        canvas.put_str(
            x0,
            rect.y + 3,
            max_w,
            "Tip: Press Shift+D (or run `graveyard --demo`) to preview an 8-agent fleet, or press `n` to spawn.",
            Style::new(palette::FG_SECONDARY, palette::BG_INSPECTOR),
        );
        return;
    };

    let x0 = rect.x + 2;
    let max_w = rect.w.saturating_sub(4);

    // Header on box top border
    let header = format!(
        " INSPECTOR · {} · {} ({}) ",
        item.agent_label(),
        item.project,
        item.surface_badge()
    );
    canvas.put_str(
        x0,
        rect.y,
        max_w,
        &header,
        Style::new(palette::FG_BRIGHT, palette::BG_INSPECTOR).bold(),
    );

    // Row 1: Path + Branch + Status
    let branch_info = item
        .git
        .as_ref()
        .map(|g| {
            if g.is_worktree {
                format!("  ⎇ {} (worktree)", g.branch)
            } else {
                format!("  ⎇ {}", g.branch)
            }
        })
        .unwrap_or_default();
    let row1 = format!(
        "Path: {}{}   Status: {}",
        item.cwd.display(),
        branch_info,
        item.status_text
    );
    canvas.put_str(
        x0,
        rect.y + 1,
        max_w,
        &row1,
        Style::new(palette::FG_PRIMARY, palette::BG_INSPECTOR),
    );

    // Row 2: Exact IDs & TTY/PID
    let sid = item.session_id.as_deref().unwrap_or("(unbound shell)");
    let pid_str = item
        .pid
        .map(|p| p.to_string())
        .unwrap_or_else(|| "—".into());
    let tty_str = if item.tty.is_empty() {
        "—"
    } else {
        &item.tty
    };
    let row2 = format!(
        "Conversation: {}   Terminal UUID: {}   TTY: {} (PID {})",
        sid, item.terminal_key, tty_str, pid_str
    );
    canvas.put_str(
        x0,
        rect.y + 2,
        max_w,
        &row2,
        Style::new(palette::FG_SECONDARY, palette::BG_INSPECTOR),
    );

    // Row 3: parent/child task, or the resume command preview
    if let Some(task) = state.child_task_for(&item.terminal_key) {
        let msg = task
            .last_message
            .as_ref()
            .map(|m| m.body.as_str())
            .unwrap_or(task.goal.as_str())
            .lines()
            .next()
            .unwrap_or("");
        let row3 = format!(
            "Task #{}: {} [R{} · {}] Parent: {} ({}) · \"{}\"",
            task.task_id,
            task.role.label(),
            task.round,
            task.status.badge(),
            task.parent_agent
                .map(|a| a.name().to_uppercase())
                .unwrap_or_else(|| "SHELL".into()),
            short_key(&task.parent_terminal_key),
            msg
        );
        canvas.put_str(
            x0,
            rect.y + 3,
            max_w,
            &row3,
            Style::new(palette::BRANCH_FG, palette::BG_INSPECTOR),
        );
    } else {
        let ptasks = state.parent_tasks_for(&item.terminal_key);
        if let Some(first_task) = ptasks.first() {
            let msg = first_task
                .last_message
                .as_ref()
                .map(|m| m.body.as_str())
                .unwrap_or(first_task.goal.as_str())
                .lines()
                .next()
                .unwrap_or("");
            let row3 = format!(
                "Parent of {} child task(s) · Latest #{}: {} ({}) [R{} · {}] · \"{}\"",
                ptasks.len(),
                first_task.task_id,
                first_task.child_agent.name().to_uppercase(),
                first_task.role.label(),
                first_task.round,
                first_task.status.badge(),
                msg
            );
            canvas.put_str(
                x0,
                rect.y + 3,
                max_w,
                &row3,
                Style::new(palette::BRANCH_FG, palette::BG_INSPECTOR),
            );
        } else {
            let cmd_preview = item.resume_command.as_deref().unwrap_or(
                "No saved resume command for this pane (ordinary shell or uncaptured session)",
            );
            canvas.put_str(
                x0,
                rect.y + 3,
                max_w,
                &format!("Command: {cmd_preview}"),
                Style::new(palette::FG_MUTED, palette::BG_INSPECTOR),
            );
        }
    }

    // Row 4: Clickable Inspector Action Bar
    if rect.h >= 6 {
        let mut bx = x0;
        let y = rect.y + 4;
        let buttons: &[(&str, HitTarget, Rgb)] = &[
            (
                "↵ Focus in Ghostty",
                HitTarget::FocusCard(state.selected_index),
                palette::FG_BRIGHT,
            ),
            (
                "◌ Hide (-)",
                HitTarget::HideCard(state.selected_index),
                palette::WAITING_FG,
            ),
            (
                "× Close (x)",
                HitTarget::CloseCard(state.selected_index),
                palette::ATTENTION_FG,
            ),
            ("⊞ Grid (m)", HitTarget::CycleGrid, palette::ACCENT_BRAND),
            (
                "◫ Split Right",
                HitTarget::QuickSplitRight,
                palette::WORKING_FG,
            ),
            (
                "⬒ Split Down",
                HitTarget::QuickSplitDown,
                palette::WORKING_FG,
            ),
            ("+ New Tab", HitTarget::QuickNewTab, palette::SHELL_FG),
            (
                "✎ Rename Title (t)",
                HitTarget::OpenTitleModal,
                palette::WAITING_FG,
            ),
            (
                "↻ Retry (r)",
                HitTarget::TriggerRetrySelected,
                palette::ATTENTION_FG,
            ),
            (
                "⧉ Copy Cmd (c)",
                HitTarget::TriggerCopyCommand,
                palette::BRANCH_FG,
            ),
        ];
        for (label, target, fg) in buttons {
            if bx.saturating_add(label.chars().count() as u16 + 3) >= rect.x + rect.w - 1 {
                break;
            }
            let bg = if matches!(target, HitTarget::FocusCard(_)) {
                palette::BG_BRAND
            } else {
                palette::BG_PILL
            };
            let bw = canvas.draw_pill(
                bx,
                y,
                (rect.x + rect.w - 1).saturating_sub(bx),
                label,
                Style::new(*fg, bg).with_bold(matches!(target, HitTarget::FocusCard(_))),
            );
            canvas.register_hit(Rect::new(bx, y, bw, 1), target.clone());
            bx = bx.saturating_add(bw + 1);
        }
    }
}
