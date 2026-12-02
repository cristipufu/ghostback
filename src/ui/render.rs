//! Drawing the sidebar: a title line, one block per coordinator, and a footer.
//!
//! It is laid out for a narrow pane first. Colour marks status only; everything
//! else uses the terminal's own foreground, bold and dim.

use super::canvas::{Canvas, Color, Hit, Style, text_width, truncate, truncate_start};
use super::model::{Coordinator, Status};
use super::state::{AppState, Loss, Mode, NewForm};
use crate::acpee::Subagent;
use crate::activity;
use crate::handoff;
use crate::sessions::Agent;

const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
const MIN_WIDTH: u16 = 20;
/// What acpee's status gives for a subagent whose profile it does not name.
const UNKNOWN_PROFILE: &str = "agent";
/// And for one whose role it does not name.
const UNKNOWN_ROLE: &str = "worker";
/// The widest role drawn beside a name. acpee's longest is `reviewer`.
const MAX_ROLE: usize = 12;
const MIN_HEIGHT: u16 = 6;
/// Below this width the label at the right of a name goes: a coordinator's
/// agent, a subagent's role.
const LABEL_WIDTH: u16 = 28;
/// acpee's words for a subagent's state.
const IN_TURN: &str = "running_turn";
const SPAWNING: &str = "spawning";
const ASKING: &str = "awaiting_interrupt";

const HELP: [(&str, &str); 12] = [
    ("j k", "move"),
    ("↵", "show: pick its pane"),
    ("1-9", "put in that slot"),
    ("h", "hide the pane"),
    ("a", "hand to another agent"),
    ("x", "close and stop"),
    ("n", "new coordinator"),
    ("m", "grid size"),
    ("u", "next waiting"),
    ("r", "retry or resume"),
    ("/", "filter"),
    ("q", "quit"),
];

fn glyph(status: Status, tick: usize) -> (char, Style) {
    match status {
        Status::Waiting => ('◆', Style::fg(Color::YELLOW).bold()),
        Status::Working => (SPINNER[tick % SPINNER.len()], Style::fg(Color::GREEN)),
        Status::Starting => (SPINNER[tick % SPINNER.len()], Style::DIM),
        Status::Idle => ('·', Style::DIM),
        Status::Failed => ('▲', Style::fg(Color::RED).bold()),
        Status::Exited | Status::Saved => ('○', Style::DIM),
    }
}

/// `12s`, `4m`, `3h`, `2d`.
pub fn age(seconds: i64) -> String {
    let seconds = seconds.max(0);
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3599 => format!("{}m", seconds / 60),
        3600..=86_399 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86_400),
    }
}

/// How long until some age on screen changes its text, in seconds.
pub fn next_age_change(state: &AppState) -> Option<u64> {
    let now = activity::now();
    state
        .snapshot
        .coordinators
        .iter()
        .filter_map(|coordinator| coordinator.since)
        .map(|since| {
            let elapsed = now.saturating_sub(since).max(0);
            match elapsed {
                0..=59 => 1,
                60..=3599 => 60 - elapsed % 60,
                _ => 3600 - elapsed % 3600,
            }
        })
        .min()
        .map(|seconds| seconds.max(1) as u64)
}

/// True while something on screen is animating.
pub fn animating(state: &AppState) -> bool {
    state.busy.is_some()
        || !state.loaded
        || state.snapshot.coordinators.iter().any(|c| {
            matches!(c.status, Status::Working | Status::Starting)
                || c.workers.iter().any(|worker| {
                    !worker.waiting && matches!(worker.status.as_str(), IN_TURN | SPAWNING)
                })
        })
}

