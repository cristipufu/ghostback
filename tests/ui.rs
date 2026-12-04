//! Sidebar tests: the state machine, the renderer and the input parser. The
//! effects are tested in `effects.rs`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use graveyard::acpee::{Subagent, Teardown};
use graveyard::sessions::Agent;
use graveyard::ui::canvas::{Canvas, Hit, text_width};
use graveyard::ui::input::{Event, Key, Parser};
use graveyard::ui::model::{Coordinator, Snapshot, Status, Viewport};
use graveyard::ui::state::{AppState, Effect, GridLayout, LaunchRequest, Mode, resolve_workspace};
use graveyard::ui::{demo, render};
use std::path::PathBuf;
use uuid::Uuid;

fn key(event: Key) -> Event {
    Event::Key(event)
}

fn ch(c: char) -> Event {
    Event::Key(Key::Char(c))
}

fn no_hit(_: u16) -> Option<Hit> {
    None
}

fn state() -> AppState {
    let mut state = AppState::new(PathBuf::from("/"), GridLayout::Single, Agent::Claude);
    state.apply_snapshot(demo::snapshot());
    state
}

fn press(state: &mut AppState, events: &[Event]) -> Vec<Effect> {
    events
        .iter()
        .filter_map(|event| state.handle(event.clone(), no_hit))
        .collect()
}

fn frame(state: &mut AppState, width: u16, height: u16) -> (Canvas, String) {
    let mut canvas = Canvas::new(width, height);
    render::render(state, &mut canvas);
    let text = canvas.render_plain();
    (canvas, text)
}

fn row(index: u8, project: &str, status: Status) -> Coordinator {
    Coordinator {
        key: Uuid::from_u128(u128::from(index)).to_string(),
        agent: Agent::Claude,
        project: project.into(),
        cwd: PathBuf::from("/code").join(project),
        branch: None,
        status,
        detail: String::new(),
        since: None,
        session_id: None,
        viewport: None,
        running: true,
        created_at: i64::from(index),
        workers: Vec::new(),
        held_by: Vec::new(),
    }
}

// ---- state machine ---------------------------------------------------------

#[test]
fn selection_follows_the_session_not_the_row_number() {
    let mut state = state();
    assert_eq!(state.selected().unwrap().project, "api-gateway");
    press(&mut state, &[ch('j'), ch('j')]);
    let chosen = state.selected().unwrap().key.clone();
    assert_eq!(state.selected().unwrap().project, "mobile-app");
    // A refresh that removes an earlier row must not move the selection to another session.
    let mut next = demo::snapshot();
    next.coordinators.remove(0);
    state.apply_snapshot(next);
    assert_eq!(state.selected.as_deref(), Some(chosen.as_str()));
    // When the selected session goes away, the row that took its place is selected.
    // It was the second row of the list on screen, so the second row stays selected.
    let mut next = demo::snapshot();
    next.coordinators.retain(|c| c.key != chosen);
    state.apply_snapshot(next);
    assert_eq!(state.selected().unwrap().project, "billing");
}

#[test]
fn movement_stops_at_the_ends_and_jumps_to_them() {
    let mut state = state();
    press(&mut state, &[ch('k'), key(Key::Up)]);
    assert_eq!(state.selected().unwrap().project, "api-gateway");
    press(&mut state, &[ch('G')]);
    assert_eq!(state.selected().unwrap().project, "edge-router");
    press(&mut state, &[ch('j'), key(Key::PageDown)]);
    assert_eq!(state.selected().unwrap().project, "edge-router");
    press(&mut state, &[key(Key::Home)]);
    assert_eq!(state.selected().unwrap().project, "api-gateway");
}

fn subagent(name: &str, status: &str, tool: Option<&str>, thought: Option<&str>) -> Subagent {
    Subagent {
        id: name.into(),
        coordinator_key: Uuid::from_u128(1).to_string(),
        name: name.into(),
        profile_id: "codex".into(),
        role: "builder".into(),
        status: status.into(),
        cwd: "/code".into(),
        current_tool: tool.map(str::to_owned),
        last_line: thought.map(str::to_owned),
        waiting: false,
        model: None,
        effort: None,
    }
}

fn with_subagents(workers: Vec<Subagent>) -> AppState {
    let mut coordinator = row(1, "culprit", Status::Working);
    coordinator.workers = workers;
    let mut state = AppState::new(PathBuf::from("/"), GridLayout::Single, Agent::Claude);
    state.apply_snapshot(Snapshot {
        coordinators: vec![coordinator],
        notices: Vec::new(),
    });
    state
}

/// Where the subagent called `name` starts: the index of its first line, and
/// that line from its mark on.
fn subagent_row(text: &str, name: &str) -> (usize, String) {
    text.lines()
        .enumerate()
        .find_map(|(index, line)| {
            // Three columns in: the mark, a space, the name.
            let row = line.strip_prefix("   ")?;
            let after_mark: String = row.chars().skip(2).collect();
            let named = after_mark == name || after_mark.starts_with(&format!("{name} "));
            (named && !row.starts_with(' ')).then(|| (index, row.trim_end().to_owned()))
        })
        .unwrap_or_else(|| panic!("no row for {name}:\n{text}"))
}

/// The mark in front of the subagent called `name`.
fn mark(text: &str, name: &str) -> char {
    subagent_row(text, name).1.chars().next().unwrap()
}

/// The line under the subagent called `name`.
fn under(text: &str, name: &str) -> String {
    let (at, _) = subagent_row(text, name);
    text.lines().nth(at + 1).unwrap().trim().to_owned()
}

#[test]
fn the_line_under_a_subagent_says_what_it_is_doing() {
    let mut asking = subagent("f", "running_turn", Some("cargo build"), None);
    asking.waiting = true;
    let mut state = with_subagents(vec![
        subagent(
            "a",
            "running_turn",
            Some("cargo test --locked -p culprit"),
            Some("Planning"),
        ),
        subagent("b", "running_turn", None, Some("Reading the journal")),
        subagent("c", "running_turn", None, None),
        subagent("d", "idle", None, Some("Done earlier")),
        subagent("e", "spawning", None, None),
        asking,
        subagent("g", "awaiting_interrupt", None, None),
        subagent("h", "failed", None, None),
    ]);
    let (_, text) = frame(&mut state, 44, 32);
    // The tool it is running wins, and it has the line to itself.
    assert_eq!(
        under(&text, "a"),
        "cargo test --locked -p culprit",
        "{text}"
    );
    // Between tools, its last thought. With neither, its state in plain
    // words, never the raw status.
    assert_eq!(under(&text, "b"), "Reading the journal", "{text}");
    assert_eq!(under(&text, "c"), "thinking", "{text}");
    assert_eq!(under(&text, "d"), "idle", "{text}");
    assert_eq!(under(&text, "e"), "starting", "{text}");
    // One that needs an answer says so, whatever it was running.
    assert_eq!(under(&text, "f"), "waiting", "{text}");
    assert_eq!(under(&text, "g"), "waiting", "{text}");
    assert_eq!(under(&text, "h"), "failed", "{text}");
    assert!(!text.contains("running_turn"), "{text}");
    assert!(!text.contains("awaiting_interrupt"), "{text}");
}

