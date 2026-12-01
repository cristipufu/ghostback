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