/// Breaks `text` at spaces into at most `max_lines` rows of `width` columns.
/// What does not fit is cut on the last row.
fn wrap(text: &str, width: usize, max_lines: usize) -> Vec<String> {
    let mut rows: Vec<String> = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let gap = usize::from(!current.is_empty());
        if !current.is_empty() && text_width(&current) + gap + text_width(word) > width {
            rows.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        rows.push(current);
    }
    if rows.len() > max_lines {
        // Keep the overflow on the last row so `put` marks it with an ellipsis.
        let rest = rows.split_off(max_lines.max(1) - 1).join(" ");
        rows.push(rest);
    }
    rows
}

enum Line<'a> {
    Title(&'a Coordinator),
    Detail(&'a Coordinator, String),
    /// A subagent's mark, name and role.
    Worker(&'a Subagent),
    /// What the subagent above is doing.
    WorkerDoing(&'a Subagent),
    /// What the subagent above runs with.
    WorkerDetail(String),
}

/// True for a subagent that needs an answer before it goes on.
fn worker_asks(worker: &Subagent) -> bool {
    worker.waiting || worker.status == ASKING
}

/// A subagent's mark: the same marks, with the same meaning, as a coordinator's.
fn worker_glyph(worker: &Subagent, tick: usize) -> (char, Style) {
    let status = if worker_asks(worker) {
        Status::Waiting
    } else {
        match worker.status.as_str() {
            IN_TURN => Status::Working,
            SPAWNING => Status::Starting,
            "failed" => Status::Failed,
            "terminated" => Status::Exited,
            _ => Status::Idle,
        }
    };
    glyph(status, tick)
}

/// The role acpee gave a subagent, when it says something. `custom` is acpee's
/// word for "none of the others", and `worker` stands for no role at all.
fn worker_role(worker: &Subagent) -> Option<&str> {
    match worker.role.as_str() {
        "" | "custom" | UNKNOWN_ROLE => None,
        role => Some(role),
    }
}

/// What a subagent is doing, in the most specific words there are: the tool it
/// is running, else its last thought, else its state in plain words.
fn worker_doing(worker: &Subagent) -> String {
    if worker_asks(worker) {
        return "waiting".to_owned();
    }
    if let Some(tool) = &worker.current_tool {
        return tool.clone();
    }
    let in_turn = worker.status == IN_TURN;
    if in_turn && let Some(thought) = &worker.last_line {
        return thought.clone();
    }
    match worker.status.as_str() {
        IN_TURN => "thinking",
        SPAWNING => "starting",
        other => other,
    }
    .to_owned()
}

/// What a subagent runs with, as far as acpee reported it: `agent · model ·
/// effort`. In a pane too narrow for all three the agent goes first, since the
/// model usually implies it.
fn worker_detail(worker: &Subagent, width: usize) -> Option<String> {
    let agent = Some(worker.profile_id.as_str()).filter(|agent| *agent != UNKNOWN_PROFILE);
    let runs = [worker.model.as_deref(), worker.effort.as_deref()];
    let join = |parts: &[Option<&str>]| {
        let known: Vec<&str> = parts.iter().copied().flatten().collect();
        (!known.is_empty()).then(|| known.join(" · "))
    };
    let whole = join(&[agent, runs[0], runs[1]])?;
    if text_width(&whole) <= width {
        return Some(whole);
    }
    Some(join(&runs).unwrap_or(whole))
}

fn detail_text(coordinator: &Coordinator) -> String {
    match (&coordinator.branch, coordinator.detail.is_empty()) {
        (Some(branch), false) => format!("{branch} · {}", coordinator.detail),
        (Some(branch), true) => branch.clone(),
        (None, _) => coordinator.detail.clone(),
    }
}

/// One block per coordinator, the same whether it is selected or not: a title,
/// one line of detail, and three lines per subagent. Only a failure takes more,
/// because its reason has to be readable in full.
fn lines<'a>(visible: &[&'a Coordinator], width: usize) -> Vec<Line<'a>> {
    let mut out = Vec::new();
    for coordinator in visible {
        out.push(Line::Title(coordinator));
        let detail = detail_text(coordinator);
        if coordinator.status == Status::Failed {
            for row in wrap(&detail, width, 3) {
                out.push(Line::Detail(coordinator, row));
            }
        } else if !detail.is_empty() {
            out.push(Line::Detail(coordinator, detail));
        }
        for worker in &coordinator.workers {
            out.push(Line::Worker(worker));
            out.push(Line::WorkerDoing(worker));
            if let Some(detail) = worker_detail(worker, width.saturating_sub(2)) {
                out.push(Line::WorkerDetail(detail));
            }
        }
    }
    out
}

