//! End-to-end session tests: a real session host, a stand-in agent that calls the
//! real hook command, and the real watcher pass, all in a temporary state
//! directory. No terminal application is involved.
#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{Sandbox, test_shell, wait_for};
use graveyard::capture::Roots;
use graveyard::handoff::seats;
use graveyard::handoff::thread::{self, Kind};
use graveyard::lifecycle::Phase;
use graveyard::runtime::{self, Handed, Launch, PtyMeta, Resumed};
use graveyard::sessions::Agent;
use graveyard::ui::model::{self, Status};
use graveyard::{activity, capture, enroll, native, watch};
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

const KEY: &str = "0195f2b0-7c10-7000-8000-00000000c001";
const CONVERSATION: &str = "0195f2b0-7c10-7000-8000-00000000a001";
const PATIENCE: Duration = Duration::from_secs(15);

fn launch(sandbox: &Sandbox, key: &str) -> PtyMeta {
    launch_as(sandbox, key, Agent::Claude)
}

fn launch_as(sandbox: &Sandbox, key: &str, agent: Agent) -> PtyMeta {
    let launch = Launch::new(key.to_owned(), agent, sandbox.workspace.clone());
    launch.prepare(sandbox.state(), &sandbox.acpee()).unwrap();
    enroll::enroll(sandbox.state(), key).unwrap();
    let command = launch
        .command(sandbox.state(), &sandbox.acpee(), None, None, &test_shell())
        .unwrap();
    runtime::spawn_host(
        sandbox.exe(),
        sandbox.state(),
        key,
        &launch.cwd,
        &launch.label(),
        Some(&command),
    )
    .unwrap()
}

fn phase(sandbox: &Sandbox, key: &str) -> Option<Phase> {
    sandbox
        .store
        .binding(key)
        .unwrap()
        .map(|binding| binding.phase)
}

fn wait_for_phase(sandbox: &Sandbox, key: &str, wanted: Phase) {
    wait_for(&format!("{key} to become {wanted}"), PATIENCE, || {
        phase(sandbox, key) == Some(wanted)
    });
}

/// The agent process running in a session, found the way the watcher finds it.
fn agent_process(host: &PtyMeta) -> Option<native::Process> {
    capture::find_agent(
        host.child_pid,
        &native::process_tree().unwrap(),
        capture::inspect_process,
    )
    .map(|(_, process)| process)
}

fn scan(sandbox: &Sandbox) {
    let roots = Roots::from_home(sandbox.root.path());
    watch::scan(&sandbox.store, &roots, &mut watch::WatchState::default()).unwrap();
}

#[test]
fn a_launched_agent_is_captured_through_its_own_hook() {
    let sandbox = Sandbox::new();
    let host = launch(&sandbox, KEY);
    assert!(host.host_alive() && host.child_alive());
    wait_for_phase(&sandbox, KEY, Phase::Active);
    let binding = sandbox.store.binding(KEY).unwrap().unwrap();
    assert_eq!(binding.session.session_id.to_string(), CONVERSATION);
    assert_eq!(binding.session.cwd, sandbox.workspace);
    assert!(native::alive(&binding.owner_key));
    // The coordinator's wiring is passed on the command line and never replayed as an option.
    let argv = std::fs::read_to_string(sandbox.state().join(format!("fake-argv-{KEY}"))).unwrap();
    assert!(argv.contains("--mcp-config"));
    assert!(binding.options.is_empty());
    // The hook saves the conversation, then the turn. A reader between the
    // two writes sees a captured session whose turn is not known yet.
    wait_for("the hook to record the turn", PATIENCE, || {
        activity::load(sandbox.state(), KEY).is_some()
    });
    let snapshot = model::collect(&sandbox.store, &[], false);
    let row = snapshot.find(KEY).expect("the coordinator is listed");
    assert_eq!(row.agent, Agent::Claude);
    assert_eq!(row.project, "workspace");
    assert!(row.running);
    // A session that just started is waiting for its first prompt.
    assert_eq!(row.status, Status::Waiting);
    assert!(row.since.is_some());
}

#[test]
fn the_agents_hooks_decide_working_and_waiting() {
    let sandbox = Sandbox::new();
    std::fs::write(sandbox.state().join("fake-script"), "UserPromptSubmit\n").unwrap();
    launch(&sandbox, KEY);
    let done = sandbox.state().join(format!("fake-done-{KEY}"));
    wait_for("the scripted events", PATIENCE, || done.is_file());
    let snapshot = model::collect(&sandbox.store, &[], false);
    let row = snapshot.find(KEY).unwrap();
    // The agent took a prompt and has no tool running: it is thinking, not waiting.
    assert_eq!(
        (row.status, row.detail.as_str()),
        (Status::Working, "thinking")
    );

    let other = "0195f2b0-7c10-7000-8000-00000000c002";
    std::fs::write(
        sandbox.state().join("fake-script"),
        "UserPromptSubmit\nNotification:Claude needs your permission to use Bash\n",
    )
    .unwrap();
    launch(&sandbox, other);
    let done = sandbox.state().join(format!("fake-done-{other}"));
    wait_for("the scripted events", PATIENCE, || done.is_file());
    let snapshot = model::collect(&sandbox.store, &[], false);
    let row = snapshot.find(other).unwrap();
    assert_eq!(row.status, Status::Waiting);
    assert!(row.detail.contains("permission"), "{}", row.detail);
    assert_eq!(snapshot.waiting(), 1);
}

