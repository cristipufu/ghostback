#![allow(clippy::unwrap_used, clippy::expect_used)]

use graveyard::acpee::{
    accepted_version, command_is_coordinator_daemon, parse_status, stop_coordinator,
};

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
    assert_eq!(
        workers[0].summary(),
        "codex · builder · running_turn · Edit"
    );
    assert!(workers[1].waiting);
    assert!(workers[1].summary().ends_with(" · waiting"));
    assert!(parse_status(r#"{"daemon":"stopped"}"#, "k").is_empty());
}

#[test]
fn version_line_accepts_the_compatible_range() {
    assert!(accepted_version("acpee 0.1.1\n"));
    assert!(accepted_version("acpee 0.2.0"));
    assert!(!accepted_version("acpee 0.1.0"));
    assert!(!accepted_version("0.1.1"));
    assert!(!accepted_version("acpee"));
}

#[test]
fn stop_refuses_this_process_and_a_mismatched_command() {
    let root = tempfile::tempdir().unwrap();
    let key = "0195f2b0-7c10-7000-8000-0000000000aa";
    let dir = graveyard::acpee::ensure_coordinator_dir(root.path(), key).unwrap();
    std::fs::write(
        dir.join("daemon.json"),
        serde_json::json!({ "pid": std::process::id() }).to_string(),
    )
    .unwrap();
    let err = stop_coordinator(root.path(), key).unwrap_err();
    assert!(err.to_string().contains("unsafe pid"));
    assert!(dir.join("daemon.json").is_file());
    assert!(!command_is_coordinator_daemon("cargo test", &dir));
    assert!(command_is_coordinator_daemon(
        &format!("acpee --state-dir {} daemon run", dir.display()),
        &dir
    ));
    assert!(stop_coordinator(root.path(), "not-a-coordinator").is_ok());
}