/// Draws the whole sidebar for `state`.
pub fn render(state: &mut AppState, canvas: &mut Canvas) {
    let (width, height) = (canvas.width, canvas.height);
    if width < MIN_WIDTH || height < MIN_HEIGHT {
        canvas.put(0, 0, width, "too small", Style::DIM);
        return;
    }
    header(state, canvas);
    let footer_height = footer(state, canvas);
    let top = 2u16;
    let bottom = height.saturating_sub(footer_height);
    if bottom <= top {
        return;
    }
    if state.mode == Mode::Help {
        help(canvas, top, bottom);
        return;
    }
    body(state, canvas, top, bottom);
}

fn header(state: &AppState, canvas: &mut Canvas) {
    let width = canvas.width;
    let used = canvas.put(1, 0, width - 2, "graveyard", Style::BOLD);
    if state.demo {
        canvas.put(
            2 + used,
            0,
            width.saturating_sub(3 + used),
            "demo",
            Style::DIM,
        );
    } else if state.layout.cells() > 1 {
        canvas.put(
            2 + used,
            0,
            width.saturating_sub(3 + used),
            state.layout.label(),
            Style::DIM,
        );
    }
    let waiting = state.snapshot.waiting();
    if waiting > 0 {
        canvas.put_right(
            width - 1,
            0,
            width / 2,
            &format!("{waiting} waiting"),
            Style::fg(Color::YELLOW),
        );
    }
    if let Some(notice) = state.snapshot.notices.first() {
        canvas.put(
            1,
            1,
            width - 2,
            &format!("▲ {notice}"),
            Style::fg(Color::YELLOW),
        );
    }
}