#[test]
fn a_subagent_has_the_marks_of_a_coordinator() {
    let mut asking = subagent("asking", "running_turn", Some("cargo build"), None);
    asking.waiting = true;
    let mut state = with_subagents(vec![
        subagent("working", "running_turn", None, None),
        subagent("starting", "spawning", None, None),
        subagent("resting", "idle", None, None),
        asking,
        subagent("stuck", "awaiting_interrupt", None, None),
        subagent("broken", "failed", None, None),
    ]);
    let (_, text) = frame(&mut state, 34, 26);
    // In a turn it spins, like the coordinator above it.
    let spinner = text.lines().nth(2).unwrap().chars().nth(1).unwrap();
    assert_eq!(mark(&text, "working"), spinner, "{text}");
    assert_eq!(mark(&text, "starting"), spinner, "{text}");
    // Between turns it rests. This is how "is anyone working?" is read.
    assert_eq!(mark(&text, "resting"), '·', "{text}");
    assert_eq!(mark(&text, "asking"), '◆', "{text}");
    assert_eq!(mark(&text, "stuck"), '◆', "{text}");
    assert_eq!(mark(&text, "broken"), '▲', "{text}");
    // No tree is drawn; the step in says whose they are.
    for branch in ['├', '│', '└'] {
        assert!(!text.contains(branch), "{text}");
    }
    // The spinner moves while a subagent is in a turn, even under a
    // coordinator that is itself at rest.
    assert!(render::animating(&state));
    let mut resting = with_subagents(vec![subagent("resting", "idle", None, None)]);
    resting.snapshot.coordinators[0].status = Status::Idle;
    assert!(!render::animating(&resting));
    resting.snapshot.coordinators[0].workers[0].status = "running_turn".into();
    assert!(render::animating(&resting));
}

#[test]
fn a_subagent_shows_its_role_beside_its_name() {
    let role = |name: &str, role: &str| {
        let mut worker = subagent(name, "idle", None, None);
        worker.role = role.into();
        worker
    };
    let mut state = with_subagents(vec![
        role("b-2.1a-error-locator-foundation", "builder"),
        role("r-2.1a-error-locator-foundation", "reviewer"),
        role("second-opinion", "advisor"),
        role("b-0.99-a-name-longer-than-the-sidebar", "custom"),
        role("from-an-acpee-that-names-no-role", "worker"),
        role("oddly-cast", "a-role-far-too-long-to-sit-beside-a-name"),
    ]);
    let (_, text) = frame(&mut state, 34, 26);
    let row = |name: &str| subagent_row(&text, name).1;
    // Two subagents on one task differ by a letter. The role is always
    // there to tell them apart, and the name is cut to make room for it.
    assert_eq!(
        row("b-2.1a-error-locato…"),
        "· b-2.1a-error-locato… builder",
        "{text}"
    );
    assert_eq!(
        row("r-2.1a-error-locat…"),
        "· r-2.1a-error-locat… reviewer",
        "{text}"
    );
    assert_eq!(
        row("second-opinion"),
        "· second-opinion       advisor",
        "{text}"
    );
    // `custom` says nothing, and neither does a missing role: the name has the line.
    assert_eq!(
        row("b-0.99-a-name-longer-than-t…"),
        "· b-0.99-a-name-longer-than-t…",
        "{text}"
    );
    assert_eq!(
        row("from-an-acpee-that-names-no…"),
        "· from-an-acpee-that-names-no…",
        "{text}"
    );
    // A role too long to leave room for a name is not drawn at all.
    assert_eq!(row("oddly-cast"), "· oddly-cast", "{text}");
    assert!(text.lines().all(|line| text_width(line) <= 34), "{text}");
    // A pane too narrow for both keeps the name.
    let (_, narrow) = frame(&mut state, 26, 22);
    assert!(!narrow.contains("reviewer"), "{narrow}");
    assert!(narrow.contains("r-2.1a-error-locato…"), "{narrow}");
    assert!(
        narrow.lines().all(|line| text_width(line) <= 26),
        "{narrow}"
    );
}

fn known(workspaces: usize, uncommitted: usize, unchecked: usize) -> Option<Teardown> {
    Some(Teardown {
        workspaces,
        uncommitted,
        unchecked,
        started: true,
        ..Default::default()
    })
}

#[test]
fn the_close_question_says_what_acpee_found() {
    let mut state = state();
    // billing has two subagents. The question is on screen at once, and says
    // it is still asking acpee about their work.
    press(&mut state, &[ch('j'), ch('x')]);
    let billing = state.selected.clone().unwrap();
    assert_eq!(state.preview_request.take(), Some(billing.clone()));
    let (_, text) = frame(&mut state, 34, 22);
    let tail = |text: &str| -> Vec<String> {
        let lines: Vec<&str> = text.lines().collect();
        let at = lines
            .iter()
            .position(|line| line.contains("close billing?"))
            .unwrap();
        lines[at..]
            .iter()
            .map(|line| line.trim().to_owned())
            .collect()
    };
    assert_eq!(
        tail(&text),
        [
            "close billing?",
            "its 2 subagents go with it",
            "checking their work…",
            "y stops it   any key keeps it"
        ]
    );
    // An answer about another coordinator is not this question's answer.
    state.answer_preview("someone-else", known(5, 5, 0));
    assert!(frame(&mut state, 34, 22).1.contains("checking their work…"));

    for (answer, line) in [
        (known(2, 2, 0), Some("2 have uncommitted work")),
        (known(2, 1, 1), Some("1 has uncommitted work")),
        (known(2, 0, 1), Some("1 could not be checked")),
        (known(2, 0, 0), Some("nothing uncommitted")),
        // acpee could not say: nothing is claimed either way.
        (None, None),
    ] {
        state.answer_preview(&billing, answer.clone());
        let (_, text) = frame(&mut state, 34, 22);
        let shown = tail(&text);
        match line {
            Some(line) => assert_eq!(shown[2], line, "{answer:?}\n{text}"),
            None => assert_eq!(shown.len(), 3, "{text}"),
        }
        assert_eq!(shown.last().unwrap(), "y stops it   any key keeps it");
        assert!(text.lines().all(|line| text_width(line) <= 34), "{text}");
    }
    // Only y closes it, whatever the answer was.
    assert_eq!(press(&mut state, &[ch('y')]), [Effect::Close(billing)]);
}

#[test]
fn a_coordinator_without_subagents_still_hears_about_leftover_work() {
    let mut state = state();
    // api-gateway shows no subagents, so nothing is said while acpee is asked.
    press(&mut state, &[ch('x')]);
    let gateway = state.selected.clone().unwrap();
    let (_, text) = frame(&mut state, 34, 22);
    assert!(
        text.contains("close api-gateway?") && !text.contains("checking"),
        "{text}"
    );
    // A worktree left by a subagent that is gone can still hold work.
    state.answer_preview(&gateway, known(2, 2, 0));
    let (_, text) = frame(&mut state, 34, 22);
    assert!(text.contains("uncommitted work in 2 worktrees"), "{text}");
    state.answer_preview(&gateway, known(1, 1, 0));
    assert!(
        frame(&mut state, 34, 22)
            .1
            .contains("uncommitted work in 1 worktree\n")
    );
    // Twelve of them still fit the sidebar.
    state.answer_preview(&gateway, known(12, 12, 0));
    let (_, text) = frame(&mut state, 34, 22);
    assert!(text.contains("uncommitted work in 12 worktrees"), "{text}");
    state.answer_preview(&gateway, known(12, 0, 12));
    let (_, text) = frame(&mut state, 34, 22);
    assert!(text.contains("could not check 12 worktrees"), "{text}");
    // Nothing of acpee's there: the plain question.
    state.answer_preview(&gateway, known(0, 0, 0));
    let (_, text) = frame(&mut state, 34, 22);
    assert!(!text.contains("uncommitted"), "{text}");
    press(&mut state, &[key(Key::Escape)]);

    // The demo asks acpee nothing.
    let mut demo = self::state();
    demo.demo = true;
    press(&mut demo, &[ch('x')]);
    assert_eq!(
        (demo.preview_request.clone(), demo.preview.clone()),
        (None, None)
    );
}

