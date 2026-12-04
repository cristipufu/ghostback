#![allow(clippy::unwrap_used, clippy::expect_used)]

use graveyard::acpee::{accepted_version, is_coordinator_daemon, parse_status};

const NESTED: &str = r#"{"timed_out":false,"seq":1,"agents":[
  {"agent":{"id":"agt_1","name":"builder","profile_id":"codex","role":"builder","status":"running_turn","cwd":"/tmp/r"},
   "activity":{"last_thought":null,"last_assistant_line":"editing auth","current_tool_title":"Edit","plan_summary":null},
   "pending_interrupt":null},
  {"agent":{"id":"agt_old","name":"old","profile_id":"codex","role":"old","status":"terminated","cwd":"/tmp"},
   "activity":{},"pending_interrupt":null},
  {"id":"agt_wait","name":"reviewer","profile_id":"agy","role":"reviewer","status":"awaiting_interrupt","cwd":"/tmp/r",
   "pending_interrupt":{"kind":"permission"}}
]}"#;

#[test]
fn status_json_becomes_sidebar_workers() {
    let workers = parse_status(NESTED, "0195f2b0-7c10-7000-8000-000000000001");
    assert_eq!(workers.len(), 2);
    assert_eq!(workers[0].id, "agt_1");
    assert_eq!(workers[0].name, "builder");
    assert_eq!(workers[0].last_line.as_deref(), Some("editing auth"));
    assert_eq!(workers[0].current_tool.as_deref(), Some("Edit"));
    assert!(!workers[0].waiting);
    assert!(workers[1].waiting);
    assert_eq!(workers[1].name, "reviewer");
    assert!(parse_status(r#"{"daemon":"stopped"}"#, "k").is_empty());
    assert!(parse_status("not json", "k").is_empty());
    // Before 0.2.1 acpee did not say what a subagent runs with.
    assert_eq!(
        (workers[0].model.as_deref(), workers[0].effort.as_deref()),
        (None, None)
    );
    // From 0.2.1 each record carries `model` and `effort`, either of which can
    // be null when the harness does not expose it.
    let reported = parse_status(
        r#"{"timed_out":false,"seq":7,"agents":[
          {"id":"agt_2","name":"builder","profile_id":"claude","role":"builder","group_id":null,
           "worktree_of":null,"workspace_mode":"git_worktree","repo_root":"/tmp/r","cwd":"/tmp/r",
           "worktree_branch":"acpee/agt_2","acp_session_id":"s1","model":"opus-test","effort":"xhigh",
           "created_at_epoch_ms":1,"status":"running_turn",
           "activity":{"current_tool_title":"Edit"},"pending_interrupt":null},
          {"id":"agt_3","name":"advisor","profile_id":"grok","role":"advisor","status":"idle",
           "cwd":"/tmp/r","model":"grok-test","effort":null},
          {"id":"agt_4","name":"plain","profile_id":"agy","role":"custom","status":"idle",
           "cwd":"/tmp/r","model":null,"effort":null}
        ],"tasks":[],"pending_interrupts":[]}"#,
        "k",
    );
    let runs: Vec<_> = reported
        .iter()
        .map(|worker| (worker.model.as_deref(), worker.effort.as_deref()))
        .collect();
    assert_eq!(
        runs,
        [
            (Some("opus-test"), Some("xhigh")),
            (Some("grok-test"), None),
            (None, None)
        ]
    );
    assert_eq!(reported[0].profile_id, "claude");
    assert_eq!(reported[0].current_tool.as_deref(), Some("Edit"));
}