fn body(state: &mut AppState, canvas: &mut Canvas, top: u16, bottom: u16) {
    let width = canvas.width;
    let room = usize::from(bottom - top);
    let visible = state.visible();
    if visible.is_empty() {
        let message = if !state.loaded {
            "loading"
        } else if !state.filter.is_empty() {
            "nothing matches the filter"
        } else {
            "no coordinators yet"
        };
        canvas.put(1, top + 1, width - 2, message, Style::DIM);
        if state.loaded && state.filter.is_empty() {
            first_steps(state, canvas, top + 3, bottom);
        }
        return;
    }
    let selected = state.selected.clone();
    let slots: Vec<String> = state
        .snapshot
        .slots()
        .iter()
        .map(|coordinator| coordinator.key.clone())
        .collect();
    let all = lines(&visible, usize::from(width.saturating_sub(4)));
    // The lines of the selected coordinator, so scrolling can keep them on screen.
    let mut span: Option<(usize, usize)> = None;
    let mut owner: Option<&str> = None;
    for (index, line) in all.iter().enumerate() {
        if let Line::Title(coordinator) = line {
            owner = Some(coordinator.key.as_str());
        }
        if owner.is_some() && owner == selected.as_deref() {
            span = Some(span.map_or((index, index + 1), |(start, _)| (start, index + 1)));
        }
    }
    let max_scroll = all.len().saturating_sub(room);
    let scroll = if state.follow_selection {
        match span {
            Some((start, end)) if end > state.scroll + room => end.saturating_sub(room).min(start),
            Some((start, _)) if start < state.scroll => start,
            _ => state.scroll,
        }
    } else {
        state.scroll
    }
    .min(max_scroll);
    let now = activity::now();
    let tick = state.tick;
    for (offset, line) in all.iter().skip(scroll).take(room).enumerate() {
        let y = top + offset as u16;
        match line {
            Line::Title(coordinator) => {
                let is_selected = selected.as_deref() == Some(coordinator.key.as_str());
                let slot = slots.iter().position(|key| key == &coordinator.key);
                title_line(canvas, y, coordinator, is_selected, slot, now, tick);
                canvas.hit_row(y, Hit::Coordinator(coordinator.key.clone()));
            }
            Line::Detail(coordinator, text) => {
                let style = match coordinator.status {
                    Status::Failed => Style::fg(Color::RED),
                    Status::Waiting => Style::fg(Color::YELLOW),
                    _ => Style::DIM,
                };
                if selected.as_deref() == Some(coordinator.key.as_str()) {
                    canvas.put(0, y, 1, "▌", Style::fg(Color::BLUE));
                }
                canvas.put(3, y, width.saturating_sub(4), text, style);
                canvas.hit_row(y, Hit::Coordinator(coordinator.key.clone()));
            }
            Line::Worker(worker) => {
                // Laid out like a coordinator's title, one step in: its mark,
                // its name, and at the right edge its role. The role is what
                // tells a builder from its reviewer, so the name makes room.
                let (mark, mark_style) = worker_glyph(worker, tick);
                canvas.put(3, y, 1, &mark.to_string(), mark_style);
                let mut room = width.saturating_sub(6);
                if width >= LABEL_WIDTH
                    && let Some(role) = worker_role(worker)
                    // acpee has four short roles. Anything longer would
                    // leave no name to read, so it is not drawn.
                    && text_width(role) <= MAX_ROLE
                {
                    let label = text_width(role) as u16;
                    canvas.put_right(width - 1, y, label, role, Style::DIM);
                    room = room.saturating_sub(label + 1);
                }
                canvas.put(5, y, room, &worker.name, Style::PLAIN);
            }
            Line::WorkerDoing(worker) => {
                let style = if worker_asks(worker) {
                    Style::fg(Color::YELLOW)
                } else if worker.status == "failed" {
                    Style::fg(Color::RED)
                } else {
                    Style::DIM
                };
                canvas.put(5, y, width.saturating_sub(6), &worker_doing(worker), style);
            }
            Line::WorkerDetail(text) => {
                canvas.put(5, y, width.saturating_sub(6), text, Style::DIM);
            }
        }
    }
    if all.len() > room && room >= 2 {
        // A one-column scroll position mark on the right edge.
        let thumb = (room * room / all.len()).max(1);
        let start = scroll * (room - thumb) / max_scroll.max(1);
        for row in start..start + thumb {
            canvas.put(width - 1, top + row as u16, 1, "▕", Style::DIM);
        }
    }
    state.scroll = scroll;
}