#[test]
fn subagents_stay_on_screen_while_acpee_does_not_answer() {
    use graveyard::ui::model::{WORKERS_GRACE, WorkerMemory};
    use std::time::{Duration, Instant};
    let with = |names: &[&str]| {
        let mut coordinator = row(1, "culprit", Status::Working);
        coordinator.workers = names
            .iter()
            .map(|name| subagent(name, "running_turn", None, None))
            .collect();
        Snapshot {
            coordinators: vec![coordinator],
            notices: Vec::new(),
        }
    };
    let names = |snapshot: &Snapshot| -> Vec<String> {
        snapshot.coordinators[0]
            .workers
            .iter()
            .map(|worker| worker.name.clone())
            .collect()
    };
    let key = with(&[]).coordinators[0].key.clone();
    let unread = [key];
    let start = Instant::now();
    let mut memory = WorkerMemory::default();

    // A good read is shown as it is.
    let mut shown = with(&["a", "b"]);
    memory.settle(&mut shown, None, Some(&[]), start);
    assert_eq!(names(&shown), ["a", "b"]);

    // acpee is asked and does not answer: the rows stay as they were. This is
    // the moment an upgrade replaces acpee, or a read that ran out of time.
    let mut next = with(&[]);
    memory.settle(
        &mut next,
        Some(&shown),
        Some(&unread),
        start + Duration::from_secs(4),
    );
    assert_eq!(names(&next), ["a", "b"]);
    assert!(next.notices.is_empty());
    // A pass that does not ask acpee carries them too.
    let mut between = with(&[]);
    memory.settle(
        &mut between,
        Some(&next),
        None,
        start + Duration::from_secs(6),
    );
    assert_eq!(names(&between), ["a", "b"]);

    // It answers again: what it says replaces what was remembered.
    let mut back = with(&["a", "b", "c"]);
    memory.settle(
        &mut back,
        Some(&between),
        Some(&[]),
        start + Duration::from_secs(8),
    );
    assert_eq!(names(&back), ["a", "b", "c"]);
    // An answer that says there are none is believed at once.
    let mut none = with(&[]);
    memory.settle(
        &mut none,
        Some(&back),
        Some(&[]),
        start + Duration::from_secs(12),
    );
    assert!(names(&none).is_empty());

    // Silence that lasts is not shown as live rows for ever. They go, and a
    // notice says why, on every pass, whether acpee was asked or not.
    let failing = start + Duration::from_secs(20);
    let mut kept = with(&[]);
    memory.settle(&mut kept, Some(&back), Some(&unread), failing);
    assert_eq!(names(&kept), ["a", "b", "c"]);
    let mut almost = with(&[]);
    memory.settle(
        &mut almost,
        Some(&kept),
        Some(&unread),
        failing + WORKERS_GRACE - Duration::from_secs(1),
    );
    assert_eq!(names(&almost), ["a", "b", "c"]);
    for unread in [Some(&unread[..]), None] {
        let mut late = with(&[]);
        memory.settle(&mut late, Some(&almost), unread, failing + WORKERS_GRACE);
        assert!(names(&late).is_empty());
        assert_eq!(late.notices, ["culprit: no answer from acpee"]);
    }
    // The first answer after that clears it.
    let mut again = with(&["a"]);
    memory.settle(
        &mut again,
        Some(&almost),
        Some(&[]),
        failing + WORKERS_GRACE + Duration::from_secs(2),
    );
    assert_eq!(names(&again), ["a"]);
    assert!(again.notices.is_empty());
}

#[test]
fn many_subagents_fit_any_pane_height() {
    let workers: Vec<Subagent> = (0..8)
        .map(|index| {
            let mut worker = subagent(
                &format!("b-0.{index}-a-builder"),
                "running_turn",
                Some("cargo test --locked -p culprit"),
                None,
            );
            worker.model = Some("gpt-6.2-astra".into());
            worker.effort = Some("xhigh".into());
            worker
        })
        .collect();
    let mut state = with_subagents(workers);
    // Each subagent takes three lines: 25 lines in all. Every pane height
    // draws, from one too short for anything to one with room to spare.
    for height in 1..=40 {
        for width in [20, 24, 28, 34, 60] {
            let (_, text) = frame(&mut state, width, height);
            assert!(
                text.lines()
                    .all(|line| text_width(line) <= usize::from(width)),
                "{width}x{height}:\n{text}"
            );
        }
    }
    let (_, text) = frame(&mut state, 34, 40);
    for index in 0..8 {
        assert!(text.contains(&format!("b-0.{index}-a-builder")), "{text}");
    }
    assert_eq!(text.matches("gpt-6.2-astra · xhigh").count(), 8, "{text}");
    // A short pane shows the top of the list and keeps its footer.
    let (_, short) = frame(&mut state, 34, 12);
    assert!(short.contains("b-0.0-a-builder"), "{short}");
    assert!(!short.contains("b-0.7-a-builder"), "{short}");
    assert!(short.contains("n new"), "{short}");
}

#[test]
fn closing_says_when_subagents_go_with_it() {
    let mut state = state();
    // api-gateway has no subagents: the question is the same as ever.
    press(&mut state, &[ch('x')]);
    let (_, text) = frame(&mut state, 34, 22);
    assert!(text.contains("close api-gateway?"), "{text}");
    assert!(!text.contains("with it"), "{text}");
    press(&mut state, &[key(Key::Escape)]);
    // billing has two.
    press(&mut state, &[ch('j'), ch('x')]);
    let (_, text) = frame(&mut state, 34, 22);
    assert!(text.contains("close billing?"), "{text}");
    assert!(text.contains("its 2 subagents go with it"), "{text}");
    assert!(text.contains("y stops it"), "{text}");
    assert!(text.lines().all(|line| text_width(line) <= 34), "{text}");
}