#[test]
fn an_agent_is_recognised_when_its_process_is_named_after_its_version() {
    use std::os::unix::fs::symlink;
    // Agents that update themselves install each version under its number and
    // point a launcher at the current one. The process is named after the
    // version, and an older one keeps running after the launcher moves on.
    let sandbox = Sandbox::new();
    let install = sandbox.root.path().join("install");
    let (versions, bin) = (install.join("versions"), install.join("bin"));
    std::fs::create_dir_all(&versions).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    for version in ["9.9.9", "9.9.10"] {
        std::fs::copy(common::agent_bin().join("claude"), versions.join(version)).unwrap();
    }
    symlink(versions.join("9.9.9"), bin.join("claude")).unwrap();
    std::fs::write(sandbox.state().join("fake-late"), "UserPromptSubmit\n").unwrap();

    let launch = Launch::new(KEY.to_owned(), Agent::Claude, sandbox.workspace.clone());
    launch.prepare(sandbox.state(), &sandbox.acpee()).unwrap();
    enroll::enroll(sandbox.state(), KEY).unwrap();
    let shell = runtime::Shell {
        path_prefix: Some(bin.clone()),
        ..test_shell()
    };
    let command = launch
        .command(sandbox.state(), &sandbox.acpee(), None, None, &shell)
        .unwrap();
    let host = runtime::spawn_host(
        sandbox.exe(),
        sandbox.state(),
        KEY,
        &launch.cwd,
        &launch.label(),
        Some(&command),
    )
    .unwrap();
    wait_for_phase(&sandbox, KEY, Phase::Active);
    let owner = sandbox.store.binding(KEY).unwrap().unwrap().owner_key;
    let running = agent_process(&host).expect("the agent is found under its host");
    assert_eq!(running.key(), owner);
    assert_eq!(running.name, "9.9.9");

    // The agent updates itself. The old process is still the session's agent.
    std::fs::remove_file(bin.join("claude")).unwrap();
    symlink(versions.join("9.9.10"), bin.join("claude")).unwrap();
    assert_eq!(
        agent_process(&host).map(|process| process.key()),
        Some(owner)
    );
    let snapshot = model::collect(&sandbox.store, &[], false);
    assert!(snapshot.find(KEY).unwrap().running);
    // Its later hooks are still its own.
    std::fs::write(sandbox.state().join("fake-go"), "").unwrap();
    let done = sandbox.state().join(format!("fake-late-done-{KEY}"));
    wait_for("the late event", PATIENCE, || done.is_file());
    assert_eq!(
        activity::load(sandbox.state(), KEY).map(|now| now.turn),
        Some(activity::Turn::Working)
    );
}

#[test]
fn an_agent_started_inside_a_coordinator_cannot_speak_for_it() {
    let sandbox = Sandbox::new();
    let other = "0195f2b0-7c10-7000-8000-00000000beef";
    std::fs::write(
        sandbox.state().join("fake-script"),
        "UserPromptSubmit:coordinate this\n",
    )
    .unwrap();
    // One nested run is a one-shot, the other is interactive. Both fire the
    // same hooks, under the same session key, with a conversation of their own.
    std::fs::write(
        sandbox.state().join("fake-nested"),
        format!("{other} -p summarize\n{other}\n"),
    )
    .unwrap();
    launch(&sandbox, KEY);
    let done = sandbox.state().join(format!("fake-done-{KEY}"));
    wait_for("the nested agents to finish", PATIENCE, || done.is_file());
    let said =
        std::fs::read_to_string(sandbox.state().join(format!("fake-nested-out-{KEY}"))).unwrap();
    assert_eq!(said.lines().count(), 4, "{said}");

    let binding = sandbox.store.binding(KEY).unwrap().unwrap();
    assert_eq!(binding.phase, Phase::Active);
    assert_eq!(binding.session.session_id.to_string(), CONVERSATION);
    // Their "stop" did not end the coordinator's turn.
    let row = model::collect(&sandbox.store, &[], false);
    assert_eq!(row.find(KEY).unwrap().status, Status::Working);
    // And what they answered is not part of the coordinator's thread: only
    // the session's own agent speaks in it.
    let dir = runtime::coordinator_dir(sandbox.state(), KEY).unwrap();
    let said: Vec<String> = thread::read(&dir)
        .into_iter()
        .map(|entry| entry.text)
        .collect();
    assert_eq!(said, ["coordinate this"]);
    // A nested agent is not a failure to report.
    let health = sandbox.store.health_status().unwrap();
    assert!(
        !health
            .iter()
            .any(|(_, value)| value.contains("not a Graveyard session")),
        "{health:?}"
    );
}

#[test]
fn the_saved_directory_is_where_the_coordinator_was_started() {
    let sandbox = Sandbox::new();
    let elsewhere = sandbox.workspace.join("sub");
    std::fs::create_dir(&elsewhere).unwrap();
    // The agent's tools moved into a subdirectory and its hooks report that.
    std::fs::write(
        sandbox.state().join("fake-cwd"),
        elsewhere.to_str().unwrap(),
    )
    .unwrap();
    launch(&sandbox, KEY);
    wait_for_phase(&sandbox, KEY, Phase::Active);
    assert_eq!(
        sandbox.store.binding(KEY).unwrap().unwrap().session.cwd,
        sandbox.workspace
    );
    sandbox.crash(KEY);
    let saved = runtime::resumable(&sandbox.store).unwrap();
    let Resumed::Launched(host) = runtime::resume(
        &sandbox.store,
        sandbox.exe(),
        &sandbox.acpee(),
        &test_shell(),
        &saved[0],
    )
    .unwrap() else {
        panic!("the resume was skipped");
    };
    assert_eq!(host.cwd, sandbox.workspace);
}

#[test]
fn a_crashed_session_is_resumed_under_the_same_key_with_the_same_conversation() {
    let sandbox = Sandbox::new();
    launch(&sandbox, KEY);
    wait_for_phase(&sandbox, KEY, Phase::Active);
    let before = sandbox.store.binding(KEY).unwrap().unwrap();
    assert!(runtime::resumable(&sandbox.store).unwrap().is_empty());

    sandbox.crash(KEY);
    // The watcher sees no host and no exit record. That is a crash, not an exit.
    scan(&sandbox);
    assert_eq!(phase(&sandbox, KEY), Some(Phase::Active));
    let saved = runtime::resumable(&sandbox.store).unwrap();
    assert_eq!(saved.len(), 1);

    let resumed = runtime::resume(
        &sandbox.store,
        sandbox.exe(),
        &sandbox.acpee(),
        &test_shell(),
        &saved[0],
    )
    .unwrap();
    assert!(matches!(resumed, Resumed::Launched(_)));
    // A second launcher cannot start it again while the first resume is under way.
    let again = runtime::resume(
        &sandbox.store,
        sandbox.exe(),
        &sandbox.acpee(),
        &test_shell(),
        &saved[0],
    )
    .unwrap();
    assert!(matches!(again, Resumed::Skipped(_)));

    wait_for(
        "the resumed agent to confirm its conversation",
        PATIENCE,
        || {
            sandbox
                .store
                .binding(KEY)
                .unwrap()
                .is_some_and(|b| b.phase == Phase::Active && b.owner_key != before.owner_key)
        },
    );
    let after = sandbox.store.binding(KEY).unwrap().unwrap();
    assert_eq!(after.session.session_id, before.session.session_id);
    assert!(after.claimant.is_empty());
    let argv = std::fs::read_to_string(sandbox.state().join(format!("fake-argv-{KEY}"))).unwrap();
    assert!(
        argv.ends_with(&format!("--resume\n{CONVERSATION}")),
        "{argv}"
    );
    assert!(
        argv.contains("--mcp-config"),
        "a resume keeps the coordinator wiring"
    );
}