/// What an empty sidebar shows: the one key that starts something, with where
/// and as what it will start, then the few keys that matter once it has.
fn first_steps(state: &AppState, canvas: &mut Canvas, top: u16, bottom: u16) {
    let width = canvas.width;
    let room = width.saturating_sub(5);
    let directory = shorten_home(&state.launch_dir.to_string_lossy());
    let mut y = top;
    let mut line = |canvas: &mut Canvas, draw: &dyn Fn(&mut Canvas, u16)| {
        if y < bottom {
            draw(canvas, y);
        }
        y += 1;
    };
    let key = |canvas: &mut Canvas, x: u16, y: u16, key: &str, label: &str, strong: bool| {
        canvas.put(x, y, 2, key, Style::BOLD);
        let style = if strong { Style::PLAIN } else { Style::DIM };
        canvas.put(x + 3, y, width.saturating_sub(x + 4), label, style);
    };
    line(canvas, &|canvas, y| {
        key(canvas, 1, y, "n", "new coordinator", true)
    });
    line(canvas, &|canvas, y| {
        canvas.put(4, y, 3, "in", Style::DIM);
        let path = truncate_start(&directory, usize::from(room.saturating_sub(3)));
        canvas.put(7, y, room.saturating_sub(3), &path, Style::PLAIN);
    });
    line(canvas, &|canvas, y| {
        canvas.put(4, y, 3, "as", Style::DIM);
        canvas.put(
            7,
            y,
            room.saturating_sub(3),
            state.last_agent.name(),
            Style::PLAIN,
        );
    });
    line(canvas, &|_, _| {});
    // Two columns when there is room for them, one when there is not.
    let pairs = [
        (("↵", "show"), ("h", "hide")),
        (("m", "grid"), ("x", "close")),
        (("u", "next waiting"), ("?", "all keys")),
    ];
    if width >= 30 {
        for (left, right) in pairs {
            line(canvas, &|canvas, y| {
                key(canvas, 1, y, left.0, left.1, false);
                key(canvas, 18, y, right.0, right.1, false);
            });
        }
    } else {
        for (left, right) in pairs {
            line(canvas, &|canvas, y| {
                key(canvas, 1, y, left.0, left.1, false)
            });
            line(canvas, &|canvas, y| {
                key(canvas, 1, y, right.0, right.1, false)
            });
        }
    }
}

fn title_line(
    canvas: &mut Canvas,
    y: u16,
    coordinator: &Coordinator,
    selected: bool,
    slot: Option<usize>,
    now: i64,
    tick: usize,
) {
    let width = canvas.width;
    if selected {
        canvas.put(0, y, 1, "▌", Style::fg(Color::BLUE));
    }
    let (mark, mark_style) = glyph(coordinator.status, tick);
    canvas.put(1, y, 1, &mark.to_string(), mark_style);
    // Right side: agent, age, slot. The agent name is the first thing to go when narrow.
    let mut right = String::new();
    if width >= LABEL_WIDTH {
        right.push_str(coordinator.agent.name());
    }
    if let Some(since) = coordinator.since {
        if !right.is_empty() {
            right.push(' ');
        }
        right.push_str(&age(now.saturating_sub(since)));
    }
    let slot_text = slot.map(|index| (index + 1).to_string());
    let slot_width = slot_text.as_deref().map_or(0, |text| text_width(text) + 1) as u16;
    let right_edge = width - 1 - slot_width;
    let right_start = canvas.put_right(right_edge, y, width / 2, &right, Style::DIM);
    if let Some(text) = &slot_text {
        canvas.put(width - 1 - text_width(text) as u16, y, 2, text, Style::BOLD);
    }
    let name_room = right_start.saturating_sub(4);
    let style = if selected { Style::BOLD } else { Style::PLAIN };
    canvas.put(3, y, name_room, &coordinator.project, style);
}

fn help(canvas: &mut Canvas, top: u16, bottom: u16) {
    let width = canvas.width;
    for (index, (keys, action)) in HELP.iter().enumerate() {
        let y = top + index as u16;
        if y >= bottom {
            break;
        }
        canvas.put(1, y, 4, keys, Style::BOLD);
        canvas.put(6, y, width.saturating_sub(7), action, Style::PLAIN);
    }
}