#[test]
fn enter_opens_a_map_of_the_grid_to_pick_a_pane() {
    let place = |key: &str, cursor: usize| Mode::Place {
        key: key.to_owned(),
        cursor,
    };
    let mut state = state();
    state.layout = GridLayout::Grid2x2;
    let api = state.selected.clone().unwrap();
    // It is on screen already: the cursor starts on its own pane, and Enter
    // there focuses it.
    assert!(press(&mut state, &[key(Key::Enter)]).is_empty());
    assert_eq!(state.mode, place(&api, 0));
    let (_, text) = frame(&mut state, 34, 22);
    assert!(text.contains("where does api-gateway go?"), "{text}");
    assert!(text.contains("↵ focus it"), "{text}");
    assert_eq!(
        press(&mut state, &[key(Key::Enter)]),
        [Effect::Show(api.clone())]
    );
    assert_eq!(state.mode, Mode::Normal);
    // One to the right is billing, so the two would trade places.
    press(&mut state, &[key(Key::Enter), key(Key::Right)]);
    let (_, text) = frame(&mut state, 34, 22);
    assert!(text.contains("↵ swap with billing"), "{text}");
    // A coordinator that is on screen can only trade places: the cursor does
    // not go past the panes that exist.
    press(
        &mut state,
        &[key(Key::Down), key(Key::Right), key(Key::Right)],
    );
    assert_eq!(state.mode, place(&api, 1));
    assert_eq!(
        press(&mut state, &[key(Key::Enter)]),
        [Effect::Place {
            key: api.clone(),
            slot: 1
        }]
    );

    // A hidden one starts on the first free pane. It can take that pane or
    // replace what is in another.
    press(&mut state, &[ch('j'), ch('j')]);
    let mobile = state.selected.clone().unwrap();
    assert_eq!(state.selected().unwrap().project, "mobile-app");
    press(&mut state, &[key(Key::Enter)]);
    assert_eq!(state.mode, place(&mobile, 2));
    let (_, text) = frame(&mut state, 34, 22);
    assert!(text.contains("↵ put it here"), "{text}");
    press(&mut state, &[key(Key::Up)]);
    let (_, text) = frame(&mut state, 34, 22);
    assert!(text.contains("↵ replace api-gateway"), "{text}");
    assert!(text.lines().all(|line| text_width(line) <= 34), "{text}");
    // A pane can only be added after the last one.
    press(&mut state, &[key(Key::Down), key(Key::Right)]);
    assert_eq!(state.mode, place(&mobile, 2));
    assert_eq!(
        press(&mut state, &[key(Key::Enter)]),
        [Effect::Place {
            key: mobile.clone(),
            slot: 2
        }]
    );
    // A digit picks a pane directly. Escape leaves without doing anything.
    press(&mut state, &[key(Key::Enter)]);
    assert_eq!(
        press(&mut state, &[ch('1')]),
        [Effect::Place {
            key: mobile.clone(),
            slot: 0
        }]
    );
    press(&mut state, &[key(Key::Enter)]);
    assert!(press(&mut state, &[key(Key::Escape)]).is_empty());
    assert_eq!(state.mode, Mode::Normal);
    // The map of a 4×4 grid fits a narrow pane.
    state.layout = GridLayout::Grid4x4;
    press(&mut state, &[key(Key::Enter)]);
    let (_, text) = frame(&mut state, 22, 24);
    assert!(text.lines().all(|line| text_width(line) <= 22), "{text}");
    // Something that is not running has no pane to pick: Enter says so instead.
    press(&mut state, &[key(Key::Escape), ch('G')]);
    let failed = state.selected.clone().unwrap();
    assert_eq!(
        press(&mut state, &[key(Key::Enter)]),
        [Effect::Show(failed)]
    );
}

#[test]
fn every_action_names_its_session_by_key() {
    let mut state = state();
    let first = state.selected.clone().unwrap();
    // With one pane there is nothing to pick: Enter shows it.
    state.layout = GridLayout::Single;
    assert_eq!(
        press(&mut state, &[key(Key::Enter)]),
        [Effect::Show(first.clone())]
    );
    state.layout = GridLayout::Grid2x2;
    assert_eq!(
        press(&mut state, &[ch('3')]),
        [Effect::Place {
            key: first.clone(),
            slot: 2
        }]
    );
    assert_eq!(press(&mut state, &[ch('h')]), [Effect::Hide(first.clone())]);
    assert_eq!(
        press(&mut state, &[ch('m')]),
        [Effect::Grid(GridLayout::Grid3x3)]
    );
    // The size shows at once, so a second press moves on instead of repeating it.
    assert_eq!(state.layout, GridLayout::Grid3x3);
    assert_eq!(
        press(&mut state, &[ch('m')]),
        [Effect::Grid(GridLayout::Grid4x4)]
    );
    state.layout = GridLayout::Grid2x2;
    // A slot the grid does not have is refused with a reason, not sent to the worker.
    assert!(press(&mut state, &[ch('9')]).is_empty());
    assert!(state.toast.as_ref().unwrap().text.contains("no slot 9"));
}

#[test]
fn closing_asks_first_and_only_y_confirms() {
    let mut state = state();
    let target = state.selected.clone().unwrap();
    assert!(press(&mut state, &[ch('x')]).is_empty());
    assert_eq!(state.mode, Mode::ConfirmClose(target.clone()));
    // Any other key, including Enter, keeps the session.
    assert!(press(&mut state, &[key(Key::Enter)]).is_empty());
    assert_eq!(state.mode, Mode::Normal);
    assert_eq!(
        press(&mut state, &[ch('x'), ch('y')]),
        [Effect::Close(target)]
    );
    // If the session disappears while the question is open, the question goes too.
    press(&mut state, &[ch('x')]);
    state.apply_snapshot(Snapshot::default());
    assert_eq!(state.mode, Mode::Normal);
}

#[test]
fn pasted_text_is_never_run_as_commands() {
    let mut state = state();
    let before = state.selected.clone();
    let effects = press(&mut state, &[Event::Paste("exit\nxy q n m".into())]);
    assert!(effects.is_empty());
    assert_eq!(state.mode, Mode::Normal);
    assert_eq!(state.selected, before);
    assert!(!state.quit);
    // In a text field a paste is text.
    press(&mut state, &[ch('/'), Event::Paste("bil\nling".into())]);
    assert_eq!(state.filter, "billing");
}

#[test]
fn the_filter_narrows_the_list_and_escape_clears_it() {
    let mut state = state();
    press(&mut state, &[ch('/'), ch('g'), ch('r'), ch('o'), ch('k')]);
    assert_eq!(state.mode, Mode::Filter);
    let visible: Vec<&str> = state.visible().iter().map(|c| c.project.as_str()).collect();
    assert_eq!(visible, ["infra-k8s"]);
    assert_eq!(state.selected().unwrap().project, "infra-k8s");
    // Keys typed into the filter are text, not commands.
    assert!(press(&mut state, &[ch('x'), ch('q')]).is_empty());
    assert!(!state.quit);
    press(&mut state, &[key(Key::Ctrl('u')), key(Key::Enter)]);
    assert_eq!(state.mode, Mode::Normal);
    press(
        &mut state,
        &[ch('/'), ch('z'), key(Key::Enter), key(Key::Escape)],
    );
    assert!(state.filter.is_empty());
    assert_eq!(state.visible().len(), 5);
}

#[test]
fn next_waiting_cycles_through_what_needs_a_person() {
    let mut state = state();
    press(&mut state, &[ch('j')]);
    let effects = press(&mut state, &[ch('u')]);
    assert_eq!(state.selected().unwrap().project, "edge-router");
    assert!(matches!(&effects[..], [Effect::Show(_)]));
    press(&mut state, &[ch(' ')]);
    assert_eq!(state.selected().unwrap().project, "api-gateway");
    state.apply_snapshot(Snapshot {
        coordinators: vec![row(1, "quiet", Status::Working)],
        notices: Vec::new(),
    });
    assert!(press(&mut state, &[ch('u')]).is_empty());
    assert!(state.toast.as_ref().unwrap().text.contains("nobody"));
}

