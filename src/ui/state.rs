//! The sidebar's state machine. It has no side effects: an input event changes
//! the state and may return an [`Effect`] for the worker to carry out.
//!
//! Everything is addressed by session key, never by row index, so a refresh
//! between a key press and its effect cannot retarget the action.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::canvas::Hit;
use super::input::{Event, Key};
use super::model::{Coordinator, Snapshot, Status};
use crate::handoff;
use crate::sessions::Agent;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridLayout {
    Single,
    TwoCols,
    TwoRows,
    Grid2x2,
    Grid3x3,
    Grid4x4,
}

impl GridLayout {
    pub const ALL: [Self; 6] = [
        Self::Single,
        Self::TwoCols,
        Self::TwoRows,
        Self::Grid2x2,
        Self::Grid3x3,
        Self::Grid4x4,
    ];

    /// Rows, then columns.
    pub const fn dimensions(self) -> (u8, u8) {
        match self {
            Self::Single => (1, 1),
            Self::TwoCols => (1, 2),
            Self::TwoRows => (2, 1),
            Self::Grid2x2 => (2, 2),
            Self::Grid3x3 => (3, 3),
            Self::Grid4x4 => (4, 4),
        }
    }

    pub const fn cells(self) -> usize {
        let (rows, cols) = self.dimensions();
        (rows as usize) * (cols as usize)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Single => "1×1",
            Self::TwoCols => "1×2",
            Self::TwoRows => "2×1",
            Self::Grid2x2 => "2×2",
            Self::Grid3x3 => "3×3",
            Self::Grid4x4 => "4×4",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Single => Self::TwoCols,
            Self::TwoCols => Self::TwoRows,
            Self::TwoRows => Self::Grid2x2,
            Self::Grid2x2 => Self::Grid3x3,
            Self::Grid3x3 => Self::Grid4x4,
            Self::Grid4x4 => Self::Single,
        }
    }

    pub fn parse(label: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|layout| layout.label() == label)
    }

    /// The smallest layout that holds `panes`.
    pub fn fitting(panes: usize) -> Self {
        Self::ALL
            .into_iter()
            .find(|layout| layout.cells() >= panes)
            .unwrap_or(Self::Grid4x4)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchRequest {
    pub agent: Agent,
    pub cwd: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewForm {
    /// Index into [`Agent::ALL`].
    pub agent: usize,
    pub dir: String,
    pub editing_dir: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Filter,
    New(NewForm),
    /// Waiting for `y` before closing this session.
    ConfirmClose(String),
    /// Waiting for `y` before installing acpee for this launch.
    ConfirmInstall(LaunchRequest),
    /// Waiting for `y` before handing this session to another agent.
    ConfirmHandOver {
        key: String,
        to: Agent,
    },
    /// Choosing a pane on the grid map for this session. `cursor` is a slot.
    Place {
        key: String,
        cursor: usize,
    },
    Help,
}

/// Something the worker should do. Every target is a session key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    Launch(LaunchRequest),
    InstallThenLaunch(LaunchRequest),
    /// Bring a coordinator on screen, or focus it if it already is.
    Show(String),
    /// Put a coordinator in a grid slot, counted from zero.
    Place {
        key: String,
        slot: usize,
    },
    /// Close its pane. The agent keeps running.
    Hide(String),
    /// Stop the agent and close the session for good.
    Close(String),
    Grid(GridLayout),
    /// Resume a saved or failed session now.
    Retry(String),
    /// Stop its agent and start another one in its place, with its subagents.
    HandOver {
        key: String,
        to: Agent,
    },
}

impl Effect {
    /// What the footer says while the worker carries this out.
    pub fn label(&self) -> String {
        match self {
            Self::Launch(request) => format!("starting {}", request.agent.name()),
            Self::InstallThenLaunch(_) => "installing acpee (this can take minutes)".into(),
            Self::Show(_) | Self::Place { .. } => "arranging".into(),
            Self::Hide(_) => "hiding".into(),
            Self::Close(_) => "closing".into(),
            Self::Grid(layout) => format!("grid {}", layout.label()),
            Self::Retry(_) => "resuming".into(),
            Self::HandOver { to, .. } => format!("handing to {}", to.name()),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Toast {
    pub text: String,
    pub error: bool,
    pub at: Instant,
}

impl Toast {
    pub fn lifetime(&self) -> Duration {
        Duration::from_secs(if self.error { 8 } else { 3 })
    }

    pub fn expired(&self) -> bool {
        self.at.elapsed() >= self.lifetime()
    }
}

/// What closing a coordinator would discard, for the question on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    /// The coordinator the question is about.
    pub key: String,
    pub loss: Loss,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Loss {
    /// acpee is being asked.
    Checking,
    /// acpee answered.
    Known(crate::acpee::Teardown),
    /// acpee could not say.
    Unknown,
}

pub struct AppState {
    pub snapshot: Snapshot,
    /// False until the first snapshot arrives.
    pub loaded: bool,
    pub selected: Option<String>,
    pub scroll: usize,
    /// Keyboard movement keeps the selection on screen. The wheel does not.
    pub follow_selection: bool,
    pub filter: String,
    pub mode: Mode,
    pub layout: GridLayout,
    pub last_agent: Agent,
    /// Where `graveyard` was started. A new coordinator starts here by default.
    pub launch_dir: PathBuf,
    pub toast: Option<Toast>,
    /// The effect the worker is carrying out, as footer text.
    pub busy: Option<String>,
    pub tick: usize,
    pub quit: bool,
    /// A sample fleet is shown and nothing is changed.
    pub demo: bool,
    /// Set when the whole screen should be repainted.
    pub repaint: bool,
    /// What the close question on screen knows about the work at stake.
    pub preview: Option<Preview>,
    /// A coordinator whose close question was just asked. The sidebar takes
    /// it and asks acpee what closing would discard.
    pub preview_request: Option<String>,
}

impl AppState {
    pub fn new(launch_dir: PathBuf, layout: GridLayout, last_agent: Agent) -> Self {
        Self {
            snapshot: Snapshot::default(),
            loaded: false,
            selected: None,
            scroll: 0,
            follow_selection: true,
            filter: String::new(),
            mode: Mode::Normal,
            layout,
            last_agent,
            launch_dir,
            toast: None,
            busy: None,
            tick: 0,
            quit: false,
            demo: false,
            repaint: false,
            preview: None,
            preview_request: None,
        }
    }

    /// Records acpee's answer, if the question it was asked for is still the
    /// one on screen.
    pub fn answer_preview(&mut self, key: &str, answer: Option<crate::acpee::Teardown>) {
        if let Some(preview) = self.preview.as_mut().filter(|preview| preview.key == key) {
            preview.loss = answer.map_or(Loss::Unknown, Loss::Known);
        }
    }

    pub fn toast(&mut self, text: impl Into<String>, error: bool) {
        self.toast = Some(Toast {
            text: text.into(),
            error,
            at: Instant::now(),
        });
    }

    /// Coordinators that match the filter, in display order.
    pub fn visible(&self) -> Vec<&Coordinator> {
        let query = self.filter.trim().to_lowercase();
        self.snapshot
            .coordinators
            .iter()
            .filter(|coordinator| {
                query.is_empty()
                    || coordinator.project.to_lowercase().contains(&query)
                    || coordinator.agent.name().contains(&query)
                    || coordinator.detail.to_lowercase().contains(&query)
                    || coordinator
                        .branch
                        .as_deref()
                        .is_some_and(|branch| branch.to_lowercase().contains(&query))
                    || coordinator
                        .session_id
                        .as_deref()
                        .is_some_and(|id| id.to_lowercase().contains(&query))
            })
            .collect()
    }

    pub fn selected(&self) -> Option<&Coordinator> {
        let key = self.selected.as_deref()?;
        self.visible().into_iter().find(|c| c.key == key)
    }

    /// Keeps the selection on a visible row: the same session when it is still
    /// there, otherwise the row that took its place.
    fn settle_selection(&mut self, previous_index: Option<usize>) {
        let visible: Vec<String> = self.visible().iter().map(|c| c.key.clone()).collect();
        if visible.is_empty() {
            self.selected = None;
            return;
        }
        if self
            .selected
            .as_ref()
            .is_some_and(|key| visible.contains(key))
        {
            return;
        }
        let index = previous_index.unwrap_or(0).min(visible.len() - 1);
        self.selected = Some(visible[index].clone());
    }

    /// Replaces the snapshot and returns the coordinators that just started waiting.
    pub fn apply_snapshot(&mut self, snapshot: Snapshot) -> Vec<String> {
        let previous_index = self.selected_index();
        let newly_waiting = if self.loaded {
            snapshot
                .coordinators
                .iter()
                .filter(|now| now.status == Status::Waiting)
                .filter(|now| {
                    self.snapshot
                        .find(&now.key)
                        .is_some_and(|before| before.status != Status::Waiting)
                })
                .map(|now| now.project.clone())
                .collect()
        } else {
            Vec::new()
        };
        self.snapshot = snapshot;
        self.loaded = true;
        if let Mode::ConfirmClose(key) = &self.mode
            && self.snapshot.find(key).is_none()
        {
            self.mode = Mode::Normal;
        }
        self.settle_selection(previous_index);
        newly_waiting
    }

    /// The last slot the map's cursor can reach for `key`. A pane can only be
    /// added after the last one, so a hidden coordinator reaches the first free
    /// cell and no further. One that is on screen can only trade places.
    pub fn place_reach(&self, key: &str) -> usize {
        let slots = self.snapshot.slots();
        let cells = self.layout.cells();
        let last_shown = slots.len().saturating_sub(1);
        if slots.iter().any(|shown| shown.key == key) {
            last_shown.min(cells - 1)
        } else {
            slots.len().min(cells - 1)
        }
    }

    /// Enter on a coordinator: show it, or let the person pick its pane.
    fn choose_pane(&mut self) -> Option<Effect> {
        let coordinator = self.selected()?;
        let key = coordinator.key.clone();
        // With one pane, or nothing running to place, there is nothing to pick.
        if self.layout.cells() == 1 || !coordinator.running {
            return self.effect(Effect::Show(key));
        }
        let slots = self.snapshot.slots();
        let cursor = slots
            .iter()
            .position(|shown| shown.key == key)
            .unwrap_or_else(|| self.place_reach(&key));
        self.mode = Mode::Place { key, cursor };
        None
    }

    fn handle_place(&mut self, key: String, cursor: usize, event: Event) -> Option<Effect> {
        let (rows, cols) = self.layout.dimensions();
        let (rows, cols) = (usize::from(rows), usize::from(cols));
        let reach = self.place_reach(&key);
        let step = |row: isize, col: isize| -> usize {
            let (r, c) = (
                (cursor / cols) as isize + row,
                (cursor % cols) as isize + col,
            );
            if r < 0 || c < 0 || r >= rows as isize || c >= cols as isize {
                return cursor;
            }
            (r as usize * cols + c as usize).min(reach)
        };
        let next = match event {
            Event::Key(Key::Escape | Key::Char('q')) => return None,
            Event::Key(Key::Ctrl('c')) => {
                self.quit = true;
                return None;
            }
            Event::Key(Key::Left | Key::Char('h')) => step(0, -1),
            Event::Key(Key::Right | Key::Char('l')) => step(0, 1),
            Event::Key(Key::Up | Key::Char('k')) => step(-1, 0),
            Event::Key(Key::Down | Key::Char('j')) => step(1, 0),
            Event::Key(Key::Tab) => (cursor + 1) % (reach + 1),
            Event::Key(Key::Enter) => return self.put_in(key, cursor.min(reach)),
            Event::Key(Key::Char(digit @ '1'..='9')) => {
                let slot = usize::from(digit as u8 - b'1');
                if slot <= reach {
                    return self.put_in(key, slot);
                }
                cursor
            }
            _ => cursor,
        };
        self.mode = Mode::Place { key, cursor: next };
        None
    }

    /// Puts `key` in `slot`, or focuses it when it is already there.
    fn put_in(&mut self, key: String, slot: usize) -> Option<Effect> {
        let already = self
            .snapshot
            .slots()
            .iter()
            .position(|shown| shown.key == key);
        if already == Some(slot) {
            return self.effect(Effect::Show(key));
        }
        self.effect(Effect::Place { key, slot })
    }

    fn selected_index(&self) -> Option<usize> {
        let key = self.selected.as_deref()?;
        self.visible().iter().position(|c| c.key == key)
    }

    fn move_selection(&mut self, delta: isize) {
        let visible: Vec<String> = self.visible().iter().map(|c| c.key.clone()).collect();
        if visible.is_empty() {
            return;
        }
        let current = self.selected_index().unwrap_or(0) as isize;
        let next = (current + delta).clamp(0, visible.len() as isize - 1) as usize;
        self.selected = Some(visible[next].clone());
        self.follow_selection = true;
    }

    fn select_edge(&mut self, last: bool) {
        let visible = self.visible();
        let target = if last {
            visible.last()
        } else {
            visible.first()
        };
        if let Some(key) = target.map(|c| c.key.clone()) {
            self.selected = Some(key);
            self.follow_selection = true;
        }
    }

    /// Selects the next coordinator that needs a person, wrapping around.
    fn next_attention(&mut self) -> Option<String> {
        let visible = self.visible();
        let start = self.selected_index().map_or(0, |index| index + 1);
        let key = (0..visible.len())
            .map(|offset| &visible[(start + offset) % visible.len()])
            .find(|coordinator| coordinator.status.needs_attention())
            .map(|coordinator| coordinator.key.clone())?;
        self.selected = Some(key.clone());
        self.follow_selection = true;
        Some(key)
    }

    /// Runs an effect unless this is the demo, where nothing may change.
    fn effect(&mut self, effect: Effect) -> Option<Effect> {
        if self.demo {
            self.toast("demo: nothing is changed", false);
            return None;
        }
        Some(effect)
    }

    /// Applies one input event. `hit` maps a screen row to what was drawn there.
    pub fn handle(&mut self, event: Event, hit: impl Fn(u16) -> Option<Hit>) -> Option<Effect> {
        match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Normal => self.handle_normal(event, hit),
            Mode::Filter => {
                self.mode = Mode::Filter;
                self.handle_filter(event);
                None
            }
            Mode::New(form) => self.handle_new(form, event),
            Mode::ConfirmClose(key) => match event {
                Event::Key(Key::Char('y' | 'Y')) => self.effect(Effect::Close(key)),
                Event::Key(Key::Ctrl('c')) => {
                    self.quit = true;
                    None
                }
                // Anything but an explicit yes keeps the session.
                Event::Key(_) => None,
                _ => {
                    self.mode = Mode::ConfirmClose(key);
                    None
                }
            },
            Mode::Place { key, cursor } => self.handle_place(key, cursor, event),
            Mode::ConfirmInstall(request) => match event {
                Event::Key(Key::Char('y' | 'Y')) => self.effect(Effect::InstallThenLaunch(request)),
                Event::Key(Key::Ctrl('c')) => {
                    self.quit = true;
                    None
                }
                Event::Key(_) => None,
                _ => {
                    self.mode = Mode::ConfirmInstall(request);
                    None
                }
            },
            Mode::ConfirmHandOver { key, to } => match event {
                Event::Key(Key::Char('y' | 'Y')) => self.effect(Effect::HandOver { key, to }),
                Event::Key(Key::Ctrl('c')) => {
                    self.quit = true;
                    None
                }
                Event::Key(Key::Right | Key::Tab | Key::Char('l')) => {
                    let to = self.another_successor(&key, to, 1);
                    self.mode = Mode::ConfirmHandOver { key, to };
                    None
                }
                Event::Key(Key::Left | Key::Char('h')) => {
                    let to = self.another_successor(&key, to, -1);
                    self.mode = Mode::ConfirmHandOver { key, to };
                    None
                }
                // Anything but an explicit yes keeps the agent it has.
                Event::Key(_) => None,
                _ => {
                    self.mode = Mode::ConfirmHandOver { key, to };
                    None
                }
            },
            Mode::Help => {
                if !matches!(event, Event::Key(_)) {
                    self.mode = Mode::Help;
                }
                if event == Event::Key(Key::Ctrl('c')) {
                    self.quit = true;
                }
                None
            }
        }
    }

    /// The agent `step` places after `to` among those the coordinator `key` can
    /// be handed to, going round at the ends.
    fn another_successor(&self, key: &str, to: Agent, step: isize) -> Agent {
        let Some(from) = self.snapshot.find(key).map(|coordinator| coordinator.agent) else {
            return to;
        };
        let choices = handoff::successors(from);
        let Some(at) = choices.iter().position(|agent| *agent == to) else {
            return to;
        };
        let count = choices.len() as isize;
        choices[((at as isize + step).rem_euclid(count)) as usize]
    }

    fn handle_normal(&mut self, event: Event, hit: impl Fn(u16) -> Option<Hit>) -> Option<Effect> {
        let selected = self.selected.clone();
        match event {
            Event::Key(key) => match key {
                Key::Char('q') | Key::Ctrl('c') => self.quit = true,
                Key::Char('j') | Key::Down => self.move_selection(1),
                Key::Char('k') | Key::Up => self.move_selection(-1),
                Key::PageDown => self.move_selection(5),
                Key::PageUp => self.move_selection(-5),
                Key::Home | Key::Char('g') => self.select_edge(false),
                Key::End | Key::Char('G') => self.select_edge(true),
                Key::Enter => return self.choose_pane(),
                Key::Char(digit @ '1'..='9') => {
                    let slot = usize::from(digit as u8 - b'1');
                    if slot >= self.layout.cells() {
                        self.toast(
                            format!(
                                "no slot {} in the {} grid. m changes it.",
                                slot + 1,
                                self.layout.label()
                            ),
                            true,
                        );
                        return None;
                    }
                    return selected.and_then(|key| self.effect(Effect::Place { key, slot }));
                }
                Key::Char('h') => {
                    return match self.selected() {
                        Some(coordinator) if coordinator.viewport.is_some() => {
                            let key = coordinator.key.clone();
                            self.effect(Effect::Hide(key))
                        }
                        Some(_) => {
                            self.toast("already hidden", false);
                            None
                        }
                        None => None,
                    };
                }
                Key::Char('x') => {
                    if let Some(key) = selected {
                        // The question is asked at once. What acpee knows
                        // about the work at stake is added when it answers.
                        self.preview = (!self.demo).then(|| Preview {
                            key: key.clone(),
                            loss: Loss::Checking,
                        });
                        self.preview_request = (!self.demo).then(|| key.clone());
                        self.mode = Mode::ConfirmClose(key);
                    }
                }
                Key::Char('n') => {
                    self.mode = Mode::New(NewForm {
                        agent: Agent::ALL
                            .iter()
                            .position(|agent| *agent == self.last_agent)
                            .unwrap_or(0),
                        dir: self.launch_dir.display().to_string(),
                        editing_dir: false,
                    });
                }
                Key::Char('m') => {
                    // The size changes at once, so a second press moves on from
                    // it instead of asking for the same one again.
                    let next = self.layout.next();
                    let effect = self.effect(Effect::Grid(next));
                    if effect.is_some() {
                        self.layout = next;
                    }
                    return effect;
                }
                Key::Char('u' | ' ') => match self.next_attention() {
                    Some(key) => return self.effect(Effect::Show(key)),
                    None => self.toast("nobody is waiting", false),
                },
                Key::Char('r') => {
                    return match self.selected() {
                        Some(coordinator)
                            if matches!(coordinator.status, Status::Failed | Status::Saved) =>
                        {
                            let key = coordinator.key.clone();
                            self.effect(Effect::Retry(key))
                        }
                        Some(_) => {
                            self.toast("nothing to retry here", false);
                            None
                        }
                        None => None,
                    };
                }
                Key::Char('a') => {
                    let asked = self
                        .selected()
                        .map(|coordinator| (coordinator.key.clone(), successor(coordinator)));
                    match asked {
                        Some((key, Ok(to))) => self.mode = Mode::ConfirmHandOver { key, to },
                        Some((_, Err(reason))) => self.toast(reason, true),
                        None => {}
                    }
                }
                Key::Char('/') => self.mode = Mode::Filter,
                Key::Char('?') => self.mode = Mode::Help,
                Key::Ctrl('l') => self.repaint = true,
                Key::Escape if !self.filter.is_empty() => {
                    self.filter.clear();
                    self.settle_selection(None);
                }
                _ => {}
            },
            Event::Click { row, .. } => {
                if let Some(Hit::Coordinator(key)) = hit(row) {
                    // A click selects. A click on the selected row shows it.
                    if self.selected.as_deref() == Some(key.as_str()) {
                        return self.effect(Effect::Show(key));
                    }
                    self.selected = Some(key);
                    self.follow_selection = true;
                }
            }
            Event::Scroll(delta) => {
                self.follow_selection = false;
                self.scroll = self.scroll.saturating_add_signed(isize::from(delta) * 2);
            }
            // Pasted text is never run as commands.
            Event::Paste(_) => {}
        }
        None
    }

    fn handle_filter(&mut self, event: Event) {
        let previous = self.selected_index();
        match event {
            Event::Key(Key::Enter) => self.mode = Mode::Normal,
            Event::Key(Key::Escape) => {
                self.filter.clear();
                self.mode = Mode::Normal;
            }
            Event::Key(Key::Ctrl('c')) => self.quit = true,
            Event::Key(key) => edit_text(&mut self.filter, &key, 64),
            Event::Paste(text) => paste_text(&mut self.filter, &text, 64),
            _ => {}
        }
        self.settle_selection(previous);
    }

    fn handle_new(&mut self, mut form: NewForm, event: Event) -> Option<Effect> {
        let count = Agent::ALL.len();
        if form.editing_dir {
            match event {
                Event::Key(Key::Enter) => match resolve_workspace(&form.dir, &self.launch_dir) {
                    Ok(resolved) => {
                        form.dir = resolved.display().to_string();
                        form.editing_dir = false;
                    }
                    Err(message) => self.toast(message, true),
                },
                Event::Key(Key::Escape) => {
                    form.dir = self.launch_dir.display().to_string();
                    form.editing_dir = false;
                }
                Event::Key(Key::Ctrl('c')) => {
                    self.quit = true;
                    return None;
                }
                Event::Key(key) => edit_text(&mut form.dir, &key, 1024),
                Event::Paste(text) => paste_text(&mut form.dir, &text, 1024),
                _ => {}
            }
            self.mode = Mode::New(form);
            return None;
        }
        match event {
            Event::Key(Key::Escape | Key::Char('q')) => return None,
            Event::Key(Key::Ctrl('c')) => {
                self.quit = true;
                return None;
            }
            Event::Key(Key::Enter) => {
                return match resolve_workspace(&form.dir, &self.launch_dir) {
                    Ok(cwd) => {
                        let agent = Agent::ALL[form.agent % count];
                        self.last_agent = agent;
                        self.effect(Effect::Launch(LaunchRequest { agent, cwd }))
                    }
                    Err(message) => {
                        self.toast(message, true);
                        form.editing_dir = true;
                        self.mode = Mode::New(form);
                        None
                    }
                };
            }
            Event::Key(Key::Right | Key::Tab | Key::Char('l' | 'j')) | Event::Key(Key::Down) => {
                form.agent = (form.agent + 1) % count;
            }
            Event::Key(Key::Left | Key::Char('h' | 'k')) | Event::Key(Key::Up) => {
                form.agent = (form.agent + count - 1) % count;
            }
            Event::Key(Key::Char(digit @ '1'..='9')) => {
                let index = usize::from(digit as u8 - b'1');
                if index < count {
                    form.agent = index;
                }
            }
            Event::Key(Key::Char('e')) => form.editing_dir = true,
            _ => {}
        }
        self.mode = Mode::New(form);
        None
    }
}

/// The agent a hand-over of this coordinator starts on, or why it cannot be
/// handed over now. The question then lets the person pick another.
fn successor(coordinator: &Coordinator) -> Result<Agent, String> {
    let to = handoff::successors(coordinator.agent)
        .first()
        .copied()
        .ok_or_else(|| format!("{} cannot be handed over yet", coordinator.agent.name()))?;
    match coordinator.status {
        Status::Waiting | Status::Working | Status::Idle => Ok(to),
        Status::Starting => Err("it is still starting".to_owned()),
        Status::Failed | Status::Exited | Status::Saved => {
            Err("it is not running. r resumes it.".to_owned())
        }
    }
}

fn edit_text(buffer: &mut String, key: &Key, limit: usize) {
    match key {
        Key::Backspace => {
            buffer.pop();
        }
        Key::Ctrl('u') => buffer.clear(),
        Key::Ctrl('w') => {
            let trimmed = buffer.trim_end_matches([' ', '/']);
            let cut = trimmed.rfind([' ', '/']).map_or(0, |index| index + 1);
            buffer.truncate(cut);
        }
        Key::Char(ch) if !ch.is_control() && buffer.chars().count() < limit => buffer.push(*ch),
        _ => {}
    }
}

fn paste_text(buffer: &mut String, text: &str, limit: usize) {
    let room = limit.saturating_sub(buffer.chars().count());
    buffer.extend(text.chars().filter(|ch| !ch.is_control()).take(room));
}

/// Resolves a typed directory against the directory Graveyard was started in.
pub fn resolve_workspace(raw: &str, launch_dir: &Path) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("the directory is empty".to_owned());
    }
    if trimmed.chars().any(char::is_control) {
        return Err("the directory contains control characters".to_owned());
    }
    let home =
        || crate::runtime_env::home().map_err(|_| "the home directory is not set".to_owned());
    let expanded = if trimmed == "~" {
        home()?
    } else if let Some(rest) = trimmed.strip_prefix("~/") {
        home()?.join(rest)
    } else {
        PathBuf::from(trimmed)
    };
    let absolute = if expanded.is_absolute() {
        expanded
    } else {
        launch_dir.join(expanded)
    };
    let canonical = absolute
        .canonicalize()
        .map_err(|_| format!("not a directory: {}", absolute.display()))?;
    if !canonical.is_dir() {
        return Err(format!("not a directory: {}", canonical.display()));
    }
    Ok(canonical)
}