/// The close question: who is closed, what goes with it, what acpee says
/// would be lost, and the keys.
fn close_question(state: &AppState, key: &str) -> Vec<(String, Style)> {
    let closing = state.snapshot.find(key);
    let name = closing.map_or("this session", |coordinator| coordinator.project.as_str());
    let subagents = closing.map_or(0, |coordinator| coordinator.workers.len());
    let red = Style::fg(Color::RED);
    let mut rows = vec![(format!("close {name}?"), red)];
    // Its subagents go with it, and so does anything they did not commit.
    match subagents {
        0 => {}
        1 => rows.push(("its subagent goes with it".to_owned(), red)),
        many => rows.push((format!("its {many} subagents go with it"), red)),
    }
    let loss = state
        .preview
        .as_ref()
        .filter(|preview| preview.key == key)
        .map(|preview| &preview.loss);
    // After "its subagents", a bare count reads as theirs. Alone, it needs a
    // noun, and the line still has to fit the sidebar.
    let plural = |count: usize| if count == 1 { "" } else { "s" };
    match loss {
        Some(Loss::Checking) if subagents > 0 => {
            rows.push(("checking their work…".to_owned(), Style::DIM));
        }
        Some(Loss::Known(report)) if report.uncommitted > 0 => {
            let count = report.uncommitted;
            let line = match (subagents > 0, count) {
                (true, 1) => "1 has uncommitted work".to_owned(),
                (true, _) => format!("{count} have uncommitted work"),
                (false, _) => format!("uncommitted work in {count} worktree{}", plural(count)),
            };
            rows.push((line, red));
        }
        Some(Loss::Known(report)) if report.unchecked > 0 => {
            let count = report.unchecked;
            let line = if subagents > 0 {
                format!("{count} could not be checked")
            } else {
                format!("could not check {count} worktree{}", plural(count))
            };
            rows.push((line, Style::fg(Color::YELLOW)));
        }
        Some(Loss::Known(report)) if report.workspaces > 0 => {
            rows.push(("nothing uncommitted".to_owned(), Style::DIM));
        }
        _ => {}
    }
    rows.push(("y stops it   any key keeps it".to_owned(), Style::DIM));
    rows
}

/// One row of the hand-over question.
enum Asked {
    Text(String, Style),
    /// The agents the session can go to, with the chosen one lit.
    Choice(Vec<Agent>, Agent),
}

/// The hand-over question: who gets the session, whether that agent picks up
/// a conversation it already has, what is interrupted, and what carries over.
fn hand_over_question(state: &AppState, key: &str, to: Agent) -> Vec<Asked> {
    let asked = state.snapshot.find(key);
    let name = asked.map_or("this session", |coordinator| coordinator.project.as_str());
    let choices = asked.map_or_else(
        || vec![to],
        |coordinator| handoff::successors(coordinator.agent),
    );
    let mut rows = vec![
        Asked::Text(format!("hand {name} to"), Style::BOLD),
        Asked::Choice(choices, to),
    ];
    let returning = asked.is_some_and(|coordinator| coordinator.held_by.contains(&to));
    rows.push(Asked::Text(
        if returning {
            format!("{} resumes where it left", to.name())
        } else {
            format!("{} gets a handoff note", to.name())
        },
        Style::DIM,
    ));
    if let Some(coordinator) = asked {
        let from = coordinator.agent.name();
        let warning = match coordinator.status {
            Status::Working => Some(format!("{from} is mid-turn and stops")),
            // Its turns are not known, so it may be in one.
            Status::Idle => Some(format!("{from} stops, mid-turn or not")),
            _ => None,
        };
        if let Some(warning) = warning {
            rows.push(Asked::Text(warning, Style::fg(Color::YELLOW)));
        }
        match coordinator.workers.len() {
            0 => {}
            1 => rows.push(Asked::Text(
                "its subagent keeps running".to_owned(),
                Style::DIM,
            )),
            count => rows.push(Asked::Text(
                format!("its {count} subagents keep running"),
                Style::DIM,
            )),
        }
    }
    rows.push(Asked::Text(
        "y hands over  ←→ agent  esc".to_owned(),
        Style::DIM,
    ));
    rows
}

fn draw_question(rows: &[Asked], canvas: &mut Canvas) -> u16 {
    let (width, height) = (canvas.width, canvas.height);
    let top = height.saturating_sub(rows.len() as u16);
    for (index, row) in rows.iter().enumerate() {
        let y = top + index as u16;
        match row {
            Asked::Text(text, style) => {
                canvas.put(1, y, width - 2, text, *style);
            }
            Asked::Choice(agents, chosen) => {
                let mut x = 1;
                for agent in agents {
                    let name = agent.name();
                    if x + text_width(name) as u16 > width - 1 {
                        break;
                    }
                    let style = if agent == chosen {
                        Style::BOLD.reverse()
                    } else {
                        Style::DIM
                    };
                    x += canvas.put(x, y, width - 1 - x, name, style) + 1;
                }
            }
        }
    }
    rows.len() as u16
}