#[test]
fn a_new_coordinator_starts_with_the_last_agent_in_the_launch_directory() {
    let root = tempfile::tempdir().unwrap();
    let here = root.path().canonicalize().unwrap();
    std::fs::create_dir(here.join("sub")).unwrap();
    let mut state = AppState::new(here.clone(), GridLayout::Single, Agent::Codex);
    state.apply_snapshot(Snapshot::default());
    // n then Enter starts an agent, never a bare shell.
    assert_eq!(
        press(&mut state, &[ch('n'), key(Key::Enter)]),
        [Effect::Launch(LaunchRequest {
            agent: Agent::Codex,
            cwd: here.clone()
        })]
    );
    // Arrows and digits choose the agent; the choice is remembered.
    let launched = press(&mut state, &[ch('n'), key(Key::Right), key(Key::Enter)]);
    assert!(matches!(&launched[..], [Effect::Launch(request)] if request.agent == Agent::Agy));
    assert_eq!(state.last_agent, Agent::Agy);
    let launched = press(&mut state, &[ch('n'), ch('1'), key(Key::Enter)]);
    assert!(matches!(&launched[..], [Effect::Launch(request)] if request.agent == Agent::Claude));
    // e edits the directory, relative to where graveyard was started.
    let mut events = vec![ch('n'), ch('e'), key(Key::Ctrl('u'))];
    events.extend("sub".chars().map(ch));
    events.extend([key(Key::Enter), key(Key::Enter)]);
    let launched = press(&mut state, &events);
    assert!(matches!(&launched[..], [Effect::Launch(request)] if request.cwd == here.join("sub")));
    // A directory that does not exist is refused and stays editable.
    let mut events = vec![ch('n'), ch('e'), key(Key::Ctrl('u'))];
    events.extend("nope".chars().map(ch));
    events.push(key(Key::Enter));
    assert!(press(&mut state, &events).is_empty());
    assert!(matches!(&state.mode, Mode::New(form) if form.editing_dir));
    assert!(state.toast.as_ref().unwrap().error);
    press(&mut state, &[key(Key::Escape), key(Key::Escape)]);
    assert_eq!(state.mode, Mode::Normal);
}

#[test]
fn retry_applies_only_to_failed_or_saved_sessions() {
    let mut state = state();
    assert!(press(&mut state, &[ch('r')]).is_empty());
    press(&mut state, &[ch('G')]);
    let failed = state.selected.clone().unwrap();
    assert_eq!(press(&mut state, &[ch('r')]), [Effect::Retry(failed)]);
}

#[test]
fn a_click_selects_and_a_second_click_shows() {
    let mut state = state();
    let target = state.snapshot.coordinators[2].key.clone();
    let hit = |row: u16| (row == 7).then(|| Hit::Coordinator(target.clone()));
    assert!(state.handle(Event::Click { col: 3, row: 7 }, hit).is_none());
    assert_eq!(state.selected.as_deref(), Some(target.as_str()));
    assert_eq!(
        state.handle(Event::Click { col: 3, row: 7 }, hit),
        Some(Effect::Show(target.clone()))
    );
    // A click on nothing does nothing.
    assert!(state.handle(Event::Click { col: 3, row: 1 }, hit).is_none());
    assert_eq!(state.selected.as_deref(), Some(target.as_str()));
}

#[test]
fn the_demo_never_asks_for_an_effect() {
    let mut state = state();
    state.demo = true;
    let effects = press(
        &mut state,
        &[
            key(Key::Enter),
            ch('1'),
            ch('h'),
            ch('m'),
            ch('u'),
            ch('x'),
            ch('y'),
            ch('n'),
            key(Key::Enter),
            ch('G'),
            ch('r'),
        ],
    );
    assert!(effects.is_empty());
    assert!(state.toast.as_ref().unwrap().text.contains("demo"));
}

#[test]
fn a_refresh_reports_who_just_started_waiting() {
    let mut state = AppState::new(PathBuf::from("/"), GridLayout::Single, Agent::Claude);
    let working = Snapshot {
        coordinators: vec![
            row(1, "api", Status::Working),
            row(2, "web", Status::Waiting),
        ],
        notices: Vec::new(),
    };
    // The first snapshot is not news.
    assert!(state.apply_snapshot(working).is_empty());
    let mut next = Snapshot {
        coordinators: vec![
            row(1, "api", Status::Waiting),
            row(2, "web", Status::Waiting),
        ],
        notices: Vec::new(),
    };
    assert_eq!(state.apply_snapshot(next.clone()), ["api"]);
    // Still waiting is not announced again.
    assert!(state.apply_snapshot(next.clone()).is_empty());
    next.coordinators.push(row(3, "new", Status::Waiting));
    assert!(state.apply_snapshot(next).is_empty());
}

#[test]
fn quitting_and_help() {
    let mut state = state();
    press(&mut state, &[ch('?')]);
    assert_eq!(state.mode, Mode::Help);
    press(&mut state, &[ch('q')]);
    assert_eq!(state.mode, Mode::Normal);
    assert!(!state.quit);
    press(&mut state, &[ch('q')]);
    assert!(state.quit);
    let mut state = self::state();
    press(&mut state, &[ch('x'), key(Key::Ctrl('c'))]);
    assert!(state.quit);
}

#[test]
fn grid_layouts_parse_fit_and_cycle() {
    for layout in GridLayout::ALL {
        assert_eq!(GridLayout::parse(layout.label()), Some(layout));
        let (rows, cols) = layout.dimensions();
        assert_eq!(layout.cells(), usize::from(rows) * usize::from(cols));
    }
    assert_eq!(GridLayout::fitting(0), GridLayout::Single);
    assert_eq!(GridLayout::fitting(2), GridLayout::TwoCols);
    assert_eq!(GridLayout::fitting(3), GridLayout::Grid2x2);
    assert_eq!(GridLayout::fitting(10), GridLayout::Grid4x4);
    assert_eq!(GridLayout::fitting(40), GridLayout::Grid4x4);
    assert_eq!(GridLayout::Grid3x3.next(), GridLayout::Grid4x4);
    assert_eq!(GridLayout::Grid4x4.next(), GridLayout::Single);
    assert_eq!(GridLayout::Grid4x4.cells(), 16);
    assert_eq!(GridLayout::parse("5×5"), None);
}

#[test]
fn a_typed_directory_resolves_against_the_launch_directory() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().canonicalize().unwrap();
    std::fs::create_dir(base.join("repo")).unwrap();
    std::fs::write(base.join("file"), "").unwrap();
    assert_eq!(resolve_workspace("repo", &base).unwrap(), base.join("repo"));
    assert_eq!(
        resolve_workspace(" ./repo/../repo ", &base).unwrap(),
        base.join("repo")
    );
    assert_eq!(
        resolve_workspace(base.join("repo").to_str().unwrap(), &PathBuf::from("/")).unwrap(),
        base.join("repo")
    );
    for bad in ["", "  ", "missing", "file", "re\npo"] {
        assert!(resolve_workspace(bad, &base).is_err(), "{bad:?}");
    }
}

// ---- rendering -------------------------------------------------------------

#[test]
fn the_sidebar_fits_a_narrow_pane_without_cutting_its_own_text() {
    let mut state = state();
    let (_, text) = frame(&mut state, 32, 22);
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines.iter().all(|line| text_width(line) <= 32), "{text}");
    assert!(lines[0].starts_with(" graveyard"));
    assert!(lines[0].ends_with("1 waiting"));
    // Names are whole; the footer hint is whole.
    for name in [
        "api-gateway",
        "billing",
        "mobile-app",
        "infra-k8s",
        "edge-router",
    ] {
        assert!(text.contains(name), "{name} missing:\n{text}");
    }
    assert_eq!(
        lines.last().unwrap().trim(),
        "n new  ↵ show  x close  ? keys"
    );
    // The selected row shows its slot number; hidden rows show none.
    assert!(lines[2].starts_with("▌◆ api-gateway"));
    assert!(lines[2].ends_with(" 1"));
    // Subagents sit one step in under their coordinator, three lines each:
    // mark, name and role; what it is doing; what it runs with. billing is
    // not selected here, and nothing about its subagents is held back.
    let rows: Vec<&str> = lines[6..12].iter().map(|line| line.trim_end()).collect();
    assert_eq!(
        rows,
        [
            "   ⠋ webhooks           builder",
            "     Edit src/webhooks.rs",
            "     codex · gpt-5.4 · high",
            "   ◆ webhooks          reviewer",
            "     waiting",
            "     claude · Opus 5.5 · max",
        ],
        "{text}"
    );
}

