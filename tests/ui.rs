//! Sidebar tests: the state machine, the renderer and the input parser. The
//! effects are tested in `effects.rs`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use graveyard::acpee::{Subagent, Teardown};
use graveyard::sessions::Agent;
use graveyard::ui::canvas::{Canvas, Hit, text_width};
use graveyard::ui::input::{Event, Key};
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

/// The line under the subagent called `name`.
fn under(text: &str, name: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let at = lines
        .iter()
        .position(|line| line.contains(&format!("├ {name}")) || line.contains(&format!("└ {name}")))
        .unwrap_or_else(|| panic!("no row for {name}:\n{text}"));
    lines[at + 1]
        .trim()
        .trim_start_matches('│')
        .trim()
        .to_owned()
}

#[test]
fn the_line_under_a_subagent_says_what_it_is_doing() {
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
    ]);
    // Deselect, so no model line sits between the rows: this is every coordinator's view.
    let (_, text) = frame(&mut state, 44, 18);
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
    assert!(!text.contains("running_turn"), "{text}");
}

#[test]
fn a_subagent_name_has_its_line() {
    let mut state = with_subagents(vec![
        subagent(
            "b-0.1-sign-cli-updates",
            "running_turn",
            Some("cargo check"),
            None,
        ),
        subagent("b-0.13-query-store-probe", "running_turn", None, None),
        subagent("b-0.99-a-name-longer-than-the-sidebar", "idle", None, None),
    ]);
    let (_, text) = frame(&mut state, 34, 14);
    let line = |name: &str| {
        text.lines()
            .find(|line| line.contains(name))
            .unwrap_or_else(|| panic!("{name} is cut:\n{text}"))
            .trim_end()
            .to_owned()
    };
    // A name that fits beside the agent keeps it.
    assert!(line("b-0.1-sign-cli-updates").ends_with("codex"), "{text}");
    // A longer one takes the agent's room and is still whole.
    assert!(
        !line("b-0.13-query-store-probe").contains("codex"),
        "{text}"
    );
    // Only a name wider than the sidebar is cut.
    assert!(text.contains("b-0.99-a-name-longer-than-t…"), "{text}");
    assert!(text.lines().all(|line| text_width(line) <= 34), "{text}");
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
    // Selected, each subagent takes three lines: 26 lines in all. Every pane
    // height draws, from one too short for anything to one with room to spare.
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
    // Subagents hang under their coordinator. The first line is the name and
    // the agent it runs in; the line under it is what it is doing.
    let builder = lines
        .iter()
        .position(|line| line.contains("├ builder"))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(lines[builder].trim_end().ends_with("codex"), "{text}");
    assert_eq!(lines[builder + 1].trim(), "│ Edit src/auth.rs", "{text}");
    let reviewer = lines
        .iter()
        .position(|line| line.contains("└ reviewer"))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(lines[reviewer].trim_end().ends_with("claude"), "{text}");
    assert_eq!(lines[reviewer + 1].trim(), "◆ waiting", "{text}");
    // What they run with is shown only for the selected coordinator.
    assert!(!text.contains("gpt-5.4"));
}

#[test]
fn the_selected_coordinator_says_what_its_subagents_run_with() {
    let mut state = state();
    press(&mut state, &[ch('j')]);
    let (_, text) = frame(&mut state, 33, 24);
    let lines: Vec<&str> = text.lines().collect();
    let builder = lines
        .iter()
        .position(|line| line.contains("├ builder"))
        .unwrap();
    assert!(lines[builder + 1].contains("│ Edit src/auth.rs"), "{text}");
    assert!(lines[builder + 2].contains("│ gpt-5.4 · high"), "{text}");
    let reviewer = lines
        .iter()
        .position(|line| line.contains("└ reviewer"))
        .unwrap();
    assert_eq!(lines[reviewer + 1].trim(), "◆ waiting", "{text}");
    assert_eq!(lines[reviewer + 2].trim(), "Opus 5.5 · max", "{text}");
    assert!(lines.iter().all(|line| text_width(line) <= 33), "{text}");
    // A pane too narrow for everything drops the agent and keeps name and state.
    let (_, narrow) = frame(&mut state, 24, 24);
    assert!(
        narrow.lines().all(|line| text_width(line) <= 24),
        "{narrow}"
    );
    let row = narrow
        .lines()
        .find(|line| line.contains("builder"))
        .unwrap();
    assert!(!row.contains("codex"), "{narrow}");
}

#[test]
fn the_selected_row_shows_its_whole_reason() {
    let mut state = state();
    press(&mut state, &[ch('G')]);
    let (_, text) = frame(&mut state, 32, 22);
    // Unselected, a long reason is one cut line. Selected, it wraps and is all there.
    let squeezed: String = text
        .replace('▌', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        squeezed.contains("Working directory is missing. Restore it, then retry."),
        "{text}"
    );
}

#[test]
fn help_confirmation_and_the_new_form_fit_32_columns() {
    let mut state = state();
    press(&mut state, &[ch('?')]);
    let (_, help) = frame(&mut state, 32, 22);
    assert!(!help.contains('…'), "help is cut:\n{help}");
    for line in [
        "j k  move",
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