/// Draws the footer and returns how many rows it took.
fn footer(state: &AppState, canvas: &mut Canvas) -> u16 {
    let (width, height) = (canvas.width, canvas.height);
    let last = height - 1;
    let room = width - 2;
    match &state.mode {
        Mode::Filter => {
            canvas.put(1, last, room, &format!("/{}█", state.filter), Style::PLAIN);
            1
        }
        Mode::ConfirmClose(key) => {
            let rows = close_question(state, key);
            let top = height.saturating_sub(rows.len() as u16);
            for (index, (text, style)) in rows.iter().enumerate() {
                canvas.put(1, top + index as u16, room, text, *style);
            }
            rows.len() as u16
        }
        Mode::ConfirmInstall(_) => {
            canvas.put(
                1,
                last - 1,
                room,
                "install acpee with Homebrew?",
                Style::PLAIN,
            );
            canvas.put(1, last, room, "y installs   any key cancels", Style::DIM);
            2
        }
        Mode::ConfirmHandOver { key, to } => {
            draw_question(&hand_over_question(state, key, *to), canvas)
        }
        Mode::New(form) => new_form(form, canvas),
        Mode::Place { key, cursor } => place_map(state, key, *cursor, canvas),
        Mode::Help => {
            canvas.put(1, last, room, "any key closes this", Style::DIM);
            1
        }
        Mode::Normal => {
            if let Some(label) = &state.busy {
                let mark = SPINNER[state.tick % SPINNER.len()];
                canvas.put(1, last, room, &format!("{mark} {label}"), Style::DIM);
                return 1;
            }
            if let Some(toast) = state.toast.as_ref().filter(|toast| !toast.expired()) {
                return toast_lines(canvas, &toast.text, toast.error);
            }
            let hint = if !state.filter.is_empty() {
                format!("/{}   esc clears", state.filter)
            } else if state.snapshot.coordinators.is_empty() {
                "n new   ? keys   q quit".to_owned()
            } else if width >= 32 {
                "n new  ↵ show  x close  ? keys".to_owned()
            } else {
                "n new  ↵ show  ? keys".to_owned()
            };
            canvas.put(1, last, room, &hint, Style::DIM);
            1
        }
    }
}

/// A message, wrapped over up to three rows so an error is readable in a narrow pane.
fn toast_lines(canvas: &mut Canvas, text: &str, error: bool) -> u16 {
    let (width, height) = (canvas.width, canvas.height);
    let room = usize::from(width - 2);
    let (prefix, style) = if error {
        ("▲ ", Style::fg(Color::RED))
    } else {
        ("", Style::PLAIN)
    };
    let rows = wrap(&format!("{prefix}{text}"), room, if error { 3 } else { 1 });
    let shown = rows.len().max(1) as u16;
    for (index, row) in rows.iter().enumerate() {
        canvas.put(1, height - shown + index as u16, width - 2, row, style);
    }
    shown
}

