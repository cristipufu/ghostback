#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use graveyard::lifecycle::Phase;
use graveyard::sessions::{Agent, Session, Store, hook_session, shell_quote};
use graveyard::terminal::{match_surface, parse_inventory};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use uuid::Uuid;

fn session(root: &TempDir, key: &str, id: u128) -> Session {
    common::session(root.path(), key, id)
}

fn store(root: &TempDir) -> Store {
    Store::new(root.path().join("state")).unwrap()
}

fn cli(root: &TempDir) -> Command {
    common::cli(&root.path().join("state"))
}

/// Saves a session the way a capture does, and marks it as launched by Graveyard.
fn save(root: &TempDir, key: &str, id: u128) -> Session {
    let saved = session(root, key, id);
    let db = store(root);
    db.capture(&common::capture(saved.clone())).unwrap();
    graveyard::enroll::enroll(&db.directory, key).unwrap();
    saved
}

fn record(db: &Store, session: &Session) {
    db.capture(&common::capture(session.clone())).unwrap();
}

fn saved_sessions(db: &Store) -> Vec<Session> {
    db.bindings()
        .unwrap()
        .into_iter()
        .map(|binding| binding.session)
        .collect()
}

fn json_output(output: &std::process::Output) -> Value {
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|_| panic!("not JSON: {}", String::from_utf8_lossy(&output.stdout)))
}

#[test]
fn separate_sessions_in_same_directory_keep_their_exact_ids() {
    let root = TempDir::new().unwrap();
    let db = store(&root);
    let (a, b) = (session(&root, "a", 1), session(&root, "b", 2));
    record(&db, &a);
    record(&db, &b);
    assert_eq!(saved_sessions(&db), vec![a, b]);
}

#[test]
fn conversation_switch_changes_only_its_terminal() {
    let root = TempDir::new().unwrap();
    let db = store(&root);
    let (a, b, next) = (
        session(&root, "a", 1),
        session(&root, "b", 2),
        session(&root, "a", 3),
    );
    record(&db, &a);
    record(&db, &b);
    record(&db, &next);
    assert_eq!(saved_sessions(&db), vec![next, b]);
}

#[test]
fn concurrent_threads_do_not_lose_tabs() {
    let root = TempDir::new().unwrap();
    let sessions: Vec<_> = (1..=24)
        .map(|id| session(&root, &format!("tab-{id:02}"), id))
        .collect();
    let threads: Vec<_> = sessions
        .iter()
        .cloned()
        .map(|session| {
            let path = root.path().join("state");
            thread::spawn(move || record(&Store::new(path).unwrap(), &session))
        })
        .collect();
    for task in threads {
        task.join().unwrap();
    }
    assert_eq!(saved_sessions(&store(&root)), sessions);
}

#[test]
fn capture_worker_process() {
    let (Some(state), Ok(id)) = (
        std::env::var_os("GRAVEYARD_TEST_WORKER_STATE"),
        std::env::var("GRAVEYARD_TEST_WORKER_ID"),
    ) else {
        return;
    };
    let id: u128 = id.parse().unwrap();
    let db = Store::new(state.into()).unwrap();
    let session = common::session(&db.directory, &format!("tab-{id}"), id);
    record(&db, &session);
}