#[test]
fn a_row_reads_the_same_selected_or_not() {
    let mut state = state();
    // Without the selection bar, every frame is the same text: moving through
    // the list never adds a line, removes one, or shifts a row.
    let plain = |state: &mut AppState| frame(state, 34, 30).1.replace('▌', " ");
    let first = plain(&mut state);
    for _ in 0..4 {
        press(&mut state, &[ch('j')]);
        assert_eq!(plain(&mut state), first);
    }
    // A long status that is not a failure keeps to one line, cut, selected or not.
    let mut busy = row(1, "culprit", Status::Working);
    busy.detail = "running a command with a great many arguments to read".into();
    let mut state = AppState::new(PathBuf::from("/"), GridLayout::Single, Agent::Claude);
    state.apply_snapshot(Snapshot {
        coordinators: vec![busy],
        notices: Vec::new(),
    });
    let (_, text) = frame(&mut state, 34, 10);
    assert!(
        text.lines().nth(2).unwrap().starts_with("▌⠋ culprit"),
        "{text}"
    );
    assert_eq!(
        text.lines().nth(3).unwrap().trim_end(),
        "▌  running a command with a grea…",
        "{text}"
    );
    assert!(text.lines().nth(4).unwrap().trim().is_empty(), "{text}");
}

#[test]
fn what_a_subagent_runs_with_gives_up_the_agent_first() {
    let mut state = state();
    // A pane too narrow for agent, model and effort keeps model and effort,
    // and drops the role with the coordinator's own agent label.
    let (_, narrow) = frame(&mut state, 24, 30);
    assert!(
        narrow.lines().all(|line| text_width(line) <= 24),
        "{narrow}"
    );
    let (builder, row) = subagent_row(&narrow, "webhooks");
    assert_eq!(row, "⠋ webhooks", "{narrow}");
    let lines: Vec<&str> = narrow.lines().collect();
    assert_eq!(lines[builder + 1].trim(), "Edit src/webhooks…", "{narrow}");
    assert_eq!(lines[builder + 2].trim(), "gpt-5.4 · high", "{narrow}");
    assert_eq!(lines[builder + 5].trim(), "Opus 5.5 · max", "{narrow}");
    // With only an agent known, the line says that much. With nothing known
    // there is no line.
    let mut bare = subagent("bare", "idle", None, None);
    bare.profile_id = "agent".into();
    let mut state = with_subagents(vec![subagent("known", "idle", None, None), bare]);
    let (_, text) = frame(&mut state, 34, 12);
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    assert_eq!(
        lines[3..8],
        [
            "· known                builder",
            "idle",
            "codex",
            "· bare                 builder",
            "idle"
        ],
        "{text}"
    );
    assert!(lines[8].is_empty(), "{text}");
}

#[test]
fn a_failure_shows_its_whole_reason_without_being_selected() {
    let mut state = state();
    // edge-router failed and is not the selected row. Its reason is the one
    // text that has to be read in full, so it wraps wherever the selection is.
    assert_eq!(state.selected().unwrap().project, "api-gateway");
    let (_, text) = frame(&mut state, 32, 22);
    let squeezed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        squeezed.contains("Working directory is missing. Restore it, then retry."),
        "{text}"
    );
    assert!(!text.contains('…'), "{text}");
}

#[test]
fn help_confirmation_and_the_new_form_fit_32_columns() {
    let mut state = state();
    press(&mut state, &[ch('?')]);
    let (_, help) = frame(&mut state, 32, 22);
    assert!(!help.contains('…'), "help is cut:\n{help}");
    for line in [
        "j k  move",
        "a    hand to another agent",
        "x    close and stop",
        "1-9  put in that slot",
        "q    quit",
    ] {
        assert!(help.contains(line), "{line:?} missing:\n{help}");
    }
    press(&mut state, &[ch('q'), ch('x')]);
    let (_, confirm) = frame(&mut state, 32, 22);
    assert!(confirm.contains("close api-gateway?"));
    assert!(confirm.contains("y stops it   any key keeps it"));
    press(&mut state, &[key(Key::Escape), ch('n')]);
    let (_, form) = frame(&mut state, 32, 22);
    assert!(form.contains("new coordinator"));
    assert!(form.contains("claude codex agy opencode grok"));
    assert!(form.contains("↵ start  ←→ agent  e dir  esc"));
    for text in [&confirm, &form] {
        let tail: Vec<&str> = text.lines().rev().take(4).collect();
        assert!(tail.iter().all(|line| !line.contains('…')), "{text}");
    }
}

#[test]
fn double_width_text_never_pushes_a_row_past_the_pane() {
    let mut state = AppState::new(PathBuf::from("/"), GridLayout::Single, Agent::Claude);
    let mut wide = row(1, "日本語プロジェクト⚡名前が長い", Status::Waiting);
    wide.detail = "💬 返信を待っています。とても長い説明文です".into();
    wide.since = Some(graveyard::activity::now() - 75);
    state.apply_snapshot(Snapshot {
        coordinators: vec![wide],
        notices: Vec::new(),
    });
    for width in [24u16, 32, 47] {
        let (_, text) = frame(&mut state, width, 10);
        for line in text.lines() {
            assert!(
                text_width(line) <= usize::from(width),
                "{width}: {line:?} is {} columns",
                text_width(line)
            );
        }
        assert!(text.contains("1m"));
    }
}

#[test]
fn empty_loading_and_problem_states_say_what_to_do() {
    let mut state = AppState::new(PathBuf::from("/"), GridLayout::Single, Agent::Claude);
    let (_, loading) = frame(&mut state, 32, 12);
    assert!(loading.contains("loading"));
    state.apply_snapshot(Snapshot {
        coordinators: Vec::new(),
        notices: vec![graveyard::ui::model::WATCHER_DOWN.into()],
    });
    state.launch_dir = PathBuf::from("/srv/work/a-rather-long-directory-name/api-gateway");
    let (_, empty) = frame(&mut state, 34, 16);
    assert!(empty.contains("no coordinators yet"));
    // The one key that starts something, where it will start, and as what.
    assert!(empty.contains("n  new coordinator"), "{empty}");
    let place = empty
        .lines()
        .find(|line| line.trim_start().starts_with("in "))
        .unwrap();
    assert!(
        place.ends_with("api-gateway") && place.contains('…'),
        "{empty}"
    );
    assert!(empty.contains("as claude"), "{empty}");
    // Then the few keys that matter next, in two columns.
    assert!(
        empty.contains("↵  show") && empty.contains("h  hide"),
        "{empty}"
    );
    assert!(empty.lines().all(|line| text_width(line) <= 34), "{empty}");
    assert!(empty.contains("▲ watcher is not running"));
    // A narrow pane stacks the keys and still cuts nothing off the edge.
    let (_, narrow) = frame(&mut state, 22, 16);
    assert!(narrow.contains("n  new coordinator"), "{narrow}");
    assert!(
        narrow.lines().all(|line| text_width(line) <= 22),
        "{narrow}"
    );
    // A short pane shows what fits and does not draw over the footer.
    let (_, short) = frame(&mut state, 34, 8);
    assert!(short.contains("n  new coordinator"), "{short}");
    assert!(short.lines().last().unwrap().contains("n new"), "{short}");
    assert!(!empty.contains("No matching terminals"));
    let (_, tiny) = frame(&mut state, 12, 3);
    assert!(tiny.contains("too small"));
    // An error message wraps so it can be read in a narrow pane.
    state.toast(
        "the watcher could not be started: launchctl bootstrap failed with exit status 5",
        true,
    );
    let (_, toast) = frame(&mut state, 32, 12);
    let squeezed: String = toast.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(squeezed.contains("launchctl bootstrap failed"), "{toast}");
}