fn new_form(form: &NewForm, canvas: &mut Canvas) -> u16 {
    let (width, height) = (canvas.width, canvas.height);
    let room = width - 2;
    let top = height - 4;
    canvas.put(1, top, room, "new coordinator", Style::BOLD);
    let dir = if form.editing_dir {
        format!("{}█", truncate_start(&form.dir, usize::from(room) - 1))
    } else {
        truncate_start(&shorten_home(&form.dir), usize::from(room))
    };
    canvas.put(1, top + 1, room, &dir, Style::PLAIN);
    // The selected agent is always drawn; the rest fill the row around it.
    let mut x = 1;
    let selected = form.agent % Agent::ALL.len();
    let first = if agents_width(0) <= usize::from(room) {
        0
    } else {
        selected
    };
    for (index, agent) in Agent::ALL.iter().enumerate().skip(first) {
        let name = agent.name();
        if x + text_width(name) as u16 > width - 1 {
            break;
        }
        let style = if index == selected {
            Style::BOLD.reverse()
        } else {
            Style::DIM
        };
        x += canvas.put(x, top + 2, width - 1 - x, name, style) + 1;
    }
    let hint = if form.editing_dir {
        "↵ use it   esc cancel"
    } else if width >= 32 {
        "↵ start  ←→ agent  e dir  esc"
    } else {
        "↵ start  ←→  e dir  esc"
    };
    canvas.put(1, top + 3, room, hint, Style::DIM);
    4
}

/// A small map of the grid: what is in each pane, where the cursor is, and what
/// Enter will do there. Returns how many rows it took.
fn place_map(state: &AppState, key: &str, cursor: usize, canvas: &mut Canvas) -> u16 {
    let (width, height) = (canvas.width, canvas.height);
    let (rows, cols) = state.layout.dimensions();
    let (rows, cols) = (usize::from(rows), usize::from(cols));
    let slots = state.snapshot.slots();
    let own = slots.iter().position(|shown| shown.key == key);
    let reach = state.place_reach(key);
    let name = state
        .snapshot
        .find(key)
        .map_or("it", |coordinator| coordinator.project.as_str());
    let used = rows as u16 + 2;
    let top = height.saturating_sub(used);
    let room = usize::from(width.saturating_sub(2));
    canvas.put(
        1,
        top,
        width - 2,
        &format!("where does {name} go?"),
        Style::BOLD,
    );
    // The cells share the width, with one column between them.
    let cell = ((room + 1) / cols).saturating_sub(1).max(1);
    for index in 0..rows * cols {
        let x = 1 + ((index % cols) * (cell + 1)) as u16;
        let y = top + 1 + (index / cols) as u16;
        let (text, style) = match slots.get(index) {
            Some(shown) if shown.key == key => (shown.project.as_str(), Style::BOLD),
            Some(shown) => (shown.project.as_str(), Style::PLAIN),
            None if index <= reach => ("+", Style::DIM),
            None => ("·", Style::DIM),
        };
        if index == cursor {
            // The whole cell is lit, not just its text.
            let text = truncate(text, cell);
            let pad = cell.saturating_sub(text_width(&text));
            let lit = format!("{text}{}", " ".repeat(pad));
            canvas.put(x, y, cell as u16, &lit, Style::BOLD.reverse());
        } else {
            canvas.put(x, y, cell as u16, text, style);
        }
    }
    let action = match (slots.get(cursor), own) {
        (Some(shown), _) if shown.key == key => "↵ focus it".to_owned(),
        (Some(shown), Some(_)) => format!("↵ swap with {}", shown.project),
        (Some(shown), None) => format!("↵ replace {}", shown.project),
        (None, _) => "↵ put it here".to_owned(),
    };
    let y = top + 1 + rows as u16;
    let keys = "←↑↓→ esc";
    let mut left = width - 2;
    if text_width(&action) + text_width(keys) + 2 <= room {
        left = canvas.put_right(width - 1, y, 9, keys, Style::DIM) - 2;
    }
    canvas.put(1, y, left, &action, Style::PLAIN);
    used
}

fn agents_width(from: usize) -> usize {
    Agent::ALL
        .iter()
        .skip(from)
        .map(|agent| text_width(agent.name()) + 1)
        .sum()
}

fn shorten_home(path: &str) -> String {
    match crate::runtime_env::home() {
        Ok(home) => {
            let home = home.to_string_lossy().into_owned();
            match path.strip_prefix(&home) {
                Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("~{rest}"),
                _ => path.to_owned(),
            }
        }
        Err(_) => path.to_owned(),
    }
}