#[test]
fn concurrent_processes_do_not_lose_tabs() {
    let root = TempDir::new().unwrap();
    let state = root.path().join("state");
    let children: Vec<_> = (1..=8)
        .map(|id| {
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "capture_worker_process", "--nocapture"])
                .env("GRAVEYARD_TEST_WORKER_STATE", &state)
                .env("GRAVEYARD_TEST_WORKER_ID", id.to_string())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for child in children {
        let result = child.wait_with_output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    assert_eq!(saved_sessions(&store(&root)).len(), 8);
}

#[test]
fn crash_worker_process() {
    let Some(path) = std::env::var_os("GRAVEYARD_TEST_CRASH_DATABASE") else {
        return;
    };
    let db = Connection::open(path).unwrap();
    db.execute_batch("BEGIN IMMEDIATE; UPDATE sessions SET session_id='uncommitted';")
        .unwrap();
    // Exit skips Drop, simulating a process dying before SQLite commits.
    std::process::exit(73);
}

#[test]
fn crash_during_write_retains_last_committed_conversation() {
    let root = TempDir::new().unwrap();
    let db = store(&root);
    let original = session(&root, "a", 1);
    record(&db, &original);
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash_worker_process", "--nocapture"])
        .env("GRAVEYARD_TEST_CRASH_DATABASE", db.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(73));
    assert_eq!(saved_sessions(&store(&root)), vec![original]);
}

#[test]
fn reading_missing_state_does_not_create_files() {
    let root = TempDir::new().unwrap();
    let db = store(&root);
    assert!(saved_sessions(&db).is_empty());
    assert!(!db.directory.exists());
}

#[test]
fn state_survives_reopening_store() {
    let root = TempDir::new().unwrap();
    let original = session(&root, "a", 1);
    record(&store(&root), &original);
    assert_eq!(saved_sessions(&store(&root)), vec![original]);
}

#[test]
fn all_agents_resume_by_explicit_id() {
    let root = TempDir::new().unwrap();
    for (agent, flag) in [
        (Agent::Agy, "--conversation"),
        (Agent::Codex, "resume"),
        (Agent::Claude, "--resume"),
        (Agent::Grok, "--resume"),
    ] {
        let mut saved = session(&root, "a", 1);
        saved.agent = agent;
        assert_eq!(
            saved.argv(),
            vec![
                agent.name().to_string(),
                flag.to_string(),
                saved.session_id.to_string()
            ]
        );
    }
    assert!(Agent::parse("unsupported").is_err());
}

#[test]
fn shell_sensitive_path_is_preserved_as_a_single_argument() {
    let root = TempDir::new().unwrap();
    let path = root
        .path()
        .join("a 'quote' $(touch should-not-run); project");
    fs::create_dir(&path).unwrap();
    let output = Command::new("/bin/sh")
        .current_dir(root.path())
        .args([
            "-c",
            &format!("cd -- {} && pwd", shell_quote(path.to_str().unwrap())),
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        PathBuf::from(String::from_utf8(output.stdout).unwrap().trim())
            .canonicalize()
            .unwrap(),
        path.canonicalize().unwrap()
    );
    assert!(!root.path().join("should-not-run").exists());
}

#[test]
fn invalid_identity_and_control_characters_are_rejected() {
    for (key, id, cwd) in [
        ("", Uuid::from_u128(1).to_string(), "/tmp"),
        ("a", "latest".into(), "/tmp"),
        ("a\n", Uuid::from_u128(1).to_string(), "/tmp"),
        ("a", Uuid::from_u128(1).to_string(), "relative"),
        ("a", Uuid::from_u128(1).to_string(), "/tmp/one\ntwo"),
    ] {
        assert!(Session::new(key.into(), Agent::Claude, &id, cwd.into()).is_err());
    }
}

#[test]
fn native_hook_formats_preserve_exact_identity() {
    let id = Uuid::from_u128(1).to_string();
    for (agent, payload) in [
        (Agent::Claude, json!({"session_id": id, "cwd": "/tmp"})),
        (Agent::Codex, json!({"session_id": id, "cwd": "/tmp"})),
        (
            Agent::Agy,
            json!({"conversationId": id, "workspacePaths": ["/tmp"]}),
        ),
    ] {
        assert_eq!(
            hook_session(agent, &payload, "a")
                .unwrap()
                .session_id
                .to_string(),
            id
        );
    }
}

#[test]
fn malformed_or_end_hooks_cannot_register_a_conversation() {
    for payload in [
        json!(null),
        json!([]),
        json!({}),
        json!({"session_id": 42, "cwd": "/tmp"}),
        json!({"session_id": Uuid::from_u128(1), "cwd": "/tmp", "hook_event_name": "SessionEnd"}),
    ] {
        assert!(hook_session(Agent::Claude, &payload, "a").is_err());
    }
    assert!(
        hook_session(
            Agent::Agy,
            &json!({"conversationId": Uuid::from_u128(1), "workspacePaths": []}),
            "a"
        )
        .is_err()
    );
    assert!(hook_session(Agent::Grok, &json!({}), "a").is_err());
}

fn terminal_row(id: u128, tty: &str) -> String {
    // Ghostty writes its IDs in upper case.
    format!(
        "{}\t{tty}\n",
        Uuid::from_u128(id).to_string().to_uppercase()
    )
}

#[test]
fn tty_bridge_matches_correct_terminal_in_same_directory() {
    let listing = terminal_row(1, "/dev/ttys001") + &terminal_row(2, "/dev/ttys002");
    let rows = parse_inventory(&listing).unwrap();
    assert_eq!(match_surface(&rows, "ttys002").unwrap(), Uuid::from_u128(2));
    assert_eq!(
        match_surface(&rows, "/dev/ttys001").unwrap(),
        Uuid::from_u128(1)
    );
    for tty in ["", "??", "ttys999", "/"] {
        assert!(match_surface(&rows, tty).is_err());
    }
    // Nothing open is an empty listing, and a pane may have no tty yet.
    assert!(parse_inventory("").unwrap().is_empty());
    assert_eq!(parse_inventory(&terminal_row(3, "")).unwrap()[0].tty, "");
}

#[test]
fn duplicate_or_invalid_terminal_inventory_is_rejected() {
    let valid = terminal_row(1, "/dev/ttys001");
    for listing in [
        format!("{valid}{valid}"),
        "not-an-id\t/dev/ttys001\n".to_owned(),
        "no separator at all\n".to_owned(),
        terminal_row(1, "relative"),
        terminal_row(1, "/dev/tty\u{7}s001"),
    ] {
        assert!(parse_inventory(&listing).is_err(), "{listing:?}");
    }
}

#[test]
fn ambiguous_tty_mapping_is_rejected() {
    let listing = terminal_row(1, "/dev/ttys001") + &terminal_row(2, "/dev/ttys001");
    let rows = parse_inventory(&listing).unwrap();
    assert!(match_surface(&rows, "ttys001").is_err());
}

#[test]
fn corrupt_database_is_reported_and_left_intact() {
    let root = TempDir::new().unwrap();
    let db = store(&root);
    fs::create_dir(&db.directory).unwrap();
    let evidence = b"not SQLite\0recovery evidence";
    fs::write(db.path(), evidence).unwrap();
    let output = cli(&root).arg("status").output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).starts_with("graveyard: "));
    assert_eq!(fs::read(db.path()).unwrap(), evidence);
}