/// A record exactly as `acpee status` 0.2.2 prints it for a live Codex builder:
/// flat, with what the subagent is doing beside its identity.
const LIVE: &str = r#"{"timed_out":false,"seq":1796136837757849,"agents":[
  {"id":"agt_81ba62463c1f4c4eb888640bf8d8a531","name":"b-0.1-sign-cli-updates","profile_id":"codex",
   "role":"builder","group_id":"grp_p0","worktree_of":null,"workspace_mode":"git_worktree",
   "repo_root":"/code/culprit","cwd":"/state/worktrees/agt_81ba62463c1f4c4eb888640bf8d8a531",
   "worktree_branch":"acpee/agt_81ba62463c1f4c4eb888640bf8d8a531",
   "acp_session_id":"01a23221-7c89-7240-81e8-817422000000","model":"gpt-6.2-astra","effort":"xhigh",
   "created_at_epoch_ms":1796137383361,"status":"running_turn",
   "last_thought":"**Implementing mjs test**",
   "last_assistant_line":"ner. The CLI regression test i",
   "current_tool_title":"cargo test --locked -p culprit","plan_summary":null,"pending_interrupt":null},
  {"id":"agt_d42ef5ecc9ba4f5f96380674f52db502","name":"b-0.2-run-read-only","profile_id":"codex",
   "role":"builder","status":"running_turn","cwd":"/state/worktrees/agt_d42e",
   "last_thought":"**Selecting formatting strategy**","last_assistant_line":"a fourth. The journal has",
   "current_tool_title":null,"plan_summary":null,"pending_interrupt":null},
  {"id":"agt_27e49a698a9a4c1c900512c5cacc9112","name":"b-0.13-query-store-probe","profile_id":"codex",
   "role":"builder","status":"idle","cwd":"/state/worktrees/agt_27e4",
   "last_thought":null,"last_assistant_line":null,"current_tool_title":null,"pending_interrupt":null}
],"tasks":[],"pending_interrupts":[]}"#;

#[test]
fn what_a_subagent_is_doing_is_read_from_the_flat_record() {
    let workers = parse_status(LIVE, "k");
    assert_eq!(workers.len(), 3);
    // The tool it is running, as acpee titles it.
    assert_eq!(
        workers[0].current_tool.as_deref(),
        Some("cargo test --locked -p culprit")
    );
    assert_eq!(
        (workers[0].model.as_deref(), workers[0].effort.as_deref()),
        (Some("gpt-6.2-astra"), Some("xhigh"))
    );
    // Between tools, its last thought, without the emphasis marks around it.
    assert_eq!(workers[1].current_tool, None);
    assert_eq!(
        workers[1].last_line.as_deref(),
        Some("Selecting formatting strategy")
    );
    // Nothing to say yet: only its state.
    assert_eq!(
        (
            workers[2].current_tool.as_deref(),
            workers[2].last_line.as_deref()
        ),
        (None, None)
    );
    assert_eq!(workers[2].status, "idle");
}

#[test]
fn version_line_accepts_the_compatible_range() {
    assert!(accepted_version("acpee 0.1.1\n"));
    assert!(accepted_version("acpee 0.2.0"));
    assert!(accepted_version("acpee 0.2.1"));
    assert!(accepted_version("acpee v0.1.2"));
    assert!(accepted_version("acpee 0.2.0-rc.1"));
    assert!(accepted_version("acpee 0.1.1+build.7"));
    assert!(!accepted_version("acpee 0.1.0"));
    assert!(!accepted_version("0.1.1"));
    assert!(!accepted_version("acpee"));
    assert!(!accepted_version("acpee 0.1"));
}

#[test]
fn only_this_coordinators_acpee_process_counts_as_its_daemon() {
    let dir = std::path::Path::new("/state/coordinators/0195f2b0-7c10-7000-8000-0000000000aa");
    let argv = |args: &[&str]| args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
    assert!(is_coordinator_daemon(
        "acpee",
        &argv(&["acpee", "--state-dir", &dir.to_string_lossy(), "daemon"]),
        dir
    ));
    // The coordinator's own agent names the directory too, but it is not acpee.
    assert!(!is_coordinator_daemon(
        "claude",
        &argv(&[
            "claude",
            "--mcp-config",
            &dir.join("mcp.json").to_string_lossy()
        ]),
        dir
    ));
    // Another coordinator's daemon.
    assert!(!is_coordinator_daemon(
        "acpee",
        &argv(&[
            "acpee",
            "--state-dir",
            "/state/coordinators/other",
            "daemon"
        ]),
        dir
    ));
    assert!(!is_coordinator_daemon(
        "cargo",
        &argv(&["cargo", "test"]),
        dir
    ));
}

