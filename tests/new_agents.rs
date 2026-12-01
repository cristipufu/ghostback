#![allow(clippy::unwrap_used, clippy::expect_used)]
use graveyard::agents::{interactive, replay_options};
use graveyard::bridges::merge_plugin;
use graveyard::lifecycle::Capture;
use graveyard::sessions::{Agent, Session, SessionId, Store};
use rusqlite::Connection;
use tempfile::TempDir;

fn capture(session: Session) -> Capture {
    Capture {
        session,
        shell_key: "100:1".into(),
        owner_key: "101:2".into(),
        executable: "/usr/bin/true".into(),
        options: vec![],
    }
}
fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|s| (*s).into()).collect()
}

#[test]
fn non_uuid_ids_preserve_case_and_reject_shell_syntax() {
    assert!(SessionId::new(Agent::Opencode, "ses_AbC123").is_ok());
    for invalid in [
        "", "-latest", "ses_", "x;rm", "a/b", "a\n", "a b", ".a", "a.", "é",
    ] {
        assert!(SessionId::new(Agent::Opencode, invalid).is_err());
    }
    assert!(SessionId::new(Agent::Claude, "ses_AbC123").is_err());
}
#[test]
fn a_session_file_is_rejected() {
    let root = TempDir::new().unwrap();
    let mut session = Session::new(
        "terminal".into(),
        Agent::Claude,
        "00000000-0000-4000-8000-000000000001",
        root.path().into(),
    )
    .unwrap();
    session.session_file = Some(root.path().join("session.jsonl"));
    assert!(session.validate().is_err());
    assert!(session.validate_resume().is_err());
}
#[test]
fn late_ui_observations_cannot_revive_a_cleared_or_switched_session() {
    let root = TempDir::new().unwrap();
    let store = Store::new(root.path().join("state")).unwrap();
    let a = capture(
        Session::new(
            "terminal".into(),
            Agent::Opencode,
            "ses_ABC",
            root.path().into(),
        )
        .unwrap(),
    );
    store.capture_observed(&a, Some(10)).unwrap();
    store.clear_selection("terminal", &a.owner_key, 30).unwrap();
    store.capture_observed(&a, Some(20)).unwrap();
    assert_eq!(store.bindings().unwrap()[0].phase, "attention");
    let b = capture(
        Session::new(
            "terminal".into(),
            Agent::Opencode,
            "ses_DEF",
            root.path().into(),
        )
        .unwrap(),
    );
    store.capture_observed(&b, Some(40)).unwrap();
    store.clear_selection("terminal", &a.owner_key, 35).unwrap();
    store.capture_observed(&a, Some(15)).unwrap();
    assert_eq!(store.bindings().unwrap()[0].session, b.session);
    assert_eq!(store.bindings().unwrap()[0].phase, "active");
}
#[test]
fn opencode_keeps_only_replayable_options() {
    assert_eq!(
        replay_options(
            Agent::Opencode,
            &args(&[
                "opencode", "/project", "--agent", "build", "-s", "ses_OLD", "--fork", "--auto"
            ])
        )
        .unwrap(),
        args(&["--agent", "build", "--auto"])
    );
    for launch in [
        args(&["opencode", "attach", "http://localhost:1"]),
        args(&["opencode", "run", "prompt"]),
        args(&["opencode", "--pure"]),
        args(&["opencode", "--mini"]),
    ] {
        assert!(!interactive(Agent::Opencode, &launch));
    }
    assert!(interactive(
        Agent::Opencode,
        &args(&["opencode", "/project", "--agent", "agent"])
    ));
}
#[test]
fn opencode_plugin_edits_preserve_comments_and_user_plugins() {
    let original =
        "{\n  // keep this comment\n  \"theme\": \"dark\",\n  \"plugin\": [\"user-plugin\",],\n}\n";
    let first = merge_plugin(original, "file:///managed.mjs", false).unwrap();
    assert!(first.contains("// keep this comment"));
    assert!(first.contains("user-plugin"));
    assert_eq!(
        merge_plugin(&first, "file:///managed.mjs", false).unwrap(),
        first
    );
    let removed = merge_plugin(&first, "file:///managed.mjs", true).unwrap();
    assert!(removed.contains("// keep this comment"));
    assert!(removed.contains("user-plugin"));
    assert!(!removed.contains("managed.mjs"));
    assert!(merge_plugin(r#"{"plugin":{},"theme":"dark"}"#, "file:///managed", false).is_err());
    assert!(merge_plugin(r#"{"plugin":[],"plugin":[]}"#, "file:///managed", false).is_err());
}
#[test]
fn old_schema_is_left_intact() {
    let root = TempDir::new().unwrap();
    let store = Store::new(root.path().into()).unwrap();
    {
        let db = Connection::open(store.path()).unwrap();
        db.execute_batch("CREATE TABLE sessions (terminal_key TEXT PRIMARY KEY,agent TEXT NOT NULL,session_id TEXT NOT NULL,cwd TEXT NOT NULL,recorded_at TEXT NOT NULL); PRAGMA user_version=2;").unwrap();
        db.execute("INSERT INTO sessions VALUES ('old','claude','00000000-0000-0000-0000-000000000001',?1,'1')",[root.path().to_str().unwrap()]).unwrap();
    }
    let evidence = std::fs::read(store.path()).unwrap();
    assert!(store.list().is_err());
    let new = Session::new(
        "new".into(),
        Agent::Opencode,
        "ses_CustomID",
        root.path().into(),
    )
    .unwrap();
    assert!(store.record(&new).is_err());
    assert_eq!(std::fs::read(store.path()).unwrap(), evidence);
}

#[test]
fn watcher_failure_cannot_overwrite_a_newer_bridge_acknowledgement() {
    let root = TempDir::new().unwrap();
    let store = Store::new(root.path().join("state")).unwrap();
    let mut original = capture(
        Session::new(
            "terminal".into(),
            Agent::Opencode,
            "ses_A",
            root.path().into(),
        )
        .unwrap(),
    );
    store.capture(&original).unwrap();
    original.owner_key = "102:3".into();
    store.capture_observed(&original, Some(100)).unwrap();
    store
        .attention_if_unchanged("terminal", "101:2", "active", "old scan")
        .unwrap();
    assert_eq!(store.bindings().unwrap()[0].phase, "active");
    store.clear_selection("terminal", "102:3", 200).unwrap();
    store.capture_observed(&original, Some(300)).unwrap();
    store
        .attention_if_unchanged("terminal", "102:3", "attention", "old scan")
        .unwrap();
    assert_eq!(store.bindings().unwrap()[0].phase, "active");
}