#[test]
fn a_resumed_agent_that_reports_another_conversation_is_not_trusted() {
    let sandbox = Sandbox::new();
    launch(&sandbox, KEY);
    wait_for_phase(&sandbox, KEY, Phase::Active);
    sandbox.crash(KEY);
    std::fs::write(
        sandbox.state().join("fake-report"),
        "0195f2b0-7c10-7000-8000-00000000beef",
    )
    .unwrap();
    let saved = runtime::resumable(&sandbox.store).unwrap();
    runtime::resume(
        &sandbox.store,
        sandbox.exe(),
        &sandbox.acpee(),
        &test_shell(),
        &saved[0],
    )
    .unwrap();
    wait_for_phase(&sandbox, KEY, Phase::Attention);
    let binding = sandbox.store.binding(KEY).unwrap().unwrap();
    assert_eq!(binding.session.session_id.to_string(), CONVERSATION);
    assert!(binding.reason.contains("different conversation"));
    // A failed session is not resumed again until someone asks.
    assert!(runtime::resumable(&sandbox.store).unwrap().is_empty());
    let row = model::collect(&sandbox.store, &[], false);
    assert_eq!(row.find(KEY).unwrap().status, Status::Failed);

    // Asking while the other conversation is still running changes nothing:
    // the row is not armed, and the saved identity is not replaced by a later scan.
    let retry = |binding: &graveyard::lifecycle::Binding| {
        runtime::retry(
            &sandbox.store,
            sandbox.exe(),
            &sandbox.acpee(),
            &test_shell(),
            binding,
        )
        .unwrap()
    };
    let host = runtime::live_pty(sandbox.state(), KEY).unwrap();
    assert!(
        matches!(retry(&binding), Resumed::Skipped(reason) if reason.contains("still running"))
    );
    scan(&sandbox);
    let binding = sandbox.store.binding(KEY).unwrap().unwrap();
    assert_eq!(binding.phase, Phase::Attention);
    assert_eq!(binding.session.session_id.to_string(), CONVERSATION);
    assert!(binding.reason.contains("different conversation"));

    // Once that agent is gone, only the shell it ran in is left. A retry stops
    // that shell and resumes the saved conversation under a new host.
    let stray = agent_process(&host).expect("the mismatched agent is running");
    assert!(native::signal(&stray.key(), libc::SIGTERM));
    wait_for("the mismatched agent to exit", PATIENCE, || {
        !native::alive(&stray.key())
    });
    assert!(runtime::live_pty(sandbox.state(), KEY).is_some());
    std::fs::remove_file(sandbox.state().join("fake-report")).unwrap();
    let Resumed::Launched(next) = retry(&binding) else {
        panic!("the retry was skipped");
    };
    assert_ne!(next.host_key, host.host_key);
    assert!(!native::alive(&host.host_key));
    wait_for_phase(&sandbox, KEY, Phase::Active);
    let binding = sandbox.store.binding(KEY).unwrap().unwrap();
    assert_eq!(binding.session.session_id.to_string(), CONVERSATION);
    // A resume under way is not started a second time.
    assert!(matches!(retry(&binding), Resumed::Skipped(_)));
}

#[test]
fn a_missing_directory_fails_the_resume_and_keeps_the_conversation() {
    let sandbox = Sandbox::new();
    launch(&sandbox, KEY);
    wait_for_phase(&sandbox, KEY, Phase::Active);
    sandbox.crash(KEY);
    let saved = runtime::resumable(&sandbox.store).unwrap();
    std::fs::remove_dir_all(&sandbox.workspace).unwrap();
    let resumed = runtime::resume(
        &sandbox.store,
        sandbox.exe(),
        &sandbox.acpee(),
        &test_shell(),
        &saved[0],
    )
    .unwrap();
    assert!(matches!(resumed, Resumed::Skipped(reason) if reason.contains("directory")));
    let binding = sandbox.store.binding(KEY).unwrap().unwrap();
    assert_eq!(binding.phase, Phase::Attention);
    assert_eq!(binding.session.session_id.to_string(), CONVERSATION);
    assert!(runtime::live_pty(sandbox.state(), KEY).is_none());
}

#[test]
fn an_agent_that_exits_is_retired_and_never_resumed() {
    let sandbox = Sandbox::new();
    launch(&sandbox, KEY);
    wait_for_phase(&sandbox, KEY, Phase::Active);
    let binding = sandbox.store.binding(KEY).unwrap().unwrap();
    assert!(native::signal(&binding.owner_key, libc::SIGTERM));
    wait_for("the agent to exit", PATIENCE, || {
        !native::alive(&binding.owner_key)
    });
    // The host and the shell it left behind are still running.
    assert!(runtime::live_pty(sandbox.state(), KEY).is_some());
    scan(&sandbox);
    assert_eq!(phase(&sandbox, KEY), Some(Phase::Retired));
    let row = model::collect(&sandbox.store, &[], false);
    assert_eq!(row.find(KEY).unwrap().status, Status::Exited);
    sandbox.crash(KEY);
    assert!(runtime::resumable(&sandbox.store).unwrap().is_empty());
}

#[test]
fn a_session_that_ends_by_itself_is_not_mistaken_for_a_crash() {
    let sandbox = Sandbox::new();
    let host = launch(&sandbox, KEY);
    wait_for_phase(&sandbox, KEY, Phase::Active);
    // The whole session goes away in one step, faster than any watcher pass.
    assert!(native::signal_group(&host.child_key, libc::SIGKILL));
    wait_for("the host to notice and exit", PATIENCE, || {
        !native::alive(&host.host_key)
    });
    assert!(runtime::resumable(&sandbox.store).unwrap().is_empty());
    scan(&sandbox);
    assert_eq!(phase(&sandbox, KEY), Some(Phase::Retired));
}

#[test]
fn stopping_a_session_ends_what_ignored_the_hangup() {
    let sandbox = Sandbox::new();
    let pid_file = sandbox.root.path().join("stubborn.pid");
    // A child that ignores the hangup a closing terminal sends, as a stuck
    // agent or a tool it started can.
    let command = format!(
        "sh -c 'trap \"\" HUP; exec sleep 120' & echo $! > {}; wait",
        common::quote(&pid_file)
    );
    let host = runtime::spawn_host(
        sandbox.exe(),
        sandbox.state(),
        KEY,
        &sandbox.workspace,
        "stubborn",
        Some(&command),
    )
    .unwrap();
    wait_for("the child to start", PATIENCE, || {
        std::fs::read_to_string(&pid_file).is_ok_and(|text| text.trim().parse::<u32>().is_ok())
    });
    let pid: u32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let stubborn = native::brief(pid).unwrap().key();

    let stopped = runtime::kill_pty(sandbox.state(), KEY).unwrap();
    assert!(stopped.exited);
    assert!(!native::alive(&stubborn));
    assert!(!native::alive(&host.host_key));
    assert!(runtime::list_live_ptys(sandbox.state()).is_empty());
}