// Reads live processes, which has a macOS implementation only.
#[cfg(target_os = "macos")]
#[test]
fn stop_refuses_a_pid_that_is_not_the_daemon_and_keeps_the_record() {
    use graveyard::acpee::stop_daemon;
    use graveyard::runtime::coordinator_dir;
    let root = tempfile::tempdir().unwrap();
    let key = "0195f2b0-7c10-7000-8000-0000000000aa";
    let dir = coordinator_dir(root.path(), key).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    // No daemon record: nothing to stop.
    assert!(stop_daemon(&dir).is_ok());
    // This test process is never signalled.
    std::fs::write(
        dir.join("daemon.json"),
        serde_json::json!({ "pid": std::process::id() }).to_string(),
    )
    .unwrap();
    let error = stop_daemon(&dir).unwrap_err();
    assert!(error.to_string().contains("left running"));
    // A live process that is not acpee is left alone and reported.
    std::fs::write(
        dir.join("daemon.json"),
        serde_json::json!({ "pid": std::os::unix::process::parent_id() }).to_string(),
    )
    .unwrap();
    let error = stop_daemon(&dir).unwrap_err();
    assert!(error.to_string().contains("not the acpee daemon"));
    assert!(dir.join("daemon.json").is_file());
    assert!(coordinator_dir(root.path(), "../escape").is_err());
}

// The four reports below are what acpee 0.3.0 printed for real subagents in a
// throwaway repository, with the temporary paths replaced.
const DRY_RUN: &str = include_str!("data/acpee/dry-run.json");
const TEARDOWN: &str = include_str!("data/acpee/teardown.json");
const TEARDOWN_KEPT: &str = include_str!("data/acpee/teardown-kept.json");
const REFUSED: &str = include_str!("data/acpee/refused.json");
const EMPTY: &str = r#"{"agents":[],"orphans":[],"totals":{"agents":0,"with_uncommitted":0,"with_unmerged":0},"kept_branches":[],"daemon_stopped":false}"#;

#[test]
fn a_teardown_report_counts_workspaces_not_agents() {
    use graveyard::acpee::parse_teardown;
    // Three builders and a reviewer that works in one builder's worktree. One
    // worktree has two uncommitted files; acpee's own total counts it twice,
    // once for each agent in it.
    let dry = parse_teardown(DRY_RUN).unwrap();
    assert_eq!(
        (dry.workspaces, dry.uncommitted, dry.unchecked),
        (3, 1, 0),
        "{dry:?}"
    );
    assert!(dry.started && dry.clean());
    // The builder that committed keeps its branch.
    assert_eq!(dry.kept_branches.len(), 1);
    assert!(dry.kept_branches[0].starts_with("acpee/agt_"));
    // The real run says the same about what it removed.
    let real = parse_teardown(TEARDOWN).unwrap();
    assert_eq!((real.workspaces, real.uncommitted), (3, 1));
    assert!(real.started && real.clean());
    assert_eq!(real.kept_branches, dry.kept_branches);
    // Nothing to tear down is a report too.
    let empty = parse_teardown(EMPTY).unwrap();
    assert_eq!(
        empty,
        graveyard::acpee::Teardown {
            started: true,
            ..Default::default()
        }
    );
}