#[test]
fn a_long_list_scrolls_to_keep_the_selection_visible() {
    let mut state = AppState::new(PathBuf::from("/"), GridLayout::Single, Agent::Claude);
    state.apply_snapshot(Snapshot {
        coordinators: (1..=30)
            .map(|index| row(index, &format!("project-{index:02}"), Status::Idle))
            .collect(),
        notices: Vec::new(),
    });
    press(&mut state, &[ch('G')]);
    let (canvas, text) = frame(&mut state, 32, 12);
    assert!(text.contains("▌· project-30"), "{text}");
    assert!(!text.contains("project-01"));
    // Rows are clickable where they are drawn.
    let drawn = text
        .lines()
        .position(|line| line.contains("project-30"))
        .unwrap() as u16;
    assert_eq!(
        canvas.hit_at(drawn),
        Some(&Hit::Coordinator(Uuid::from_u128(30).to_string()))
    );
    assert_eq!(canvas.hit_at(0), None);
    // The wheel moves the view without moving the selection.
    let chosen = state.selected.clone();
    state.handle(Event::Scroll(-1), no_hit);
    state.handle(Event::Scroll(-1), no_hit);
    let (_, scrolled) = frame(&mut state, 32, 12);
    assert_eq!(state.selected, chosen);
    assert!(!scrolled.contains("project-30"));
}

fn numbered_worker(number: u8) -> Subagent {
    let name = format!("worker-{number:02}");
    let mut worker = subagent(&name, "idle", Some(&format!("tool-{number:02}")), None);
    worker.model = Some(format!("model-{number:02}"));
    worker
}

fn long_worker_list() -> AppState {
    with_subagents((1..=9).map(numbered_worker).collect())
}

fn assert_body_starts_with(text: &str, content: &str) {
    assert!(text.lines().nth(2).unwrap().contains(content), "{text}");
}

#[test]
fn diagonal_wheel_at_the_bottom_moves_only_on_vertical_input() {
    let mut state = long_worker_list();
    frame(&mut state, 34, 10);
    press(&mut state, &[key(Key::End)]);
    let (bottom, _) = frame(&mut state, 34, 10);
    let mut parser = Parser::default();
    // Horizontal left, horizontal right with Ctrl, and a downward step.
    press(
        &mut state,
        &parser.feed(b"\x1b[<66;4;5M\x1b[<83;4;5M\x1b[<65;4;5M"),
    );
    let (still, _) = frame(&mut state, 34, 10);
    assert!(still.render_diff(Some(&bottom)).is_empty());
    // At the limit, an extra down and a modified up in a single read must
    // reverse immediately, even though no frame was drawn between them.
    press(&mut state, &parser.feed(b"\x1b[<65;4;5M\x1b[<80;4;5M"));
    assert_body_starts_with(&frame(&mut state, 34, 10).1, "worker-07");
}

#[test]
fn paging_and_edges_reach_one_coordinators_entire_worker_list() {
    let mut state = long_worker_list();
    let chosen = state.selected.clone();
    let (_, top) = frame(&mut state, 34, 10);
    assert_body_starts_with(&top, "culprit");
    press(&mut state, &[key(Key::PageDown)]);
    // Seven body lines: one title and two three-line workers.
    assert_body_starts_with(&frame(&mut state, 34, 10).1, "worker-03");
    press(&mut state, &[key(Key::PageUp)]);
    assert_eq!(frame(&mut state, 34, 10).1, top);
    press(&mut state, &[key(Key::End)]);
    assert!(frame(&mut state, 34, 10).1.contains("model-09"));
    press(&mut state, &[key(Key::Home)]);
    assert_eq!(frame(&mut state, 34, 10).1, top);
    press(&mut state, &[key(Key::End), key(Key::Up)]);
    assert_eq!(frame(&mut state, 34, 10).1, top);
    assert_eq!(state.selected, chosen);
}

#[test]
fn the_bottom_follows_workers_resizes_and_a_wrapped_footer() {
    let mut state = long_worker_list();
    frame(&mut state, 34, 10);
    for _ in 0..12 {
        state.handle(Event::Scroll(1), no_hit);
    }
    assert!(frame(&mut state, 34, 10).1.contains("model-09"));
    let mut next = state.snapshot.clone();
    next.coordinators[0].workers.push(numbered_worker(10));
    state.apply_snapshot(next.clone());
    assert!(frame(&mut state, 34, 10).1.contains("model-10"));
    next.coordinators[0].workers.pop();
    state.apply_snapshot(next);
    assert!(frame(&mut state, 34, 8).1.contains("model-09"));
    state.toast(
        "a long message that wraps onto several lines of a narrow sidebar",
        true,
    );
    assert!(frame(&mut state, 27, 8).1.contains("model-09"));
    assert!(frame(&mut state, 15, 4).1.contains("too small"));
    press(&mut state, &[Event::Scroll(-1), key(Key::PageUp)]);
    state.toast = None;
    assert!(frame(&mut state, 34, 12).1.contains("model-09"));
}

#[test]
fn reading_keeps_the_same_subagent_and_line_across_refreshes() {
    let mut state = long_worker_list();
    frame(&mut state, 34, 10);
    for _ in 0..4 {
        state.handle(Event::Scroll(1), no_hit);
    }
    assert_body_starts_with(&frame(&mut state, 34, 10).1, "tool-03");
    let mut next = state.snapshot.clone();
    next.coordinators[0].workers.insert(0, numbered_worker(0));
    // A worker ID has scope within its coordinator.
    let mut other = row(2, "other", Status::Idle);
    other.workers = vec![numbered_worker(3)];
    other.workers[0].current_tool = Some("unrelated tool".into());
    next.coordinators.insert(0, other);
    state.apply_snapshot(next.clone());
    assert_body_starts_with(&frame(&mut state, 34, 10).1, "tool-03");
    next.coordinators[1]
        .workers
        .retain(|worker| worker.id != "worker-03");
    state.apply_snapshot(next);
    assert_body_starts_with(&frame(&mut state, 34, 10).1, "worker-04");
}

#[test]
fn paging_past_a_coordinator_keeps_actions_targeted_to_the_selection() {
    let mut state = long_worker_list();
    state
        .snapshot
        .coordinators
        .insert(0, row(2, "selected", Status::Idle));
    press(&mut state, &[key(Key::Home)]);
    let selected = state.selected.clone().unwrap();
    frame(&mut state, 34, 10);
    press(&mut state, &[key(Key::PageDown)]);
    let (_, page) = frame(&mut state, 34, 10);
    assert!(!page.contains("selected"));
    assert_eq!(
        press(&mut state, &[key(Key::Enter)]),
        vec![Effect::Show(selected)]
    );
}