#[test]
fn a_session_that_is_over_is_forgotten_and_no_longer_watched() {
    let sandbox = Sandbox::new();
    let host = launch(&sandbox, KEY);
    wait_for_phase(&sandbox, KEY, Phase::Active);
    assert!(native::signal_group(&host.child_key, libc::SIGKILL));
    wait_for("the host to notice and exit", PATIENCE, || {
        !native::alive(&host.host_key)
    });
    scan(&sandbox);
    assert_eq!(phase(&sandbox, KEY), Some(Phase::Retired));
    // The next pass drops what was kept for it. The saved row stays until it ages out.
    scan(&sandbox);
    assert!(!enroll::is_enrolled(sandbox.state(), KEY));
    assert!(
        !runtime::coordinator_dir(sandbox.state(), KEY)
            .unwrap()
            .exists()
    );
    assert!(activity::load(sandbox.state(), KEY).is_none());
    assert_eq!(phase(&sandbox, KEY), Some(Phase::Retired));
    assert!(
        model::collect(&sandbox.store, &[], false)
            .find(KEY)
            .is_none()
    );
}

#[test]
fn stopping_a_session_stops_its_processes_and_removes_its_files() {
    let sandbox = Sandbox::new();
    let host = runtime::spawn_host(
        sandbox.exe(),
        sandbox.state(),
        KEY,
        &sandbox.workspace,
        "sleeper",
        Some("sleep 60"),
    )
    .unwrap();
    let socket = host.socket_path(sandbox.state());
    assert!(socket.exists());
    // The socket lives in a directory only this account can enter.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(socket.parent().unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "{mode:o}");
    }
    // Starting it again returns the running session instead of a second one.
    let again = runtime::spawn_host(
        sandbox.exe(),
        sandbox.state(),
        KEY,
        &sandbox.workspace,
        "sleeper",
        Some("sleep 60"),
    )
    .unwrap();
    assert_eq!(again.host_key, host.host_key);

    let stopped = runtime::kill_pty(sandbox.state(), KEY).unwrap();
    assert!(stopped.was_running && stopped.signalled_host && stopped.exited);
    assert!(!native::alive(&host.host_key));
    assert!(!native::alive(&host.child_key));
    assert!(!socket.exists());
    assert!(runtime::list_live_ptys(sandbox.state()).is_empty());
    // Stopping something that is not there is not an error, and an id that is
    // not a session id is refused before it can name a file.
    assert!(!runtime::kill_pty(sandbox.state(), KEY).unwrap().was_running);
    assert!(runtime::kill_pty(sandbox.state(), "../../etc").is_err());
}

#[test]
fn a_session_that_cannot_start_says_why_and_leaves_nothing_running() {
    let sandbox = Sandbox::new();
    let missing = sandbox.root.path().join("no-such-directory");
    let error = runtime::spawn_host(
        sandbox.exe(),
        sandbox.state(),
        KEY,
        &missing,
        "broken",
        Some("sleep 60"),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("could not start"), "{error}");
    assert!(runtime::live_pty(sandbox.state(), KEY).is_none());
    assert!(
        runtime::spawn_host(
            sandbox.exe(),
            sandbox.state(),
            "not-a-uuid",
            &sandbox.workspace,
            "x",
            None
        )
        .is_err()
    );
}

/// A viewport client with pipes in place of a terminal.
struct Viewport {
    child: std::process::Child,
}

impl Viewport {
    fn open(sandbox: &Sandbox, key: &str, slot: &str) -> Self {
        let child = common::cli(sandbox.state())
            .args(["attach", "--pty", key, "--slot", slot])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Self { child }
    }

    /// Reads output on a thread until `done` says the collected bytes are enough.
    fn read_until(&mut self, done: impl Fn(&[u8]) -> bool + Send + 'static) -> Vec<u8> {
        let mut stdout = self.child.stdout.take().unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut collected = Vec::new();
            let mut chunk = [0u8; 16_384];
            while !done(&collected) {
                match stdout.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(count) => collected.extend_from_slice(&chunk[..count]),
                }
            }
            let _ = sender.send((collected, stdout));
        });
        let (collected, stdout) = receiver
            .recv_timeout(Duration::from_secs(30))
            .expect("the viewport produced the expected output in time");
        self.child.stdout = Some(stdout);
        collected
    }
}