#[test]
fn a_teardown_report_names_what_acpee_kept_and_why() {
    use graveyard::acpee::parse_teardown;
    // One worktree had been switched to another branch. acpee removed the
    // others, kept that one and said so.
    let kept = parse_teardown(TEARDOWN_KEPT).unwrap();
    assert!(kept.started);
    assert_eq!(
        kept.kept,
        [
            "b-switched: owned worktree has switched branches or detached HEAD; preserve it for inspection"
        ]
    );
    assert_eq!(kept.failure, None);
    assert!(!kept.clean());
    // A daemon started by an older acpee refuses before it looks at anything.
    let refused = parse_teardown(REFUSED).unwrap();
    assert!(!refused.started);
    assert_eq!(refused.workspaces, 0);
    assert!(refused.kept.is_empty() && !refused.clean());
    assert!(
        refused
            .failure
            .as_deref()
            .unwrap()
            .contains("must support teardown"),
        "{refused:?}"
    );
    // A workspace acpee could not inspect is not called clean.
    let unknown = parse_teardown(
        r#"{"agents":[{"id":"a","name":"b","cwd":"/w/a","removes":"worktree","uncommitted_files":null,"error":null}],"orphans":[
            {"id":"o","cwd":"/w/o","removes":"worktree","uncommitted_files":4,"error":null}],"kept_branches":[]}"#,
    )
    .unwrap();
    assert_eq!(
        (unknown.workspaces, unknown.uncommitted, unknown.unchecked),
        (2, 1, 1)
    );
    // Anything else is not a report.
    for text in ["", "acpee 0.3.0", "[]", "{}", r#"{"daemon":"stopped"}"#] {
        assert!(parse_teardown(text).is_none(), "{text}");
    }
}

/// A stand-in `acpee` that prints canned replies, one per `teardown` call, and
/// counts the calls. `replies` are `(exit status, standard output)`.
///
/// The program is the script checked in beside the reports, reached through a
/// symbolic link in a directory of this stand-in's own. A test must not write
/// a program and run it: on Linux that fails with "Text file busy" whenever
/// another test forks while the file is still open for writing.
#[cfg(unix)]
struct FakeAcpee {
    root: tempfile::TempDir,
}