#[test]
fn a_shortened_entry_or_empty_refresh_keeps_the_view_in_bounds() {
    let mut state = long_worker_list();
    frame(&mut state, 34, 10);
    for _ in 0..3 {
        state.handle(Event::Scroll(1), no_hit);
    }
    assert_body_starts_with(&frame(&mut state, 34, 10).1, "model-02");
    let mut next = state.snapshot.clone();
    let worker = &mut next.coordinators[0].workers[1];
    worker.model = None;
    worker.profile_id = "agent".into();
    state.apply_snapshot(next.clone());
    assert_body_starts_with(&frame(&mut state, 34, 10).1, "tool-02");
    state.apply_snapshot(Snapshot::default());
    assert!(frame(&mut state, 34, 10).1.contains("no coordinators yet"));
    state.apply_snapshot(next);
    assert_body_starts_with(&frame(&mut state, 34, 10).1, "culprit");
}

#[test]
fn ages_read_naturally() {
    for (seconds, text) in [
        (0, "0s"),
        (59, "59s"),
        (60, "1m"),
        (3_599, "59m"),
        (3_600, "1h"),
        (90_000, "1d"),
    ] {
        assert_eq!(render::age(seconds), text);
    }
    assert_eq!(render::age(-5), "0s");
}

#[test]
fn the_demo_data_is_what_the_live_sidebar_can_show() {
    let snapshot = demo::snapshot();
    // Every demo row is a coordinator. There are no bare shells and no terminal children.
    assert!(snapshot.coordinators.iter().all(|c| !c.project.is_empty()));
    assert_eq!(snapshot.waiting(), 1);
    assert_eq!(snapshot.slots().len(), 2);
    assert!(matches!(
        snapshot.coordinators[0].viewport,
        Some(Viewport { .. })
    ));
}

// ---- handing a coordinator to another agent --------------------------------

/// The rows of the question at the bottom of the frame, without their padding.
fn question(text: &str, rows: usize) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len() - rows..]
        .iter()
        .map(|line| line.trim().to_owned())
        .collect()
}

fn asking(state: &AppState) -> Agent {
    match &state.mode {
        Mode::ConfirmHandOver { to, .. } => *to,
        other => panic!("no hand-over question: {other:?}"),
    }
}

#[test]
fn a_asks_which_agent_gets_the_coordinator_and_only_y_hands_it_over() {
    let mut state = state();
    let gateway = state.selected.clone().unwrap();
    // api-gateway runs Claude and is waiting. Nothing is interrupted, and no
    // other agent has held this session, so whichever is picked starts from a
    // note. The first agent it can go to is chosen to begin with.
    assert!(
        press(&mut state, &[ch('a')]).is_empty(),
        "asking does nothing yet"
    );
    assert_eq!(asking(&state), Agent::Codex);
    let (_, text) = frame(&mut state, 32, 22);
    assert_eq!(
        question(&text, 4),
        [
            "hand api-gateway to",
            "codex agy grok",
            "codex gets a handoff note",
            "y hands over  ←→ agent  esc",
        ],
        "{text}"
    );
    // The arrows move through the agents it can go to, and round at the ends.
    // Claude, which it runs now, and OpenCode are not among them.
    press(&mut state, &[key(Key::Right)]);
    assert_eq!(asking(&state), Agent::Agy);
    let (_, text) = frame(&mut state, 32, 22);
    assert_eq!(question(&text, 4)[2], "agy gets a handoff note", "{text}");
    press(&mut state, &[key(Key::Right)]);
    assert_eq!(asking(&state), Agent::Grok);
    press(&mut state, &[key(Key::Right)]);
    assert_eq!(asking(&state), Agent::Codex);
    press(&mut state, &[key(Key::Left)]);
    assert_eq!(asking(&state), Agent::Grok);
    // Any key but y and the arrows keeps the agent it has.
    assert!(press(&mut state, &[ch('n')]).is_empty());
    assert_eq!(state.mode, Mode::Normal);
    assert!(press(&mut state, &[ch('a'), key(Key::Enter)]).is_empty());
    assert_eq!(state.mode, Mode::Normal);
    // y hands it to the agent that is chosen, by key.
    let effects = press(&mut state, &[ch('a'), ch('l'), ch('y')]);
    assert_eq!(
        effects,
        [Effect::HandOver {
            key: gateway,
            to: Agent::Agy
        }]
    );
    // What the footer says while it is carried out.
    assert_eq!(effects[0].label(), "handing to agy");
}

#[test]
fn the_hand_over_question_says_what_stops_and_what_carries_over() {
    let mut state = state();
    // billing runs Codex, is in a turn, and has two subagents.
    press(&mut state, &[ch('j'), ch('a')]);
    let (_, text) = frame(&mut state, 32, 22);
    assert_eq!(
        question(&text, 6),
        [
            "hand billing to",
            "claude agy grok",
            "claude gets a handoff note",
            "codex is mid-turn and stops",
            "its 2 subagents keep running",
            "y hands over  ←→ agent  esc",
        ],
        "{text}"
    );
    assert!(text.lines().all(|line| text_width(line) <= 32), "{text}");
    assert!(
        !question(&text, 6).iter().any(|row| row.contains('…')),
        "{text}"
    );
    // An agent that held the session before picks its conversation up again,
    // and the line follows the agent that is chosen.
    press(&mut state, &[key(Key::Escape)]);
    let mut snapshot = state.snapshot.clone();
    snapshot.coordinators[1].held_by = vec![Agent::Claude];
    snapshot.coordinators[1].workers.truncate(1);
    state.apply_snapshot(snapshot);
    press(&mut state, &[ch('a')]);
    let (_, text) = frame(&mut state, 32, 22);
    assert_eq!(
        question(&text, 6)[2..5],
        [
            "claude resumes where it left",
            "codex is mid-turn and stops",
            "its subagent keeps running",
        ],
        "{text}"
    );
    press(&mut state, &[key(Key::Right)]);
    let (_, text) = frame(&mut state, 32, 22);
    assert_eq!(question(&text, 6)[2], "agy gets a handoff note", "{text}");
    // An agent whose turns are not known may be in one, and the question says so.
    press(&mut state, &[key(Key::Escape), ch('j'), ch('j'), ch('a')]);
    assert_eq!(state.selected().unwrap().project, "infra-k8s");
    let (_, text) = frame(&mut state, 32, 22);
    assert_eq!(
        question(&text, 5),
        [
            "hand infra-k8s to",
            "claude codex agy",
            "claude gets a handoff note",
            "grok stops, mid-turn or not",
            "y hands over  ←→ agent  esc",
        ],
        "{text}"
    );
}

#[test]
fn only_a_running_coordinator_of_an_agent_that_reports_its_turns_is_handed_over() {
    let refused = |coordinator: Coordinator| -> String {
        let mut state = AppState::new(PathBuf::from("/"), GridLayout::Single, Agent::Claude);
        state.apply_snapshot(Snapshot {
            coordinators: vec![coordinator],
            notices: Vec::new(),
        });
        assert!(press(&mut state, &[ch('a')]).is_empty());
        assert_eq!(state.mode, Mode::Normal, "no question is asked");
        state.toast.as_ref().unwrap().text.clone()
    };
    let mut opencode = row(1, "edge", Status::Idle);
    opencode.agent = Agent::Opencode;
    assert_eq!(refused(opencode), "opencode cannot be handed over yet");
    assert!(refused(row(1, "api", Status::Saved)).contains("r resumes it"));
    assert!(refused(row(1, "api", Status::Failed)).contains("r resumes it"));
    assert!(refused(row(1, "api", Status::Starting)).contains("still starting"));
    // With nothing selected the key does nothing at all.
    let mut empty = AppState::new(PathBuf::from("/"), GridLayout::Single, Agent::Claude);
    assert!(press(&mut empty, &[ch('a')]).is_empty());
    assert!(empty.toast.is_none());
}