impl Drop for Viewport {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[test]
fn a_viewport_relays_a_large_paste_and_its_echo_without_losing_a_byte() {
    let sandbox = Sandbox::new();
    runtime::spawn_host(
        sandbox.exe(),
        sandbox.state(),
        KEY,
        &sandbox.workspace,
        "echo",
        Some("stty raw -echo; printf READY; exec cat"),
    )
    .unwrap();
    let mut viewport = Viewport::open(&sandbox, KEY, "slot-a");
    viewport.read_until(|seen| contains(seen, b"READY"));
    // Far more than the pty input queue holds, so the host has to wait for room.
    let payload: Vec<u8> = (0..300_000u32)
        .map(|index| b'a' + (index % 26) as u8)
        .collect();
    let mut stdin = viewport.child.stdin.take().unwrap();
    let sent = payload.clone();
    let writer = std::thread::spawn(move || {
        stdin.write_all(&sent).unwrap();
        stdin
    });
    let wanted = payload.len();
    let echoed = viewport.read_until(move |seen| seen.len() >= wanted);
    let _stdin = writer.join().unwrap();
    assert_eq!(echoed.len(), payload.len());
    assert!(echoed == payload, "the echo differs from what was sent");

    // Closing the viewport ends the client. The session keeps running.
    runtime::close_viewport(sandbox.state(), "slot-a").unwrap();
    wait_for("the viewport client to exit", PATIENCE, || {
        matches!(viewport.child.try_wait(), Ok(Some(_)))
    });
    assert!(runtime::live_pty(sandbox.state(), KEY).is_some());
    assert!(runtime::list_live_viewports(sandbox.state()).is_empty());
}

#[test]
fn a_viewport_that_attaches_late_gets_the_screen_and_its_terminal_modes() {
    let sandbox = Sandbox::new();
    runtime::spawn_host(
        sandbox.exe(),
        sandbox.state(),
        KEY,
        &sandbox.workspace,
        "modes",
        Some("printf '\\033[?1049h\\033[?2004hpainted'; sleep 60"),
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(400));
    let mut viewport = Viewport::open(&sandbox, KEY, "slot-b");
    let seen = viewport.read_until(|seen| contains(seen, b"painted"));
    let text = String::from_utf8_lossy(&seen);
    let alternate = text
        .find("\x1b[?1049h")
        .expect("alternate screen is restored");
    assert!(text.contains("\x1b[?2004h"), "bracketed paste is restored");
    assert!(alternate < text.find("painted").unwrap());
    // The viewport is registered with the process that serves it.
    let viewports = runtime::list_live_viewports(sandbox.state());
    assert_eq!(viewports.len(), 1);
    assert_eq!(viewports[0].pty_id, KEY);
    assert!(native::alive(&viewports[0].attach_key));
}

#[test]
fn a_viewport_follows_its_record_to_another_session() {
    let sandbox = Sandbox::new();
    let other = "0195f2b0-7c10-7000-8000-00000000c009";
    for (key, word) in [(KEY, "first"), (other, "second")] {
        runtime::spawn_host(
            sandbox.exe(),
            sandbox.state(),
            key,
            &sandbox.workspace,
            word,
            Some(&format!("printf {word}; sleep 60")),
        )
        .unwrap();
    }
    let mut viewport = Viewport::open(&sandbox, KEY, "slot-c");
    viewport.read_until(|seen| contains(seen, b"first"));
    runtime::reassign_viewport(sandbox.state(), "slot-c", other).unwrap();
    viewport.read_until(|seen| contains(seen, b"second"));
    assert_eq!(
        runtime::list_live_viewports(sandbox.state())[0].pty_id,
        other
    );
    // The session it left is untouched.
    assert!(runtime::live_pty(sandbox.state(), KEY).is_some());
}

#[test]
fn a_command_for_a_session_that_is_not_running_fails_with_a_reason() {
    let sandbox = Sandbox::new();
    let output = common::cli(sandbox.state())
        .args(["attach", "--pty", KEY, "--slot", "slot-d"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("is not running"));
    assert!(runtime::list_live_viewports(sandbox.state()).is_empty());
    let _ = Command::new("true").status();
}

// ---- handing a coordinator to another agent --------------------------------

/// The conversation the stand-in reports when it runs as Codex.
const CODEX_CONVERSATION: &str = "0195f2b0-7c10-7000-8000-00000000c0de";

fn hand_over(sandbox: &Sandbox, to: Agent) -> Handed {
    runtime::hand_over(
        &sandbox.store,
        sandbox.exe(),
        &sandbox.acpee(),
        &test_shell(),
        KEY,
        to,
    )
    .unwrap()
}

fn wait_for_agent(sandbox: &Sandbox, agent: Agent, conversation: &str) {
    wait_for(&format!("{agent} to hold {conversation}"), PATIENCE, || {
        sandbox.store.binding(KEY).unwrap().is_some_and(|binding| {
            binding.phase == Phase::Active
                && binding.session.agent == agent
                && binding.session.session_id.as_str() == conversation
        })
    });
}

fn script(sandbox: &Sandbox, events: &str) {
    std::fs::write(sandbox.state().join("fake-script"), events).unwrap();
}

/// What the agent now running was started with, one argument per line.
fn started_with(sandbox: &Sandbox) -> Vec<String> {
    std::fs::read_to_string(sandbox.state().join(format!("fake-argv-{KEY}")))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// The stand-in daemon the first agent started, as its process key.
fn daemon(sandbox: &Sandbox) -> String {
    let dir = runtime::coordinator_dir(sandbox.state(), KEY).unwrap();
    let record = dir.join("daemon.json");
    wait_for("the stand-in daemon", PATIENCE, || record.is_file());
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(record).unwrap()).unwrap();
    native::brief(value["pid"].as_u64().unwrap() as u32)
        .unwrap()
        .key()
}

#[test]
fn a_coordinator_is_handed_to_another_agent_and_back_with_its_team() {
    let sandbox = Sandbox::new();
    let dir = runtime::coordinator_dir(sandbox.state(), KEY).unwrap();
    script(
        &sandbox,
        "UserPromptSubmit:add rate limiting\nStop:Done. Two files changed.\n",
    );
    std::fs::write(sandbox.state().join("fake-daemon"), "").unwrap();
    let first_host = launch(&sandbox, KEY);
    wait_for_agent(&sandbox, Agent::Claude, CONVERSATION);
    // The hooks recorded the turn: what was asked, and the final answer.
    wait_for("the turn to be recorded", PATIENCE, || {
        thread::read(&dir).len() == 2
    });
    let recorded: Vec<(Kind, String)> = thread::read(&dir)
        .into_iter()
        .map(|entry| (entry.kind, entry.text))
        .collect();
    assert_eq!(
        recorded,
        [
            (Kind::Prompt, "add rate limiting".to_owned()),
            (Kind::Answer, "Done. Two files changed.".to_owned()),
        ]
    );
    let team = daemon(&sandbox);
    let claude = agent_process(&first_host).unwrap();

    // To Codex. It has not seen this session, so it starts a new conversation
    // on a note that holds the history.
    script(
        &sandbox,
        "UserPromptSubmit:now add tests\nStop:Added four tests.\n",
    );
    let Handed::Started(second_host) = hand_over(&sandbox, Agent::Codex) else {
        panic!("the hand-over was refused");
    };
    assert_eq!(second_host.pty_id, KEY, "the session keeps its key");
    assert!(!first_host.host_alive() && !native::alive(&claude.key()));
    assert!(
        native::alive(&team),
        "the daemon and its subagents are spared"
    );
    wait_for_agent(&sandbox, Agent::Codex, CODEX_CONVERSATION);
    let argv = started_with(&sandbox);
    let note = dir.join("handoff/001-to-codex.md");
    let prompt = argv.last().unwrap();
    assert!(prompt.starts_with(graveyard::handoff::MARK), "{argv:?}");
    assert!(prompt.contains(note.to_str().unwrap()), "{prompt}");
    assert!(!argv.iter().any(|arg| arg == "resume"), "{argv:?}");
    let text = std::fs::read_to_string(&note).unwrap();
    assert!(
        text.contains("You have not seen this session before."),
        "{text}"
    );
    assert!(text.contains("> add rate limiting"), "{text}");
    assert!(text.contains("> Done. Two files changed."), "{text}");
    // What Claude left: its conversation, and how far it had seen.
    let left = seats::of(&dir, Agent::Claude).unwrap();
    assert_eq!(left.conversation.as_str(), CONVERSATION);
    assert_eq!(left.seen, 2);
    // Codex took the prompt, answered, and did a turn of its own. The sidebar
    // shows it as the session's agent, waiting, with Claude's seat kept.
    wait_for("codex's turns to be recorded", PATIENCE, || {
        thread::read(&dir).len() == 6
    });
    let kinds: Vec<Kind> = thread::read(&dir).iter().map(|entry| entry.kind).collect();
    assert_eq!(
        kinds[2..],
        [Kind::Handoff, Kind::Answer, Kind::Prompt, Kind::Answer]
    );
    let snapshot = model::collect(&sandbox.store, &[], false);
    let row = snapshot.find(KEY).unwrap();
    assert_eq!(row.agent, Agent::Codex);
    assert_eq!(row.status, Status::Waiting);
    assert_eq!(row.held_by, [Agent::Claude]);

    // Back to Claude. It reopens the conversation it had, and is told only
    // what happened while it was away.
    script(&sandbox, "");
    let codex = agent_process(&second_host).unwrap();
    let Handed::Started(third_host) = hand_over(&sandbox, Agent::Claude) else {
        panic!("the hand-over was refused");
    };
    assert!(!second_host.host_alive() && !native::alive(&codex.key()));
    wait_for_agent(&sandbox, Agent::Claude, CONVERSATION);
    let argv = started_with(&sandbox);
    let resumed = argv.iter().position(|arg| arg == "--resume").unwrap();
    assert_eq!(argv[resumed + 1], CONVERSATION, "{argv:?}");
    assert_eq!(resumed + 2, argv.len() - 1, "the prompt follows: {argv:?}");
    let text = std::fs::read_to_string(dir.join("handoff/002-to-claude.md")).unwrap();
    assert!(text.contains("You held this session before."), "{text}");
    assert!(text.contains("> now add tests"), "{text}");
    assert!(text.contains("> Added four tests."), "{text}");
    assert!(
        !text.contains("add rate limiting"),
        "it was there for that: {text}"
    );
    assert!(!text.contains("I have read the note."), "{text}");
    assert_eq!(
        seats::of(&dir, Agent::Codex).unwrap().conversation.as_str(),
        CODEX_CONVERSATION
    );
    // Two hand-overs later the same daemon is still the session's own.
    assert!(third_host.host_alive());
    assert!(native::alive(&team));
    assert_eq!(
        graveyard::acpee::daemon_pid(&dir).unwrap(),
        native::key_pid(&team)
    );
    native::signal(&team, libc::SIGKILL);
}

#[test]
fn a_hand_over_that_fails_leaves_the_outgoing_conversation_resumable() {
    let sandbox = Sandbox::new();
    launch(&sandbox, KEY);
    wait_for_agent(&sandbox, Agent::Claude, CONVERSATION);
    // The incoming agent will report a conversation, as a new one would.
    // While the claim waits for it, the row still holds Claude's.
    let Handed::Started(host) = hand_over(&sandbox, Agent::Codex) else {
        panic!("the hand-over was refused");
    };
    wait_for_agent(&sandbox, Agent::Codex, CODEX_CONVERSATION);
    // Back to Claude, which this time comes up on another conversation than
    // the one it holds. That is not the session's, and is not taken.
    let other = "0195f2b0-7c10-7000-8000-00000000beef";
    std::fs::write(sandbox.state().join("fake-report"), other).unwrap();
    assert!(host.host_alive());
    let Handed::Started(_) = hand_over(&sandbox, Agent::Claude) else {
        panic!("the hand-over was refused");
    };
    wait_for_phase(&sandbox, KEY, Phase::Attention);
    let kept = sandbox.store.binding(KEY).unwrap().unwrap();
    assert_eq!(kept.session.agent, Agent::Codex);
    assert_eq!(kept.session.session_id.as_str(), CODEX_CONVERSATION);
    assert!(
        kept.reason.contains("different conversation"),
        "{}",
        kept.reason
    );
    // A person asks for the session back. What comes back is the agent and
    // the conversation it had before the hand-over was tried.
    std::fs::remove_file(sandbox.state().join("fake-report")).unwrap();
    sandbox.crash(KEY);
    let Resumed::Launched(_) = runtime::retry(
        &sandbox.store,
        sandbox.exe(),
        &sandbox.acpee(),
        &test_shell(),
        &kept,
    )
    .unwrap() else {
        panic!("the retry was skipped");
    };
    wait_for_agent(&sandbox, Agent::Codex, CODEX_CONVERSATION);
    let argv = started_with(&sandbox);
    assert!(
        argv.windows(2)
            .any(|pair| pair == ["resume", CODEX_CONVERSATION]),
        "{argv:?}"
    );
    assert!(
        !argv.iter().any(|arg| arg.contains("Graveyard handoff")),
        "{argv:?}"
    );
}

#[test]
fn a_hand_over_that_cannot_happen_stops_nothing() {
    let sandbox = Sandbox::new();
    let dir = runtime::coordinator_dir(sandbox.state(), KEY).unwrap();
    let host = launch(&sandbox, KEY);
    wait_for_agent(&sandbox, Agent::Claude, CONVERSATION);
    let untouched = |why: &str| {
        assert!(host.host_alive() && host.child_alive(), "{why}");
        let binding = sandbox.store.binding(KEY).unwrap().unwrap();
        assert_eq!(binding.phase, Phase::Active, "{why}");
        assert_eq!(binding.session.session_id.as_str(), CONVERSATION, "{why}");
        assert!(seats::holders(&dir).is_empty(), "{why}");
    };
    // To itself, or to an agent that cannot take a session over.
    for to in [Agent::Claude, Agent::Opencode] {
        let Handed::Refused(reason) = hand_over(&sandbox, to) else {
            panic!("handed to {to}");
        };
        assert!(
            reason.contains("between claude, codex, agy and grok"),
            "{reason}"
        );
        untouched(to.name());
    }
    // A daemon record that names some other process. Which processes to spare
    // cannot be told, so nothing is stopped at all.
    let mut bystander = Command::new("/bin/sleep").arg("30").spawn().unwrap();
    std::fs::write(
        dir.join("daemon.json"),
        format!("{{\"pid\":{}}}", bystander.id()),
    )
    .unwrap();
    let refused = runtime::hand_over(
        &sandbox.store,
        sandbox.exe(),
        &sandbox.acpee(),
        &test_shell(),
        KEY,
        Agent::Codex,
    );
    let reason = refused.unwrap_err().to_string();
    assert!(reason.contains("not the acpee daemon"), "{reason}");
    untouched("an unknown daemon");
    assert!(
        matches!(bystander.try_wait(), Ok(None)),
        "it was not signalled"
    );
    bystander.kill().unwrap();
    bystander.wait().unwrap();
    std::fs::remove_file(dir.join("daemon.json")).unwrap();
    // A session whose agent is not running has nothing to hand over.
    sandbox.crash(KEY);
    let Handed::Refused(reason) = hand_over(&sandbox, Agent::Codex) else {
        panic!("a stopped session was handed over");
    };
    assert!(reason.contains("not running"), "{reason}");
    assert_eq!(phase(&sandbox, KEY), Some(Phase::Active));
}

#[test]
fn a_viewport_stays_in_its_pane_while_the_session_changes_hands() {
    let sandbox = Sandbox::new();
    launch(&sandbox, KEY);
    wait_for_agent(&sandbox, Agent::Claude, CONVERSATION);
    let mut viewport = Viewport::open(&sandbox, KEY, "slot-h");
    viewport.read_until(|seen| contains(seen, CONVERSATION.as_bytes()));
    let Handed::Started(_) = hand_over(&sandbox, Agent::Codex) else {
        panic!("the hand-over was refused");
    };
    // The same client, in the same pane, now shows the incoming agent.
    viewport.read_until(|seen| contains(seen, CODEX_CONVERSATION.as_bytes()));
    assert!(matches!(viewport.child.try_wait(), Ok(None)));
    let viewports = runtime::list_live_viewports(sandbox.state());
    assert_eq!(viewports.len(), 1);
    assert_eq!(
        (viewports[0].slot_id.as_str(), viewports[0].pty_id.as_str()),
        ("slot-h", KEY)
    );
    wait_for_agent(&sandbox, Agent::Codex, CODEX_CONVERSATION);

    // A replacement that was announced and never comes does not hold the pane.
    runtime::stop_for_replacement(sandbox.state(), KEY, None).unwrap();
    std::thread::sleep(Duration::from_millis(600));
    assert!(
        matches!(viewport.child.try_wait(), Ok(None)),
        "it is waiting"
    );
    runtime::restart_settled(sandbox.state(), KEY);
    wait_for("the viewport client to leave", PATIENCE, || {
        matches!(viewport.child.try_wait(), Ok(Some(_)))
    });
}

#[test]
fn codex_is_believed_about_its_turns_once_it_reported_the_end_of_one() {
    let sandbox = Sandbox::new();
    let dir = runtime::coordinator_dir(sandbox.state(), KEY).unwrap();
    script(&sandbox, "UserPromptSubmit:first request\n");
    std::fs::write(
        sandbox.state().join("fake-late"),
        "Stop:First answer.\nUserPromptSubmit:second request\n",
    )
    .unwrap();
    launch_as(&sandbox, KEY, Agent::Codex);
    let done = sandbox.state().join(format!("fake-done-{KEY}"));
    wait_for("the scripted events", PATIENCE, || done.is_file());
    wait_for_agent(&sandbox, Agent::Codex, CODEX_CONVERSATION);
    // Codex took a prompt. The person may not have approved the hook that
    // ends a turn, and a start with no end would read as working for ever,
    // so nothing is claimed about its turn yet.
    assert!(!activity::trusted(sandbox.state(), Agent::Codex));
    assert!(activity::load(sandbox.state(), KEY).is_none());
    let row = model::collect(&sandbox.store, &[], false);
    assert_eq!(row.find(KEY).unwrap().status, Status::Idle);
    // What was asked is recorded all the same.
    let texts = |dir: &std::path::Path| -> Vec<(Kind, String)> {
        thread::read(dir)
            .into_iter()
            .map(|entry| (entry.kind, entry.text))
            .collect()
    };
    assert_eq!(texts(&dir), [(Kind::Prompt, "first request".to_owned())]);

    // The end of a turn arrives, so that hook runs. From here Codex is
    // believed: waiting after its answer, working after the next prompt.
    std::fs::write(sandbox.state().join("fake-go"), "").unwrap();
    let late = sandbox.state().join(format!("fake-late-done-{KEY}"));
    wait_for("the late events", PATIENCE, || late.is_file());
    assert!(activity::trusted(sandbox.state(), Agent::Codex));
    assert_eq!(
        activity::load(sandbox.state(), KEY).map(|now| now.turn),
        Some(activity::Turn::Working)
    );
    let row = model::collect(&sandbox.store, &[], false);
    assert_eq!(row.find(KEY).unwrap().status, Status::Working);
    assert_eq!(
        texts(&dir),
        [
            (Kind::Prompt, "first request".to_owned()),
            (Kind::Answer, "First answer.".to_owned()),
            (Kind::Prompt, "second request".to_owned()),
        ]
    );
}

// ---- every agent that can hold a session ------------------------------------

const AGY_CONVERSATION: &str = "0195f2b0-7c10-7000-8000-00000000a970";
const GROK_CONVERSATION: &str = "0195f2b0-7c10-7000-8000-000000006a0c";

fn conversation_of(agent: Agent) -> &'static str {
    match agent {
        Agent::Claude => CONVERSATION,
        Agent::Codex => CODEX_CONVERSATION,
        Agent::Agy => AGY_CONVERSATION,
        Agent::Grok => GROK_CONVERSATION,
        Agent::Opencode => unreachable!("OpenCode holds no session here"),
    }
}

#[test]
fn a_session_goes_round_every_agent_that_can_hold_it() {
    let sandbox = Sandbox::new();
    let dir = runtime::coordinator_dir(sandbox.state(), KEY).unwrap();
    script(
        &sandbox,
        "UserPromptSubmit:asked of claude\nStop:claude answered\n",
    );
    std::fs::write(sandbox.state().join("fake-daemon"), "").unwrap();
    launch(&sandbox, KEY);
    wait_for_agent(&sandbox, Agent::Claude, CONVERSATION);
    wait_for("claude's turn", PATIENCE, || thread::read(&dir).len() == 2);
    let team = daemon(&sandbox);
    // Each agent in turn is new to the session: it starts a conversation of
    // its own on a note, takes the prompt the way that agent takes one, and
    // reports its turns in its own spelling.
    let mut recorded = 2;
    for (from, to) in [
        (Agent::Claude, Agent::Agy),
        (Agent::Agy, Agent::Grok),
        (Agent::Grok, Agent::Codex),
    ] {
        script(
            &sandbox,
            &format!("UserPromptSubmit:asked of {to}\nStop:{to} answered\n"),
        );
        let Handed::Started(_) = hand_over(&sandbox, to) else {
            panic!("the hand-over to {to} was refused");
        };
        wait_for_agent(&sandbox, to, conversation_of(to));
        // The first prompt and its answer, then the scripted turn.
        recorded += 4;
        wait_for(&format!("{to}'s turns"), PATIENCE, || {
            thread::read(&dir).len() == recorded
        });
        let entries = thread::read(&dir);
        let said: Vec<(Agent, Kind, &str)> = entries[recorded - 4..]
            .iter()
            .map(|entry| (entry.agent, entry.kind, entry.text.as_str()))
            .collect();
        assert_eq!(said[0].0, to);
        assert_eq!(said[0].1, Kind::Handoff, "{said:?}");
        assert_eq!(said[1], (to, Kind::Answer, "I have read the note."));
        assert_eq!(
            said[2],
            (to, Kind::Prompt, format!("asked of {to}").as_str())
        );
        assert_eq!(
            said[3],
            (to, Kind::Answer, format!("{to} answered").as_str())
        );
        assert!(
            entries[recorded - 4..]
                .iter()
                .all(|entry| entry.conversation == conversation_of(to)),
            "{entries:?}"
        );
        // It was started on the note, and on nothing it would resume.
        let argv = started_with(&sandbox);
        let prompt = argv.last().unwrap();
        assert!(prompt.starts_with(graveyard::handoff::MARK), "{argv:?}");
        assert!(!argv.iter().any(|arg| arg == to.resume_flag()), "{argv:?}");
        if to == Agent::Agy {
            assert_eq!(argv[argv.len() - 2], "--prompt-interactive", "{argv:?}");
        }
        // The note tells it what the agent before it was asked and answered.
        let note = prompt.split('"').nth(1).unwrap();
        let text = std::fs::read_to_string(note).unwrap();
        assert!(text.contains(&format!("from {from}")), "{text}");
        assert!(text.contains(&format!("> asked of {from}")), "{text}");
        assert!(text.contains(&format!("> {from} answered")), "{text}");
        // It reported the end of a turn, so its word about turns counts now.
        assert!(activity::trusted(sandbox.state(), to), "{to}");
        let snapshot = model::collect(&sandbox.store, &[], false);
        let row = snapshot.find(KEY).unwrap();
        assert_eq!((row.agent, row.status), (to, Status::Waiting));
        assert!(native::alive(&team), "the daemon outlives {from}");
    }
    assert_eq!(
        seats::holders(&dir),
        [Agent::Agy, Agent::Claude, Agent::Grok]
    );

    // Back to agy, which held the session two agents ago. It reopens its own
    // conversation, with the prompt as the value of the flag agy takes it in,
    // and is told what Grok and Codex did, not what it did itself.
    script(&sandbox, "");
    let Handed::Started(_) = hand_over(&sandbox, Agent::Agy) else {
        panic!("the hand-over back to agy was refused");
    };
    wait_for_agent(&sandbox, Agent::Agy, AGY_CONVERSATION);
    let argv = started_with(&sandbox);
    let reopened = argv.iter().position(|arg| arg == "--conversation").unwrap();
    assert_eq!(argv[reopened + 1], AGY_CONVERSATION, "{argv:?}");
    assert_eq!(argv[reopened + 2], "--prompt-interactive", "{argv:?}");
    assert_eq!(reopened + 3, argv.len() - 1, "{argv:?}");
    let note = argv.last().unwrap().split('"').nth(1).unwrap().to_owned();
    let text = std::fs::read_to_string(note).unwrap();
    assert!(text.contains("You held this session before."), "{text}");
    assert!(
        text.contains("> asked of grok") && text.contains("> codex answered"),
        "{text}"
    );
    assert!(
        !text.contains("asked of agy") && !text.contains("asked of claude"),
        "{text}"
    );
    assert!(native::alive(&team));
    native::signal(&team, libc::SIGKILL);
}

#[test]
fn a_grok_coordinator_reports_through_hooks_in_its_own_home() {
    let sandbox = Sandbox::new();
    let dir = runtime::coordinator_dir(sandbox.state(), KEY).unwrap();
    // Grok also runs the hooks it finds in Claude Code's settings, so
    // Graveyard's Claude hook fires in a Grok session too.
    script(
        &sandbox,
        "claude!SessionStart\nUserPromptSubmit:asked of grok\nclaude!UserPromptSubmit:asked of grok\nStop:grok answered\n",
    );
    launch_as(&sandbox, KEY, Agent::Grok);
    wait_for_agent(&sandbox, Agent::Grok, GROK_CONVERSATION);
    let done = sandbox.state().join(format!("fake-done-{KEY}"));
    wait_for("the scripted events", PATIENCE, || done.is_file());
    // Its hooks are a file in the coordinator's private Grok home. Nothing of
    // the person's own Grok configuration is edited.
    let hooks: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("grok-home/hooks/graveyard.json")).unwrap())
            .unwrap();
    for event in ["SessionStart", "UserPromptSubmit", "Stop", "StopCancelled"] {
        let command = hooks["hooks"][event][0]["hooks"][0]["command"]
            .as_str()
            .unwrap_or_else(|| panic!("no {event} hook: {hooks}"));
        assert!(command.ends_with(" hook grok --quiet"), "{command}");
        assert!(
            command.contains(sandbox.state().to_str().unwrap()),
            "{command}"
        );
    }
    assert_eq!(hooks["hooks"].as_object().unwrap().len(), 4);
    // The turn is recorded once, by Grok's own hook. The Claude hook that
    // fired beside it belongs to another agent: it records nothing, and it is
    // not reported as a failure either.
    let said: Vec<(Kind, String)> = thread::read(&dir)
        .into_iter()
        .map(|entry| (entry.kind, entry.text))
        .collect();
    assert_eq!(
        said,
        [
            (Kind::Prompt, "asked of grok".to_owned()),
            (Kind::Answer, "grok answered".to_owned()),
        ]
    );
    let health = sandbox.store.health_status().unwrap();
    assert_eq!(
        health.get("hook.grok").map(String::as_str),
        Some("captured")
    );
    assert!(!health.contains_key("hook.claude"), "{health:?}");
    let row = model::collect(&sandbox.store, &[], false);
    assert_eq!(row.find(KEY).unwrap().status, Status::Waiting);
}