#[test]
fn future_schema_is_not_modified_by_reads_or_writes() {
    let root = TempDir::new().unwrap();
    let db = store(&root);
    fs::create_dir(&db.directory).unwrap();
    {
        let connection = Connection::open(db.path()).unwrap();
        connection.pragma_update(None, "user_version", 99).unwrap();
    }
    let evidence = fs::read(db.path()).unwrap();
    assert!(db.bindings().is_err());
    assert!(
        db.capture(&common::capture(session(&root, "a", 1)))
            .is_err()
    );
    assert_eq!(fs::read(db.path()).unwrap(), evidence);
}

#[test]
fn non_directory_state_path_is_not_replaced() {
    let root = TempDir::new().unwrap();
    let db = store(&root);
    fs::write(&db.directory, b"original").unwrap();
    assert!(
        db.capture(&common::capture(session(&root, "a", 1)))
            .is_err()
    );
    assert_eq!(fs::read(db.directory).unwrap(), b"original");
}

#[test]
fn status_reports_what_would_be_resumed_without_starting_anything() {
    let root = TempDir::new().unwrap();
    let key = Uuid::from_u128(1).to_string();
    let saved = save(&root, &key, 1);
    let output = cli(&root)
        .args(["status", "--json"])
        .env("PATH", root.path())
        .output()
        .unwrap();
    let value = json_output(&output);
    let row = &value["sessions"][0];
    assert_eq!(row["key"], key);
    assert_eq!(row["phase"], "active");
    assert_eq!(row["resume_argv"], json!(saved.argv()));
    assert_eq!(row["cwd_exists"], true);
    assert_eq!(row["running"], false);
    assert_eq!(value["health"]["watcher.alive"], "false");
    // Nothing is running and no watcher is alive, which a script can test for.
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn a_missing_project_directory_is_reported_and_the_session_is_kept() {
    let root = TempDir::new().unwrap();
    let key = Uuid::from_u128(1).to_string();
    let mut saved = session(&root, &key, 1);
    saved.cwd = root.path().join("missing");
    let db = store(&root);
    db.capture(&common::capture(saved.clone())).unwrap();
    graveyard::enroll::enroll(&db.directory, &key).unwrap();
    let value = json_output(&cli(&root).args(["status", "--json"]).output().unwrap());
    assert_eq!(value["sessions"][0]["cwd_exists"], false);
    assert_eq!(saved_sessions(&db), vec![saved]);
}

#[test]
fn sessions_graveyard_did_not_launch_are_kept_but_never_shown() {
    let root = TempDir::new().unwrap();
    let key = Uuid::from_u128(7).to_string();
    let db = store(&root);
    db.capture(&common::capture(session(&root, &key, 7)))
        .unwrap();
    let value = json_output(&cli(&root).args(["status", "--json"]).output().unwrap());
    assert_eq!(value["sessions"], json!([]));
    assert!(graveyard::runtime::resumable(&db).unwrap().is_empty());
    assert!(
        graveyard::ui::model::collect(&db, &[], false)
            .coordinators
            .is_empty()
    );
    assert_eq!(db.bindings().unwrap().len(), 1);
}

fn run_hook(
    root: &TempDir,
    args: &[&str],
    env: &[(&str, &str)],
    payload: &[u8],
) -> std::process::Output {
    let mut command = cli(root);
    command
        .arg("hook")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, value) in env {
        command.env(name, value);
    }
    let mut child = command.spawn().unwrap();
    let _ = child.stdin.take().unwrap().write_all(payload);
    child.wait_with_output().unwrap()
}

