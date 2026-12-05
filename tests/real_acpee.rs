//! Graveyard against the real `acpee`: real subagents, with real worktrees, in
//! a throwaway repository and state directory.
//!
//! Ignored by default. They need acpee 0.3.0 or newer and `python3`, and they
//! start processes. Run them one at a time:
//!
//! ```text
//! cargo test --test real_acpee -- --ignored --test-threads=1
//! ```
//!
//! `tests/real/acpee/spawn.py` plays the coordinator: it starts subagents
//! through `acpee stdio`, as an agent would. `tests/real/acpee/bin/grok` plays
//! every subagent. `tests/real/acpee/takeover.py` plays the acpee connection of
//! an agent a coordinator was handed to.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use graveyard::acpee::{self, preview_with, retire_with};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Fixture {
    _root: tempfile::TempDir,
    /// Everything the fixture starts has this path in its command line.
    base: PathBuf,
    repo: PathBuf,
    /// The coordinator's private directory, which is acpee's state directory.
    state: PathBuf,
    coordinator: Child,
}

impl Fixture {
    /// Starts three builders and a reviewer under `acpee`. One worktree is left
    /// clean, one with two uncommitted files, one with a commit. With
    /// `switched`, a fourth is moved to another branch.
    fn new(acpee: &Path, switched: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        // The real path: macOS reaches a temporary directory through a link.
        let base = root.path().canonicalize().unwrap();
        let (repo, state) = (base.join("repo"), base.join("state"));
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(repo.join("README.md"), "# fixture\n").unwrap();
        for args in [
            vec!["init", "-q", "-b", "main", "."],
            vec!["add", "README.md"],
            vec!["commit", "-q", "-m", "First"],
        ] {
            assert!(git(&repo, &args).status.success());
        }
        let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/real/acpee");
        // The stand-in harness is copied here, so each subagent's command line
        // names this fixture and a leftover one can be found.
        let bin = base.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::copy(here.join("bin/grok"), bin.join("grok")).unwrap();
        let path = std::env::join_paths(
            std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        let mut command = Command::new("python3");
        command
            .arg("-IB")
            .arg(here.join("spawn.py"))
            .args([&state, &repo])
            .arg(acpee)
            .env("PATH", path)
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        if switched {
            command.arg("--switched");
        }
        let coordinator = command
            .spawn()
            .expect("python3 runs the stand-in coordinator");
        let started = Instant::now();
        while !state.join("fixture-ready").is_file() {
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "the subagents did not start"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        Self {
            _root: root,
            base,
            repo,
            state,
            coordinator,
        }
    }

    /// What Graveyard does first when a coordinator is closed: its agent goes.
    fn stop_coordinator(&mut self) {
        let _ = self.coordinator.kill();
        let _ = self.coordinator.wait();
    }

    fn worktrees(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.state.join("worktrees"))
            .map(|entries| {
                entries
                    .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    fn branches(&self) -> Vec<String> {
        String::from_utf8(git(&self.repo, &["branch", "--format=%(refname:short)"]).stdout)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// What is still running for this fixture: the daemon, its connection to
    /// the coordinator, and every subagent.
    fn processes(&self) -> Vec<String> {
        let out = Command::new("pgrep")
            .arg("-fl")
            .arg(self.base.to_string_lossy().as_ref())
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop_coordinator();
        // Whatever the test left running for this state directory goes with it.
        let _ = Command::new("pkill")
            .arg("-f")
            .arg(self.base.to_string_lossy().as_ref())
            .status();
    }
}

fn git(repo: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
        .arg("-C")
        .arg(repo)
        .args([
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap()
}

/// The installed `acpee`, when it is new enough to tear down.
fn modern() -> Option<PathBuf> {
    let found = acpee::find().filter(|binary| {
        let version = Command::new(binary).arg("--version").output().unwrap();
        let text = String::from_utf8_lossy(&version.stdout).into_owned();
        let mut parts = text
            .trim()
            .trim_start_matches("acpee ")
            .split('.')
            .filter_map(|part| part.parse::<u64>().ok());
        (parts.next().unwrap_or(0), parts.next().unwrap_or(0)) >= (0, 3)
    });
    if found.is_none() {
        eprintln!("skipped: no acpee 0.3.0 or newer is installed");
    }
    found
}

#[test]
#[ignore = "needs the real acpee and starts processes"]
fn teardown_removes_what_acpee_made_and_keeps_committed_work() {
    let Some(acpee) = modern() else { return };
    let mut fixture = Fixture::new(&acpee, false);
    assert_eq!(fixture.worktrees().len(), 3);
    // The coordinator, its connection, the daemon and four subagents.
    assert!(fixture.processes().len() >= 7, "{:?}", fixture.processes());

    // The close question: three worktrees would go, one of them with work
    // nobody committed. Asking changes nothing.
    let preview = preview_with(&acpee, &fixture.state).expect("acpee answers the dry run");
    assert_eq!(
        (preview.workspaces, preview.uncommitted, preview.unchecked),
        (3, 1, 0),
        "{preview:?}"
    );
    assert_eq!(preview.kept_branches.len(), 1);
    assert_eq!(fixture.worktrees().len(), 3);
    assert_eq!(fixture.branches().len(), 4);

    fixture.stop_coordinator();
    let retired = retire_with(Some(&acpee), &fixture.state);
    assert!(retired.removable, "{retired:?}");
    assert_eq!(retired.problem, None);
    // Nothing of acpee's is left running or on disk, and the repository has no
    // stale worktree. The one branch with a commit is still there.
    assert!(fixture.worktrees().is_empty());
    assert!(fixture.processes().is_empty(), "{:?}", fixture.processes());
    let branches = fixture.branches();
    assert_eq!(branches.len(), 2, "{branches:?}");
    assert_eq!(retired.kept_branches.len(), 1);
    assert!(branches.contains(&retired.kept_branches[0]), "{branches:?}");
    let listed = String::from_utf8(git(&fixture.repo, &["worktree", "list"]).stdout).unwrap();
    assert_eq!(listed.lines().count(), 1, "{listed}");
    // Asked again, there is nothing left to do and nothing goes wrong.
    assert!(retire_with(Some(&acpee), &fixture.state).removable);
}

#[test]
#[ignore = "needs the real acpee and starts processes"]
fn a_worktree_acpee_will_not_remove_is_kept_and_named() {
    let Some(acpee) = modern() else { return };
    let mut fixture = Fixture::new(&acpee, true);
    assert_eq!(fixture.worktrees().len(), 4);
    fixture.stop_coordinator();
    let retired = retire_with(Some(&acpee), &fixture.state);
    // The subagents are stopped and three worktrees are gone. The one that was
    // moved to another branch is still on disk, so the directory must stay.
    assert!(!retired.removable, "{retired:?}");
    let problem = retired.problem.unwrap();
    assert!(
        problem.starts_with("acpee kept b-switched: owned worktree has switched"),
        "{problem}"
    );
    assert_eq!(fixture.worktrees().len(), 1);
    assert!(fixture.processes().is_empty(), "{:?}", fixture.processes());
}

/// An `acpee` from before `teardown`: `GRAVEYARD_OLD_ACPEE`, or a 0.2 release
/// Homebrew still keeps.
#[cfg(target_os = "macos")]
fn older() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("GRAVEYARD_OLD_ACPEE") {
        return Some(PathBuf::from(path));
    }
    ["0.2.3", "0.2.2", "0.2.1"]
        .iter()
        .map(|version| PathBuf::from(format!("/opt/homebrew/Cellar/acpee/{version}/bin/acpee")))
        .find(|path| path.is_file())
}

// Stopping a daemon by its recorded pid reads live processes, which has a
// macOS implementation only.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs the real acpee and starts processes"]
fn a_daemon_started_by_an_older_acpee_is_stopped_then_torn_down() {
    let Some(acpee) = modern() else { return };
    let Some(old) = older() else {
        eprintln!("skipped: no acpee older than 0.3.0 to start the daemon with");
        return;
    };
    // The coordinator started under the old acpee and is still running when
    // acpee is upgraded: its daemon cannot answer a teardown.
    let mut fixture = Fixture::new(&old, false);
    assert!(preview_with(&acpee, &fixture.state).is_none());
    assert_eq!(fixture.worktrees().len(), 3);
    assert!(fixture.processes().len() >= 7, "{:?}", fixture.processes());

    fixture.stop_coordinator();
    let retired = retire_with(Some(&acpee), &fixture.state);
    assert!(retired.removable, "{retired:?}");
    assert!(fixture.worktrees().is_empty());
    assert!(fixture.processes().is_empty(), "{:?}", fixture.processes());
    assert_eq!(fixture.branches().len(), 2);
}

/// The names of the subagents acpee reports for a coordinator directory.
#[cfg(target_os = "macos")]
fn team(acpee: &Path, dir: &Path) -> Vec<String> {
    let status = Command::new(acpee)
        .arg("--state-dir")
        .arg(dir)
        .arg("status")
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    let mut names: Vec<String> = value["agents"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|agent| agent["status"] != "terminated")
        .map(|agent| agent["name"].as_str().unwrap().to_owned())
        .collect();
    names.sort();
    names
}

/// A coordinator with real subagents is handed to another agent, under a real
/// session host. The stand-in agents are told apart from real ones only by
/// what they are: they report through the real hooks, and each keeps a real
/// acpee connection beside itself, as an agent keeps its MCP servers.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs the real acpee and starts processes"]
fn a_hand_over_leaves_acpees_daemon_and_subagents_to_the_incoming_agent() {
    use common::{Sandbox, test_shell, wait_for};
    use graveyard::lifecycle::Phase;
    use graveyard::runtime::{self, Handed, Launch};
    use graveyard::sessions::Agent;
    use graveyard::{enroll, native};

    let expected_board = std::env::var("GRAVEYARD_TEST_WORK_ITEMS")
        .ok()
        .map(|value| {
            value
                .parse::<bool>()
                .expect("GRAVEYARD_TEST_WORK_ITEMS is a boolean")
        });
    let Some(acpee) = modern() else {
        assert!(
            expected_board.is_none(),
            "handoff release test requires acpee"
        );
        eprintln!("skipped: acpee 0.3.0 or newer is not installed");
        return;
    };
    const KEY: &str = "0195f2b0-7c10-7000-8000-00000000c0f1";
    let patience = Duration::from_secs(60);
    let sandbox = Sandbox::new();
    let state = sandbox.state();
    let dir = runtime::coordinator_dir(state, KEY).unwrap();
    let repo = &sandbox.workspace;
    std::fs::write(repo.join("README.md"), "# fixture\n").unwrap();
    for args in [
        vec!["init", "-q", "-b", "main", "."],
        vec!["add", "README.md"],
        vec!["commit", "-q", "-m", "First"],
    ] {
        assert!(git(repo, &args).status.success());
    }
    // The subagents' harness, on the path of everything the agents start.
    let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/real/acpee");
    let bin = sandbox.root.path().canonicalize().unwrap().join("harness");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::copy(here.join("bin/grok"), bin.join("grok")).unwrap();
    let quote = |path: &Path| common::quote(path);
    // An upgrade can leave the outgoing agent connected to an older daemon.
    let outgoing_binary = std::env::var_os("GRAVEYARD_TEST_OUTGOING_ACPEE")
        .map(PathBuf::from)
        .unwrap_or_else(|| acpee.clone());
    // Claude's acpee connection starts three builders and a reviewer.
    std::fs::write(
        state.join("fake-helper-claude"),
        format!(
            "PATH={}:\"$PATH\" exec python3 -IB {} \"$ACPEE_STATE_DIR\" {} {} --handoff",
            quote(&bin),
            quote(&here.join("spawn.py")),
            quote(repo),
            quote(&outgoing_binary)
        ),
    )
    .unwrap();
    // Codex's connection only asks what is there, and writes it down.
    let handed = state.join("handed.json");
    std::fs::write(
        state.join("fake-helper-codex"),
        format!(
            "exec python3 -IB {} \"$ACPEE_STATE_DIR\" {} {}",
            quote(&here.join("takeover.py")),
            quote(&acpee),
            quote(&handed)
        ),
    )
    .unwrap();

    let launch = Launch::new(KEY.to_owned(), Agent::Claude, repo.clone());
    launch.prepare(state, &acpee).unwrap();
    enroll::enroll(state, KEY).unwrap();
    let command = launch
        .command(state, &acpee, None, None, &test_shell())
        .unwrap();
    runtime::spawn_host(sandbox.exe(), state, KEY, repo, "fixture", Some(&command)).unwrap();
    wait_for("the subagents to start", patience, || {
        dir.join("fixture-ready").is_file()
    });
    let holds =
        |agent: Agent| {
            sandbox.store.binding(KEY).unwrap().is_some_and(|binding| {
                binding.phase == Phase::Active && binding.session.agent == agent
            })
        };
    wait_for("claude to be captured", patience, || holds(Agent::Claude));
    let before = team(&acpee, &dir);
    assert_eq!(before, ["b-clean", "b-committed", "b-dirty", "r-dirty"]);
    let daemon = graveyard::acpee::daemon_pid(&dir)
        .unwrap()
        .expect("a daemon");
    let daemon_key = native::brief(daemon).unwrap().key();

    let outcome = runtime::hand_over(
        &sandbox.store,
        sandbox.exe(),
        &acpee,
        &test_shell(),
        KEY,
        Agent::Codex,
    )
    .unwrap();
    assert!(matches!(outcome, Handed::Started(_)), "{outcome:?}");
    wait_for("codex to take over", patience, || holds(Agent::Codex));
    // The same daemon, by pid and birth time, with the same subagents.
    assert!(native::alive(&daemon_key), "the daemon was stopped");
    assert_eq!(graveyard::acpee::daemon_pid(&dir).unwrap(), Some(daemon));
    assert_eq!(team(&acpee, &dir), before);
    // The incoming agent's own connection is handed that team.
    wait_for("codex's acpee connection to answer", patience, || {
        handed.is_file()
    });
    let answer: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&handed).unwrap()).unwrap();
    let outgoing: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("fixture-ready")).unwrap()).unwrap();
    assert_eq!(answer["assignment"], outgoing["assignment"], "{answer}");
    if let Some(expected) = expected_board {
        assert_eq!(answer["assignment"].is_object(), expected, "{answer}");
    }
    assert_eq!(
        answer["agents"],
        serde_json::json!(["b-clean", "b-committed", "b-dirty", "r-dirty"])
    );
    // And the note it was started on names them, as acpee reported them.
    let note = std::fs::read_to_string(dir.join("handoff/001-to-codex.md")).unwrap();
    for line in [
        "`b-clean` (builder, grok): idle",
        "`b-dirty` (builder, grok): idle",
        "`r-dirty` (reviewer, grok): idle",
    ] {
        assert!(note.contains(line), "{note}");
    }
    assert!(
        note.contains("Not committed:") || note.contains("Nothing is uncommitted."),
        "{note}"
    );

    // Closing it afterwards still ends everything: the agent with its host,
    // then, through acpee, the daemon that no longer hangs under it.
    runtime::kill_pty(state, KEY).unwrap();
    let retired = retire_with(Some(&acpee), &dir);
    assert!(retired.problem.is_none(), "{:?}", retired.problem);
    wait_for("the daemon to stop", patience, || {
        !native::alive(&daemon_key)
    });
}