#[cfg(unix)]
impl FakeAcpee {
    fn new(version: &str, replies: &[(i32, &str)]) -> Self {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("version"), version).unwrap();
        for (index, (status, body)) in replies.iter().enumerate() {
            std::fs::write(root.path().join(format!("reply-{index}")), body).unwrap();
            std::fs::write(
                root.path().join(format!("status-{index}")),
                status.to_string(),
            )
            .unwrap();
        }
        std::os::unix::fs::symlink(
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/acpee/fake-acpee"),
            root.path().join("acpee"),
        )
        .unwrap();
        Self { root }
    }

    fn path(&self) -> std::path::PathBuf {
        self.root.path().join("acpee")
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.root.path().join("args"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

#[cfg(unix)]
#[test]
fn retiring_asks_acpee_to_tear_down_and_reports_what_it_kept() {
    use graveyard::acpee::retire_with;
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("coordinator");
    std::fs::create_dir(&dir).unwrap();

    // Everything acpee made is gone: the directory can go too.
    let acpee = FakeAcpee::new("0.3.0", &[(0, TEARDOWN)]);
    let retired = retire_with(Some(&acpee.path()), &dir);
    assert!(retired.removable && !retired.busy, "{retired:?}");
    assert_eq!(retired.problem, None);
    assert_eq!(retired.kept_branches.len(), 1);
    assert_eq!(
        acpee.calls(),
        [format!("--state-dir {} teardown", dir.display())]
    );

    // acpee kept a worktree: the directory stays and the reason is passed on.
    let acpee = FakeAcpee::new("0.3.0", &[(1, TEARDOWN_KEPT)]);
    let retired = retire_with(Some(&acpee.path()), &dir);
    assert!(!retired.removable, "{retired:?}");
    // The line leads with what was kept, so it still reads when a narrow
    // sidebar cuts it short.
    assert_eq!(
        retired.problem.as_deref(),
        Some(
            "acpee kept b-switched: owned worktree has switched branches or detached HEAD; preserve it for inspection"
        )
    );
    assert_eq!(acpee.calls().len(), 1);

    // No report at all: nothing is assumed, so nothing is deleted.
    let acpee = FakeAcpee::new("0.3.0", &[(3, "not json")]);
    let retired = retire_with(Some(&acpee.path()), &dir);
    assert!(!retired.removable, "{retired:?}");
    assert!(retired.problem.unwrap().contains("printed no report"));

    // A directory that is already gone needs nothing, and is not made again.
    let acpee = FakeAcpee::new("0.3.0", &[(0, TEARDOWN)]);
    let gone = home.path().join("gone");
    assert!(retire_with(Some(&acpee.path()), &gone).removable);
    assert!(acpee.calls().is_empty() && !gone.exists());
}

#[cfg(unix)]
#[test]
fn a_daemon_from_an_older_acpee_is_stopped_then_torn_down() {
    use graveyard::acpee::{preview_with, retire_with};
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("coordinator");
    std::fs::create_dir(&dir).unwrap();

    // The running daemon cannot tear down. With it stopped, the same command
    // works on the state it left, so it is asked a second time.
    let acpee = FakeAcpee::new("0.3.0", &[(1, REFUSED), (0, TEARDOWN)]);
    let retired = retire_with(Some(&acpee.path()), &dir);
    assert!(retired.removable, "{retired:?}");
    assert_eq!(acpee.calls().len(), 2);

    // Still refused: the directory stays and the refusal is passed on.
    let acpee = FakeAcpee::new("0.3.0", &[(1, REFUSED), (1, REFUSED)]);
    let retired = retire_with(Some(&acpee.path()), &dir);
    assert!(!retired.removable, "{retired:?}");
    let problem = retired.problem.unwrap();
    assert!(
        problem.starts_with("acpee could not tear down: "),
        "{problem}"
    );
    assert!(problem.contains("must support teardown"), "{problem}");
    assert_eq!(acpee.calls().len(), 2);

    // An acpee older than teardown is never asked for one. Its daemon is
    // stopped and the directory goes, worktrees included, as it always did.
    let acpee = FakeAcpee::new("0.2.3", &[(0, TEARDOWN)]);
    let retired = retire_with(Some(&acpee.path()), &dir);
    assert!(
        retired.removable && retired.problem.is_none(),
        "{retired:?}"
    );
    assert!(acpee.calls().is_empty());
    assert!(preview_with(&acpee.path(), &dir).is_none());
    assert!(acpee.calls().is_empty());
    // The same without any acpee.
    assert!(retire_with(None, &dir).removable);
}

#[cfg(unix)]
#[test]
fn a_preview_changes_nothing_and_admits_what_it_cannot_know() {
    use graveyard::acpee::preview_with;
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("coordinator");
    std::fs::create_dir(&dir).unwrap();
    let acpee = FakeAcpee::new("0.3.0", &[(0, DRY_RUN), (1, REFUSED), (2, "")]);
    let preview = preview_with(&acpee.path(), &dir).unwrap();
    assert_eq!((preview.workspaces, preview.uncommitted), (3, 1));
    assert_eq!(
        acpee.calls(),
        [format!("--state-dir {} teardown --dry-run", dir.display())]
    );
    // A refusal and a failure are both "cannot say", never "nothing to lose".
    assert!(preview_with(&acpee.path(), &dir).is_none());
    assert!(preview_with(&acpee.path(), &dir).is_none());
    // Only the directory it was given, and nothing in it, was touched.
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    assert!(preview_with(&acpee.path(), &home.path().join("gone")).is_none());
}

#[cfg(unix)]
#[test]
fn one_coordinator_is_torn_down_by_one_process_at_a_time() {
    use graveyard::acpee::retire_with;
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("coordinator");
    std::fs::create_dir(&dir).unwrap();
    let acpee = FakeAcpee::new("0.3.0", &[(0, TEARDOWN)]);
    // The sidebar is tearing it down. The watcher is told to come back later
    // and acpee is not run a second time.
    let held = graveyard::files::Lock::acquire(&dir.join("teardown.lock")).unwrap();
    let retired = retire_with(Some(&acpee.path()), &dir);
    assert!(retired.busy && !retired.removable, "{retired:?}");
    assert!(acpee.calls().is_empty());
    drop(held);
    assert!(retire_with(Some(&acpee.path()), &dir).removable);
    assert_eq!(acpee.calls().len(), 1);
}

#[test]
fn a_status_that_cannot_be_read_is_not_an_empty_one() {
    use graveyard::acpee::read_status;
    // Text that is not a status says nothing about the subagents.
    for text in ["", "acpee: daemon busy", "[]", "{}", r#"{"error":"x"}"#] {
        assert_eq!(read_status(text, "k"), None, "{text}");
    }
    // A stopped daemon and an empty list both say there are none.
    assert_eq!(
        read_status(r#"{"daemon":"stopped"}"#, "k"),
        Some(Vec::new())
    );
    assert_eq!(read_status(r#"{"agents":[]}"#, "k"), Some(Vec::new()));
    assert_eq!(read_status(LIVE, "k").map(|workers| workers.len()), Some(3));
}

#[cfg(unix)]
#[test]
fn a_failed_read_of_subagents_is_told_apart_from_none() {
    use graveyard::acpee::load_workers_with;
    use graveyard::runtime::coordinator_dir;
    let home = tempfile::tempdir().unwrap();
    let with_daemon = "0195f2b0-7c10-7000-8000-0000000000aa".to_owned();
    let without = "0195f2b0-7c10-7000-8000-0000000000bb".to_owned();
    for key in [&with_daemon, &without] {
        std::fs::create_dir_all(coordinator_dir(home.path(), key).unwrap()).unwrap();
    }
    let dir = coordinator_dir(home.path(), &with_daemon).unwrap();
    std::fs::write(dir.join("daemon.json"), "{}").unwrap();
    let keys = [with_daemon.clone(), without.clone()];
    let read = |acpee: Option<&FakeAcpee>| {
        let path = acpee.map(FakeAcpee::path);
        load_workers_with(path.as_deref(), home.path(), &keys)
    };

    // A good answer. The coordinator that never started a daemon has no
    // subagents, and acpee is not run for it.
    let acpee = FakeAcpee::new("0.3.0", &[(0, LIVE)]);
    // A busy daemon can answer correctly after the old 1.5 second cutoff.
    std::fs::write(acpee.root.path().join("delay"), "2").unwrap();
    let answer = read(Some(&acpee));
    assert_eq!(answer[0].0, with_daemon);
    assert_eq!(answer[0].1.as_ref().map(Vec::len), Some(3));
    assert_eq!(answer[1], (without.clone(), Some(Vec::new())));
    assert_eq!(
        acpee.calls(),
        [format!("--state-dir {} status", dir.display())]
    );

    // acpee fails, prints something else, or is missing for a moment, as it
    // is while Homebrew replaces it: nothing is known, which is not "none".
    for acpee in [
        FakeAcpee::new("0.3.0", &[(1, LIVE)]),
        FakeAcpee::new("0.3.0", &[(0, "upgrading")]),
    ] {
        assert_eq!(read(Some(&acpee))[0].1, None);
    }
    let answer = read(None);
    assert_eq!(answer[0].1, None);
    assert_eq!(answer[1].1, Some(Vec::new()));

    // A long run's status is large: every finished task with its report.
    let padding = "x".repeat(3 * 1_048_576);
    let large = LIVE.replacen(
        "\"tasks\":[]",
        &format!("\"tasks\":[{{\"outcome\":\"{padding}\"}}]"),
        1,
    );
    assert!(large.len() > 3 * 1_048_576);
    let acpee = FakeAcpee::new("0.3.0", &[(0, &large)]);
    assert_eq!(read(Some(&acpee))[0].1.as_ref().map(Vec::len), Some(3));
}

/// A running program whose file was deleted after it started. An upgrade
/// leaves processes like this: Homebrew removes the old version, and macOS can
/// then no longer say what path the process runs from.
#[cfg(target_os = "macos")]
struct Orphan {
    child: std::process::Child,
    started_from: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

#[cfg(target_os = "macos")]
impl Orphan {
    fn start(name: &str, args: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("main.rs");
        std::fs::write(
            &source,
            "fn main() { std::thread::sleep(std::time::Duration::from_secs(120)); }",
        )
        .unwrap();
        let program = dir.path().join(name);
        let built = std::process::Command::new("rustc")
            .arg("-o")
            .arg(&program)
            .arg(&source)
            .output()
            .expect("rustc builds the stand-in program");
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        let child = std::process::Command::new(&program)
            .args(args)
            .spawn()
            .unwrap();
        let started = std::time::Instant::now();
        while graveyard::native::process(child.id()).is_err() {
            assert!(started.elapsed() < std::time::Duration::from_secs(5));
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        std::fs::remove_file(&program).unwrap();
        let orphan = Self {
            child,
            started_from: program,
            _dir: dir,
        };
        // The condition under test is real: macOS has no path for it any more.
        let mut path = vec![0u8; 4096];
        // SAFETY: the buffer is writable for the length given; only this pid is read.
        let length =
            unsafe { libc::proc_pidpath(orphan.child.id() as i32, path.as_mut_ptr().cast(), 4096) };
        assert!(
            length <= 0,
            "macOS still reports a path for a deleted program"
        );
        orphan
    }
}

#[cfg(target_os = "macos")]
impl Drop for Orphan {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(target_os = "macos")]
#[test]
fn a_process_is_still_read_after_its_program_file_is_deleted() {
    let orphan = Orphan::start("old-version", &["pty-host", "--id", "abc"]);
    let pid = orphan.child.id();
    // It is the same process as before: same key, same name, same arguments.
    // Its path is the one it was started from, which no longer exists.
    for process in [
        graveyard::native::process(pid).unwrap(),
        graveyard::capture::inspect_process(pid).unwrap(),
    ] {
        assert_eq!(process.pid, pid);
        assert_eq!(process.name, "old-version");
        assert_eq!(process.executable, orphan.started_from);
        assert!(!process.executable.exists());
        assert_eq!(&process.argv[1..], ["pty-host", "--id", "abc"]);
        assert!(graveyard::native::alive(&process.key()));
    }
    assert_eq!(
        graveyard::native::process_identity(pid).unwrap().executable,
        orphan.started_from
    );
    // A process that is really gone is still an error, not an empty answer.
    drop(orphan);
    assert!(graveyard::native::process(pid).is_err());
}

#[cfg(target_os = "macos")]
#[test]
fn a_daemon_is_stopped_even_after_an_upgrade_deleted_its_program() {
    use graveyard::acpee::stop_daemon;
    use graveyard::runtime::coordinator_dir;
    use std::os::unix::process::ExitStatusExt;
    let root = tempfile::tempdir().unwrap();
    let dir = coordinator_dir(root.path(), "0195f2b0-7c10-7000-8000-0000000000aa").unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    // A daemon for this coordinator, started by a version that is gone now.
    let state = dir.to_string_lossy().into_owned();
    let mut daemon = Orphan::start("acpee", &["--state-dir", &state, "daemon", "run"]);
    std::fs::write(
        dir.join("daemon.json"),
        serde_json::json!({ "pid": daemon.child.id() }).to_string(),
    )
    .unwrap();
    // It used to be taken for a daemon that had already exited, and was left
    // running with its subagents.
    stop_daemon(&dir).unwrap();
    let asked = std::time::Instant::now();
    let status = loop {
        if let Some(status) = daemon.child.try_wait().unwrap() {
            break status;
        }
        assert!(
            asked.elapsed() < std::time::Duration::from_secs(5),
            "the daemon was not stopped"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert_eq!(status.signal(), Some(libc::SIGTERM));
}