#[test]
fn hooks_from_sessions_graveyard_did_not_launch_do_nothing_at_all() {
    let root = TempDir::new().unwrap();
    let payload = json!({"session_id": Uuid::from_u128(1), "cwd": root.path()}).to_string();
    // Every Claude session on the machine runs this hook. Without Graveyard's
    // session variables it must succeed silently and touch nothing, whatever it is sent.
    for body in [
        payload.as_bytes().to_vec(),
        Vec::new(),
        b"not JSON".to_vec(),
        vec![b' '; 1_048_577],
    ] {
        for flags in [&["claude"][..], &["claude", "--quiet"]] {
            let output = run_hook(&root, flags, &[], &body);
            assert!(output.status.success());
            assert!(output.stdout.is_empty() && output.stderr.is_empty());
        }
    }
    assert!(!root.path().join("state").exists());
    // Asked to be strict, it says the session is not one of Graveyard's.
    let strict = run_hook(&root, &["claude", "--strict"], &[], payload.as_bytes());
    assert!(!strict.status.success());
    assert!(String::from_utf8_lossy(&strict.stderr).contains("not a Graveyard session"));
    assert!(!root.path().join("state").exists());
}

#[test]
fn a_copied_session_variable_is_not_an_identity() {
    let root = TempDir::new().unwrap();
    let key = Uuid::from_u128(1).to_string();
    save(&root, &key, 1);
    let payload =
        json!({"hook_event_name": "Stop", "session_id": Uuid::from_u128(9), "cwd": root.path()})
            .to_string();
    // The key is a real session, but this process does not descend from its host.
    let env = [
        ("GRAVEYARD_TERMINAL_KEY", key.as_str()),
        ("GRAVEYARD_HOST_KEY", "1:1"),
    ];
    let output = run_hook(&root, &["claude"], &env, payload.as_bytes());
    assert!(output.status.success());
    assert!(graveyard::activity::load(&root.path().join("state"), &key).is_none());
    assert_eq!(
        saved_sessions(&store(&root))[0].session_id,
        Uuid::from_u128(1)
    );
    let strict = run_hook(&root, &["claude", "--strict"], &env, payload.as_bytes());
    assert!(!strict.status.success());
}

#[test]
fn turn_events_map_to_activity_for_harnesses_that_report_both_ends() {
    use graveyard::activity::{self, Turn};
    let turn = |agent: Agent, payload: Value| activity::turn_for_event(agent, &payload);
    let event = |name: &str| json!({ "hook_event_name": name });
    assert_eq!(
        turn(Agent::Claude, event("UserPromptSubmit")),
        Some(Turn::Working)
    );
    assert_eq!(turn(Agent::Claude, event("Stop")), Some(Turn::Waiting));
    assert_eq!(
        turn(Agent::Claude, event("SessionStart")),
        Some(Turn::Waiting)
    );
    assert_eq!(turn(Agent::Claude, event("PreToolUse")), None);
    // A finished tool puts a granted permission behind the agent.
    assert_eq!(
        turn(Agent::Claude, event("PostToolUse")),
        Some(Turn::Working)
    );
    // Compaction restarts the session mid-turn; it is not the end of one.
    assert_eq!(
        turn(
            Agent::Claude,
            json!({ "hook_event_name": "SessionStart", "source": "compact" })
        ),
        None
    );
    // A request for permission stops the turn. An idle reminder changes nothing.
    assert_eq!(
        turn(
            Agent::Claude,
            json!({
                "hook_event_name": "Notification",
                "notification_type": "permission_prompt",
                "message": "Claude needs your permission to use Bash"
            })
        ),
        Some(Turn::Blocked)
    );
    for idle in [
        json!({ "hook_event_name": "Notification", "notification_type": "idle_prompt" }),
        json!({ "hook_event_name": "Notification", "message": "Claude is waiting for your input" }),
    ] {
        assert_eq!(turn(Agent::Claude, idle), None);
    }
    // Codex reports both ends of a turn too. An agent that reports neither maps to nothing.
    assert_eq!(
        turn(Agent::Codex, event("UserPromptSubmit")),
        Some(Turn::Working)
    );
    assert_eq!(turn(Agent::Codex, event("Stop")), Some(Turn::Waiting));
    assert_eq!(turn(Agent::Opencode, event("UserPromptSubmit")), None);

    // agy names its events in another key, reports before every model call,
    // and has no event for a prompt. These are payloads agy 1.5.21 sent.
    let agy: Value = serde_json::from_str(include_str!("data/agy/hooks.json")).unwrap();
    let sent = |event: &str| agy["first"][event].clone();
    assert_eq!(turn(Agent::Agy, sent("PreInvocation")), Some(Turn::Working));
    assert_eq!(turn(Agent::Agy, sent("Stop")), Some(Turn::Waiting));
    assert_eq!(turn(Agent::Agy, sent("SessionStart")), Some(Turn::Waiting));
    assert_eq!(turn(Agent::Agy, sent("PostInvocation")), None);

    // Grok spells its payloads as Claude Code does, with three differences: a
    // turn that was interrupted or failed has its own event, and one more
    // stop is reported when the session itself ends.
    assert_eq!(
        turn(Agent::Grok, event("UserPromptSubmit")),
        Some(Turn::Working)
    );
    let grok_stop = |reason: &str| json!({ "hook_event_name": "Stop", "reason": reason });
    assert_eq!(turn(Agent::Grok, event("Stop")), Some(Turn::Waiting));
    assert_eq!(
        turn(Agent::Grok, grok_stop("end_turn")),
        Some(Turn::Waiting)
    );
    assert_eq!(turn(Agent::Grok, grok_stop("shutdown")), None);
    assert_eq!(turn(Agent::Grok, grok_stop("channel_closed")), None);
    for cut_short in ["StopCancelled", "StopFailure"] {
        assert_eq!(turn(Agent::Grok, event(cut_short)), Some(Turn::Waiting));
        assert_eq!(turn(Agent::Claude, event(cut_short)), None);
    }

    let root = TempDir::new().unwrap();
    // Only Claude Code's hooks are sure to be installed together. Each of the
    // others may lack the hook that ends a turn: Codex asks the person to
    // approve it, Grok needs to trust the folder, an agy that was already
    // running does not have it. Their word counts once they reported an end.
    assert!(activity::trusted(root.path(), Agent::Claude));
    for agent in [Agent::Codex, Agent::Agy, Agent::Grok] {
        assert!(!activity::trusted(root.path(), agent), "{agent}");
        activity::trust(root.path(), agent);
        assert!(activity::trusted(root.path(), agent), "{agent}");
    }
    // An agent that cannot report turns is never trusted with them.
    activity::trust(root.path(), Agent::Opencode);
    assert!(!activity::trusted(root.path(), Agent::Opencode));

    let key = Uuid::from_u128(3).to_string();
    activity::record(root.path(), &key, Turn::Waiting, "").unwrap();
    let first = activity::load(root.path(), &key).unwrap();
    // The same state reported again keeps the time it began.
    activity::record(root.path(), &key, Turn::Waiting, "still\twaiting\n").unwrap();
    let second = activity::load(root.path(), &key).unwrap();
    assert_eq!(second.since, first.since);
    assert_eq!(second.note, "stillwaiting");
    activity::record(root.path(), &key, Turn::Working, "").unwrap();
    assert_eq!(
        activity::load(root.path(), &key).unwrap().turn,
        Turn::Working
    );
    assert!(activity::record(root.path(), "../escape", Turn::Working, "").is_err());
    activity::forget(root.path(), &key);
    assert!(activity::load(root.path(), &key).is_none());
}

#[test]
fn an_unreadable_saved_row_is_listed_as_such_and_the_output_stays_valid() {
    let root = TempDir::new().unwrap();
    let key = Uuid::from_u128(1).to_string();
    save(&root, &key, 1);
    Connection::open(store(&root).path())
        .unwrap()
        .execute("UPDATE sessions SET session_id='bad'", [])
        .unwrap();
    let output = cli(&root).args(["status", "--json"]).output().unwrap();
    let value = json_output(&output);
    assert_eq!(value["sessions"], json!([]));
    assert_eq!(value["unreadable"][0][0], key);
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn subprocess_failures_are_bounded_and_reported() {
    let missing =
        graveyard::process::output("/graveyard/no-such-binary", &[], Duration::from_secs(1));
    assert!(missing.is_err());
    let error = graveyard::process::output(
        "/bin/sh",
        &["-c", "printf denied >&2; exit 7"],
        Duration::from_secs(1),
    )
    .unwrap_err();
    assert!(error.to_string().contains("denied"));
    let start = Instant::now();
    assert!(graveyard::process::output("/bin/sleep", &["5"], Duration::from_millis(30)).is_err());
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn inherited_output_pipes_cannot_hang_the_cli() {
    let start = Instant::now();
    let result =
        graveyard::process::output("/bin/sh", &["-c", "sleep 0.3 &"], Duration::from_millis(50));
    assert!(result.is_err());
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn subprocess_output_limit_is_enforced() {
    assert!(
        graveyard::process::output(
            "/bin/sh",
            &["-c", "head -c 1100000 /dev/zero"],
            Duration::from_secs(5)
        )
        .is_err()
    );
}

#[test]
fn doctor_checks_the_installation_without_creating_state() {
    let root = TempDir::new().unwrap();
    let output = cli(&root)
        .arg("doctor")
        .env("PATH", root.path())
        .env("HOME", root.path())
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    for check in ["graveyard", "setup", "watcher", "acpee", "agents"] {
        assert!(
            text.lines()
                .any(|line| line.split_whitespace().nth(1) == Some(check)),
            "{check} missing from:\n{text}"
        );
    }
    assert!(text.contains("FAIL  setup"));
    // Something is broken, and the exit code says so.
    assert_eq!(output.status.code(), Some(1));
    assert!(!root.path().join("state").exists());
    let json = cli(&root)
        .args(["doctor", "--json"])
        .env("PATH", root.path())
        .env("HOME", root.path())
        .output()
        .unwrap();
    let rows = json_output(&json);
    assert!(
        rows.as_array()
            .unwrap()
            .iter()
            .any(|row| row["check"] == "watcher" && row["status"] == "fail")
    );
}

#[test]
fn relative_state_directory_is_normalized() {
    assert!(
        Store::new(PathBuf::from("relative"))
            .unwrap()
            .directory
            .is_absolute()
    );
}

#[test]
fn downstream_pipe_close_does_not_crash() {
    let root = TempDir::new().unwrap();
    for id in 1..=300 {
        save(&root, &Uuid::from_u128(id).to_string(), id);
    }
    let mut child = cli(&root)
        .args(["status", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let output = child.wait_with_output().unwrap();
    // A closed pipe ends the command quietly; it is not reported as a failure.
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(matches!(output.status.code(), Some(0 | 1)));
}

#[test]
fn native_uuid_casing_cannot_create_two_bindings() {
    let root = TempDir::new().unwrap();
    let db = store(&root);
    let upper = "B3604511-1F2D-40B0-88B8-F38C013DF18F";
    let first = session(&root, upper, 1);
    let second = session(&root, &upper.to_lowercase(), 2);
    record(&db, &first);
    record(&db, &second);
    assert_eq!(saved_sessions(&db), vec![second.clone()]);
}

#[test]
fn empty_optional_environment_values_use_standard_state_location() {
    let root = TempDir::new().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_graveyard"))
        .args(["doctor", "--json"])
        .env("HOME", root.path())
        .env("PATH", root.path())
        .env("GRAVEYARD_STATE_DIR", "")
        .env("XDG_STATE_HOME", "")
        .output()
        .unwrap();
    let rows = json_output(&output);
    let expected = if cfg!(target_os = "macos") {
        root.path().join("Library/Application Support/Graveyard")
    } else {
        root.path().join(".local/state/graveyard")
    };
    let state = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["check"] == "state")
        .unwrap();
    assert_eq!(state["detail"], expected.to_str().unwrap());
    assert!(!expected.exists());
}

#[test]
fn the_command_surface_is_small_and_plumbing_is_hidden() {
    let output = Command::new(env!("CARGO_BIN_EXE_graveyard"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    let commands: Vec<&str> = text
        .lines()
        .skip_while(|line| !line.starts_with("Commands:"))
        .skip(1)
        .take_while(|line| line.starts_with("  "))
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    assert_eq!(
        commands,
        ["setup", "uninstall", "status", "retry", "doctor", "help"]
    );
    assert!(text.contains("--demo"));
    for hidden in ["--dock", "--sidebar", "--state-dir", "--once"] {
        assert!(!text.contains(hidden), "{hidden} is listed in --help");
    }
    // The commands the generated hooks and panes run still exist.
    for plumbing in [
        &["hook", "--help"][..],
        &["watch", "--help"],
        &["attach", "--help"],
    ] {
        assert!(
            Command::new(env!("CARGO_BIN_EXE_graveyard"))
                .args(plumbing)
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    for removed in [
        "delegate",
        "ask",
        "reply",
        "tasks",
        "mcp",
        "plan",
        "ui",
        "inventory",
        "shell-ready",
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_graveyard"))
            .arg(removed)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{removed} still exists");
    }
}

#[test]
fn one_plain_frame_is_printed_when_output_is_not_a_terminal() {
    let root = TempDir::new().unwrap();
    let empty = cli(&root).arg("--once").output().unwrap();
    assert!(empty.status.success());
    let text = String::from_utf8(empty.stdout).unwrap();
    assert!(text.contains("no coordinators yet"));
    assert!(text.contains("n  new coordinator"));
    assert!(!text.contains('\x1b'));
    assert!(!root.path().join("state").exists());

    let demo = String::from_utf8(
        cli(&root)
            .args(["--demo", "--once"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(demo.contains("api-gateway"));
    assert!(demo.contains("1 waiting"));
    assert!(
        demo.lines().all(|line| line.chars().count() <= 34),
        "{demo}"
    );
    assert!(!root.path().join("state").exists());
}

#[test]
fn retry_says_what_it_did_and_exits_accordingly() {
    let root = TempDir::new().unwrap();
    let nothing = cli(&root).arg("retry").output().unwrap();
    assert!(nothing.status.success());
    assert!(String::from_utf8_lossy(&nothing.stdout).contains("Nothing to retry."));
    let unknown = cli(&root)
        .args(["retry", &Uuid::from_u128(99).to_string()])
        .output()
        .unwrap();
    assert_eq!(unknown.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&unknown.stdout).contains("not a Graveyard session"));
}

#[cfg(target_os = "macos")]
#[test]
fn a_process_key_names_one_process_not_a_pid() {
    use graveyard::native;
    let me = native::brief(std::process::id()).unwrap();
    assert!(native::alive(&me.key()));
    // The same pid with another birth time is another process.
    assert!(!native::alive(&native::process_key(
        me.pid,
        me.started_us + 1
    )));
    assert!(!native::alive(""));
    assert!(!native::alive("not-a-key"));
    assert_eq!(native::key_pid("123:9"), Some(123));
    // Pids that would address a process group or every process are never signalled.
    for unsafe_key in ["0:1", "1:1", "4294967295:1", "-5:1"] {
        assert_eq!(native::key_pid(unsafe_key), None, "{unsafe_key}");
        assert!(!native::signal(unsafe_key, 0));
        assert!(!native::signal_group(unsafe_key, 0));
    }
    assert!(native::has_ancestor_key(me.pid, &me.key()));
    let table = native::process_table().unwrap();
    assert!(table.descends_from(me.pid, me.parent));
    assert_eq!(table.name.get(&me.pid), Some(&me.name));
}

#[test]
fn session_keys_are_random_uuids() {
    let keys: std::collections::HashSet<String> = (0..200)
        .map(|_| graveyard::runtime::new_session_key())
        .collect();
    assert_eq!(keys.len(), 200);
    for key in &keys {
        let id = Uuid::parse_str(key).unwrap();
        assert_eq!(id.get_version_num(), 4);
        assert_eq!(id.to_string(), *key);
    }
    assert_ne!(
        graveyard::runtime::new_slot_id(),
        graveyard::runtime::new_slot_id()
    );
}

#[test]
fn a_lifecycle_phase_round_trips_through_its_stored_text() {
    for phase in [
        Phase::Active,
        Phase::Claim,
        Phase::Attention,
        Phase::Retired,
        Phase::Retry,
    ] {
        assert_eq!(Phase::parse(phase.as_str()).unwrap(), phase);
        assert_eq!(serde_json::to_value(phase).unwrap(), json!(phase.as_str()));
    }
    assert!(Phase::parse("corrupt").is_err());
}

/// Runs a generated coordinator command with stand-ins for the agents, and
/// returns the directory and the arguments the agent was started with.
#[cfg(unix)]
fn run_coordinator_command(root: &TempDir, command: &str) -> (PathBuf, Vec<String>) {
    let bin = root.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let seen = root.path().join("seen");
    let _ = fs::remove_file(&seen);
    // Each agent's name is a link to a script that is checked in. A script
    // written here and run at once fails on Linux with "Text file busy" when
    // another test forks while the file is still open for writing.
    let stand_in = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/agents/args-by-line");
    for agent in Agent::ALL {
        let name = bin.join(agent.name());
        if name.symlink_metadata().is_err() {
            std::os::unix::fs::symlink(&stand_in, name).unwrap();
        }
    }
    let status = Command::new("/bin/sh")
        .args(["-c", command])
        .env("STAND_IN_SEEN", &seen)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    let text = fs::read_to_string(&seen).unwrap();
    let mut lines = text.lines().map(str::to_owned);
    let cwd = PathBuf::from(lines.next().unwrap());
    (cwd, lines.collect())
}

#[cfg(unix)]
#[test]
fn a_coordinator_command_carries_its_wiring_and_only_safe_options() {
    use graveyard::runtime::launch::ResumeTarget;
    use graveyard::runtime::{Launch, Shell};
    use graveyard::sessions::SessionId;
    let root = TempDir::new().unwrap();
    let state = root.path().join("state");
    let acpee = PathBuf::from("/opt/tools/acpee");
    let shell = Shell {
        program: "/bin/sh".into(),
        flags: "-c".into(),
        path_prefix: Some(root.path().join("bin")),
    };
    let key = Uuid::from_u128(5).to_string();
    let cwd = root.path().join("it's a 'project' $(touch no)");
    fs::create_dir(&cwd).unwrap();

    // A fresh Codex coordinator: its own server, the acpee MCP, and no resume.
    let codex = Launch::new(key.clone(), Agent::Codex, cwd.clone());
    let fresh = codex.command(&state, &acpee, None, None, &shell).unwrap();
    let (ran_in, argv) = run_coordinator_command(&root, &fresh);
    assert_eq!(ran_in.canonicalize().unwrap(), cwd.canonicalize().unwrap());
    assert!(!root.path().join("no").exists() && !cwd.join("no").exists());
    assert!(argv.contains(&"--no-daemon".to_owned()));
    assert!(
        argv.iter()
            .any(|arg| arg == "mcp_servers.acpee.command=\"/opt/tools/acpee\"")
    );
    assert!(!argv.contains(&"resume".to_owned()));

    // A resume ends with the exact conversation and does not repeat a saved flag.
    let id = SessionId::new(Agent::Codex, &Uuid::from_u128(9).to_string()).unwrap();
    let saved = vec![
        "--no-daemon".to_owned(),
        "-m".to_owned(),
        "gpt 5".to_owned(),
    ];
    let resumed = codex
        .command(
            &state,
            &acpee,
            Some(ResumeTarget {
                session_id: &id,
                options: &saved,
            }),
            None,
            &shell,
        )
        .unwrap();
    let (_, argv) = run_coordinator_command(&root, &resumed);
    assert_eq!(argv.iter().filter(|arg| *arg == "--no-daemon").count(), 1);
    assert_eq!(
        argv[argv.len() - 2..],
        ["resume".to_owned(), id.to_string()]
    );
    let model = argv.iter().position(|arg| arg == "-m").unwrap();
    assert_eq!(argv[model + 1], "gpt 5");

    // agy was started with its workspace directory; a resume passes it once.
    let agy = Launch::new(key.clone(), Agent::Agy, cwd.clone());
    let workspace = graveyard::runtime::coordinator_dir(&state, &key)
        .unwrap()
        .join("agy-workspace");
    let saved = vec![
        "--add-dir".to_owned(),
        workspace.to_string_lossy().into_owned(),
        "--model".to_owned(),
        "pro".to_owned(),
    ];
    let agy_id = SessionId::new(Agent::Agy, &Uuid::from_u128(9).to_string()).unwrap();
    let resumed = agy
        .command(
            &state,
            &acpee,
            Some(ResumeTarget {
                session_id: &agy_id,
                options: &saved,
            }),
            None,
            &shell,
        )
        .unwrap();
    let (_, argv) = run_coordinator_command(&root, &resumed);
    assert_eq!(argv.iter().filter(|arg| *arg == "--add-dir").count(), 1);
    assert!(argv.contains(&"pro".to_owned()));
    assert_eq!(
        argv[argv.len() - 2..],
        ["--conversation".to_owned(), agy_id.to_string()]
    );

    // A prompt among the saved options is refused; nothing is launched.
    let claude = Launch::new(key, Agent::Claude, cwd);
    let claude_id = SessionId::new(Agent::Claude, &Uuid::from_u128(9).to_string()).unwrap();
    let unsafe_options = vec!["--print".to_owned()];
    assert!(
        claude
            .command(
                &state,
                &acpee,
                Some(ResumeTarget {
                    session_id: &claude_id,
                    options: &unsafe_options,
                }),
                None,
                &shell,
            )
            .is_err()
    );
    assert!(
        Launch::new("not-a-uuid".into(), Agent::Claude, PathBuf::from("/"))
            .command(&state, &acpee, None, None, &shell)
            .is_err()
    );
}

/// What a coordinator is started with must read back as an interactive session
/// of that agent, and a resume must keep the person's own options and nothing
/// of the wiring. The watcher and the hooks read these same arguments from the
/// running process.
#[cfg(unix)]
#[test]
fn every_coordinator_reads_back_as_interactive_and_resumes_with_the_same_options() {
    use graveyard::agents::{interactive, replay_options};
    use graveyard::runtime::launch::ResumeTarget;
    use graveyard::runtime::{Launch, Shell};
    use graveyard::sessions::SessionId;
    let root = TempDir::new().unwrap();
    let state = root.path().join("state");
    let acpee = PathBuf::from("/opt/tools/acpee");
    let shell = Shell {
        program: "/bin/sh".into(),
        flags: "-c".into(),
        path_prefix: Some(root.path().join("bin")),
    };
    let cwd = root.path().join("project");
    fs::create_dir(&cwd).unwrap();
    for (index, agent) in Agent::ALL.into_iter().enumerate() {
        let key = Uuid::from_u128(100 + index as u128).to_string();
        let launch = Launch::new(key, agent, cwd.clone());
        launch.prepare(&state, &acpee).unwrap();
        let as_process = |command: &str| {
            let (_, mut argv) = run_coordinator_command(&root, command);
            argv.insert(0, agent.name().to_owned());
            argv
        };

        let fresh = as_process(&launch.command(&state, &acpee, None, None, &shell).unwrap());
        assert!(interactive(agent, &fresh), "{agent}: {fresh:?}");
        // Nothing of the wiring is kept as an option of the person's own.
        let kept = replay_options(agent, &fresh).unwrap();
        let resumed_id = if agent == Agent::Opencode {
            "ses_ABC123".to_owned()
        } else {
            Uuid::from_u128(9).to_string()
        };
        let id = SessionId::new(agent, &resumed_id).unwrap();
        let resumed = as_process(
            &launch
                .command(
                    &state,
                    &acpee,
                    Some(ResumeTarget {
                        session_id: &id,
                        options: &kept,
                    }),
                    None,
                    &shell,
                )
                .unwrap(),
        );
        assert!(interactive(agent, &resumed), "{agent}: {resumed:?}");
        assert!(resumed.contains(&resumed_id), "{agent}: {resumed:?}");
        // A resumed process reads back with the same options, so a second
        // resume starts it exactly the same way.
        assert_eq!(replay_options(agent, &resumed).unwrap(), kept, "{agent}");
        let again = as_process(
            &launch
                .command(
                    &state,
                    &acpee,
                    Some(ResumeTarget {
                        session_id: &id,
                        options: &replay_options(agent, &resumed).unwrap(),
                    }),
                    None,
                    &shell,
                )
                .unwrap(),
        );
        assert_eq!(again, resumed, "{agent}");
    }
}
