#![allow(clippy::unwrap_used, clippy::expect_used)]
use graveyard::lifecycle::{Capture, CaptureOutcome, Decision, Phase, Seen, Successor};
use graveyard::sessions::{Agent, Session, SessionId, Store};
use rusqlite::Connection;
use std::sync::{Arc, Barrier};
use tempfile::TempDir;
use uuid::Uuid;

const KEY: &str = "0195f2b0-7c10-7000-8000-000000000001";
const LAUNCHER: &str = "200:3000000";

fn fixture() -> (TempDir, Store, Capture) {
    let root = TempDir::new().unwrap();
    let store = Store::new(root.path().join("state")).unwrap();
    let capture = Capture {
        session: Session::new(
            KEY.into(),
            Agent::Claude,
            &Uuid::from_u128(1).to_string(),
            root.path().into(),
        )
        .unwrap(),
        shell_key: "100:1000000".into(),
        owner_key: "101:2000000".into(),
        executable: "/usr/bin/true".into(),
        options: vec!["--model".into(), "test model".into()],
    };
    (root, store, capture)
}

fn phase(store: &Store) -> Phase {
    store.binding(KEY).unwrap().unwrap().phase
}

#[test]
fn initial_capture_is_durable_and_visible() {
    let (_root, store, capture) = fixture();
    assert_eq!(store.capture(&capture).unwrap(), CaptureOutcome::Stored);
    let rows = store.bindings().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].phase, Phase::Active);
    assert_eq!(rows[0].session, capture.session);
    assert!(rows[0].changed_at > 0);
}

#[test]
fn repeating_the_same_observation_writes_nothing() {
    let (_root, store, capture) = fixture();
    store.capture(&capture).unwrap();
    let stamp = |store: &Store| -> String {
        Connection::open(store.path())
            .unwrap()
            .query_row("SELECT recorded_at FROM sessions", [], |row| row.get(0))
            .unwrap()
    };
    let before = stamp(&store);
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert_eq!(store.capture(&capture).unwrap(), CaptureOutcome::Unchanged);
    assert_eq!(stamp(&store), before);
}

#[test]
fn a_resume_gets_one_exclusive_claim() {
    let (_root, store, capture) = fixture();
    store.capture(&capture).unwrap();
    assert_eq!(store.claim(KEY, LAUNCHER).unwrap(), Decision::Launch);
    assert_eq!(store.claim(KEY, LAUNCHER).unwrap(), Decision::Nothing);
    let binding = store.binding(KEY).unwrap().unwrap();
    assert_eq!(binding.phase, Phase::Claim);
    assert_eq!(binding.claimant, LAUNCHER);
}

#[test]
fn a_second_launcher_cannot_fail_a_claim_in_progress() {
    let (_root, store, capture) = fixture();
    store.capture(&capture).unwrap();
    store.claim(KEY, LAUNCHER).unwrap();
    assert_eq!(store.claim(KEY, "201:4000000").unwrap(), Decision::Nothing);
    assert_eq!(phase(&store), Phase::Claim);
    // Only the holder may fail its own claim.
    assert!(!store.fail_claim(KEY, "201:4000000", "not mine").unwrap());
    assert_eq!(phase(&store), Phase::Claim);
    assert!(
        store
            .fail_claim(KEY, LAUNCHER, "host did not start")
            .unwrap()
    );
    assert_eq!(phase(&store), Phase::Attention);
}

#[test]
fn a_failed_session_is_resumed_only_after_an_explicit_retry() {
    let (_root, store, capture) = fixture();
    store.capture(&capture).unwrap();
    let seen = store.binding(KEY).unwrap().unwrap();
    assert!(
        store
            .attention_if(KEY, seen.seen(), "sign-in needed")
            .unwrap()
    );
    assert_eq!(store.claim(KEY, LAUNCHER).unwrap(), Decision::Nothing);
    assert_eq!(
        store
            .retry(Some("0195f2b0-7c10-7000-8000-0000000000ff"))
            .unwrap(),
        0
    );
    assert_eq!(store.retry(Some(KEY)).unwrap(), 1);
    assert_eq!(phase(&store), Phase::Retry);
    assert_eq!(store.claim(KEY, LAUNCHER).unwrap(), Decision::Launch);
}

#[test]
fn wrong_session_acknowledgement_never_overwrites_saved_identity() {
    let (_root, store, mut capture) = fixture();
    store.capture(&capture).unwrap();
    store.claim(KEY, LAUNCHER).unwrap();
    let original = capture.session.session_id.clone();
    capture.session.session_id = Uuid::from_u128(2).into();
    capture.owner_key = "202:4000000".into();
    assert_eq!(store.capture(&capture).unwrap(), CaptureOutcome::Mismatch);
    assert_eq!(store.capture(&capture).unwrap(), CaptureOutcome::Mismatch);
    assert_eq!(store.bindings().unwrap()[0].session.session_id, original);
    assert_eq!(phase(&store), Phase::Attention);
}

#[test]
fn correct_acknowledgement_marks_the_new_process_active() {
    let (_root, store, mut capture) = fixture();
    store.capture(&capture).unwrap();
    store.claim(KEY, LAUNCHER).unwrap();
    capture.shell_key = "203:3000000".into();
    capture.owner_key = "202:4000000".into();
    assert_eq!(store.capture(&capture).unwrap(), CaptureOutcome::Stored);
    let binding = store.binding(KEY).unwrap().unwrap();
    assert_eq!(binding.phase, Phase::Active);
    assert_eq!(binding.owner_key, capture.owner_key);
    assert!(binding.claimant.is_empty());
}

#[test]
fn concurrent_launchers_cannot_claim_twice() {
    let (_root, store, capture) = fixture();
    store.capture(&capture).unwrap();
    let barrier = Arc::new(Barrier::new(8));
    let tasks: Vec<_> = (0..8)
        .map(|index| {
            let root = store.directory.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                Store::new(root)
                    .unwrap()
                    .claim(KEY, &format!("{}:1", 300 + index))
                    .unwrap()
            })
        })
        .collect();
    assert_eq!(
        tasks
            .into_iter()
            .map(|t| t.join().unwrap())
            .filter(|decision| *decision == Decision::Launch)
            .count(),
        1
    );
}

#[test]
fn a_slow_observer_cannot_undo_a_newer_fact() {
    let (_root, store, mut capture) = fixture();
    store.capture(&capture).unwrap();
    let stale = store.binding(KEY).unwrap().unwrap();
    // A hook records a new process for the same session before the observer writes.
    capture.owner_key = "202:4000000".into();
    store.capture(&capture).unwrap();
    assert!(
        !store
            .attention_if(KEY, stale.seen(), "identity unavailable")
            .unwrap()
    );
    assert!(!store.retire_if(KEY, stale.seen(), "Agent exited.").unwrap());
    assert_eq!(phase(&store), Phase::Active);
    // The same guard with what is actually stored does apply.
    let current = store.binding(KEY).unwrap().unwrap();
    assert!(
        store
            .retire_if(KEY, current.seen(), "Agent exited.")
            .unwrap()
    );
    assert_eq!(phase(&store), Phase::Retired);
    // A retired row is never demoted to attention.
    assert!(
        !store
            .attention_if(
                KEY,
                Seen {
                    owner: &capture.owner_key,
                    phase: Phase::Retired
                },
                "late"
            )
            .unwrap()
    );
}

#[test]
fn one_unreadable_row_does_not_hide_the_others() {
    let (root, store, capture) = fixture();
    store.capture(&capture).unwrap();
    let other = "0195f2b0-7c10-7000-8000-000000000002";
    let mut second = capture.clone();
    second.session = Session::new(
        other.into(),
        Agent::Codex,
        &Uuid::from_u128(9).to_string(),
        root.path().into(),
    )
    .unwrap();
    second.options = Vec::new();
    store.capture(&second).unwrap();
    Connection::open(store.path())
        .unwrap()
        .execute(
            "UPDATE runtime SET phase='corrupt' WHERE terminal_key=?1",
            [KEY],
        )
        .unwrap();
    let (bindings, unreadable) = store.bindings_checked().unwrap();
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0].session.terminal_key, other);
    assert_eq!(unreadable.len(), 1);
    assert_eq!(unreadable[0].0, KEY);
    assert!(store.binding(KEY).is_err());
    // An unknown state is never resumed.
    assert_eq!(store.claim(KEY, LAUNCHER).unwrap(), Decision::Nothing);
}

#[test]
fn edited_options_with_control_characters_fail_closed() {
    let (_root, store, capture) = fixture();
    store.capture(&capture).unwrap();
    Connection::open(store.path())
        .unwrap()
        .execute(
            "UPDATE runtime SET options_json=?1",
            ["[\"--model\",\"bad\\nvalue\"]"],
        )
        .unwrap();
    assert!(store.bindings().unwrap().is_empty());
    assert_eq!(store.bindings_checked().unwrap().1.len(), 1);
}

#[test]
fn a_closed_session_is_not_rearmed_or_resumed() {
    let (_root, store, capture) = fixture();
    store.capture(&capture).unwrap();
    assert!(store.close(KEY, "Closed from the sidebar.").unwrap());
    assert!(!store.close(KEY, "again").unwrap());
    assert_eq!(store.retry(None).unwrap(), 0);
    assert_eq!(store.claim(KEY, LAUNCHER).unwrap(), Decision::Nothing);
    assert_eq!(phase(&store), Phase::Retired);
}

#[test]
fn completed_claim_does_not_block_a_later_conversation_switch() {
    let (_root, store, mut capture) = fixture();
    store.capture(&capture).unwrap();
    store.claim(KEY, LAUNCHER).unwrap();
    capture.owner_key = "202:4000000".into();
    store.capture(&capture).unwrap();
    capture.session.session_id = Uuid::from_u128(2).into();
    assert_eq!(store.capture(&capture).unwrap(), CaptureOutcome::Stored);
    assert_eq!(
        store.bindings().unwrap()[0].session.session_id,
        Uuid::from_u128(2)
    );
}

#[test]
fn delayed_observation_cannot_revive_a_retired_process() {
    let (_root, store, mut capture) = fixture();
    store.capture(&capture).unwrap();
    let seen = store.binding(KEY).unwrap().unwrap();
    store.retire_if(KEY, seen.seen(), "Agent exited.").unwrap();
    assert_eq!(
        store.capture(&capture).unwrap(),
        CaptureOutcome::IgnoredRetired
    );
    assert_eq!(phase(&store), Phase::Retired);
    capture.owner_key = "205:5000000".into();
    assert_eq!(store.capture(&capture).unwrap(), CaptureOutcome::Stored);
    assert_eq!(phase(&store), Phase::Active);
}

#[test]
fn an_older_observation_from_the_same_owner_is_ignored() {
    let (_root, store, mut capture) = fixture();
    assert_eq!(
        store.capture_observed(&capture, Some(10)).unwrap(),
        CaptureOutcome::Stored
    );
    capture.session.session_id = Uuid::from_u128(2).into();
    assert_eq!(
        store.capture_observed(&capture, Some(9)).unwrap(),
        CaptureOutcome::IgnoredStale
    );
    assert_eq!(
        store.bindings().unwrap()[0].session.session_id,
        Uuid::from_u128(1)
    );
    assert_eq!(
        store.capture_observed(&capture, Some(11)).unwrap(),
        CaptureOutcome::Stored
    );
}

#[test]
fn runtime_identity_is_canonical_even_for_direct_struct_construction() {
    let (_root, store, mut capture) = fixture();
    let key = Uuid::from_u128(0xabcd);
    capture.session.terminal_key = key.to_string().to_uppercase();
    store.capture(&capture).unwrap();
    let binding = store
        .binding(&key.to_string().to_uppercase())
        .unwrap()
        .unwrap();
    assert_eq!(binding.session.terminal_key, key.to_string());
    store
        .attention_if(&key.to_string().to_uppercase(), binding.seen(), "retry")
        .unwrap();
    assert_eq!(
        store.retry(Some(&key.to_string().to_uppercase())).unwrap(),
        1
    );
}

#[test]
fn old_retired_rows_and_stale_diagnostics_are_pruned() {
    let (_root, store, capture) = fixture();
    store.capture(&capture).unwrap();
    store.close(KEY, "closed").unwrap();
    store
        .health(&format!("terminal.{KEY}"), "captured")
        .unwrap();
    store.health("watcher", "running").unwrap();
    // Kept while enrolled or recent.
    assert_eq!(store.purge_retired(&[KEY.to_owned()], 0).unwrap(), 0);
    assert_eq!(store.purge_retired(&[], 3600).unwrap(), 0);
    Connection::open(store.path())
        .unwrap()
        .execute("UPDATE runtime SET seen_at=1", [])
        .unwrap();
    assert_eq!(store.purge_retired(&[], 3600).unwrap(), 1);
    assert!(store.bindings().unwrap().is_empty());
    let left: i64 = Connection::open(store.path())
        .unwrap()
        .query_row("SELECT count(*) FROM sessions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(left, 0);
    assert_eq!(store.prune_terminal_health(&[]).unwrap(), 1);
    let health = store.health_status().unwrap();
    assert!(health.contains_key("watcher"));
    assert!(!health.contains_key(&format!("terminal.{KEY}")));
}

// ---- handing a session to another agent ------------------------------------

/// What `agent` would report from a new process: conversation `id`, owner `owner`.
fn reported(root: &TempDir, agent: Agent, id: u128, owner: &str) -> Capture {
    Capture {
        session: Session::new(
            KEY.into(),
            agent,
            &Uuid::from_u128(id).to_string(),
            root.path().into(),
        )
        .unwrap(),
        shell_key: "300:3500000".into(),
        owner_key: owner.into(),
        executable: "/usr/bin/true".into(),
        options: Vec::new(),
    }
}

fn successor(agent: Agent, conversation: Option<u128>) -> Successor {
    Successor {
        agent,
        conversation: conversation.map(|id| SessionId::from(Uuid::from_u128(id))),
    }
}

#[test]
fn a_hand_over_changes_the_saved_conversation_only_when_the_successor_reports() {
    let (root, store, capture) = fixture();
    store.capture(&capture).unwrap();
    assert_eq!(
        store
            .hand_over(KEY, LAUNCHER, &successor(Agent::Codex, None))
            .unwrap(),
        Decision::Launch
    );
    // Until the successor reports, the row is a claim on the outgoing
    // conversation. A hand-over that stops here has lost nothing.
    let waiting = store.binding(KEY).unwrap().unwrap();
    assert_eq!(waiting.phase, Phase::Claim);
    assert_eq!(waiting.session, capture.session);
    // Who the claim waits for can be read, by the sidebar and the watcher.
    assert_eq!(
        store.successor(KEY).unwrap(),
        Some(successor(Agent::Codex, None))
    );
    // It starts a new conversation, so the first one it reports is taken.
    let theirs = reported(&root, Agent::Codex, 2, "301:4000000");
    assert_eq!(store.capture(&theirs).unwrap(), CaptureOutcome::Stored);
    let now = store.binding(KEY).unwrap().unwrap();
    assert_eq!(now.phase, Phase::Active);
    assert_eq!(now.session, theirs.session);
    assert_eq!(now.owner_key, "301:4000000");
    assert_eq!(now.claimant, "");
    assert_eq!(store.successor(KEY).unwrap(), None);
    // From here it is an ordinary session of that agent.
    assert_eq!(store.capture(&theirs).unwrap(), CaptureOutcome::Unchanged);
    assert_eq!(store.claim(KEY, LAUNCHER).unwrap(), Decision::Launch);
    let other = reported(&root, Agent::Codex, 7, "302:5000000");
    assert_eq!(store.capture(&other).unwrap(), CaptureOutcome::Mismatch);
    assert_eq!(store.binding(KEY).unwrap().unwrap().session, theirs.session);
}

#[test]
fn a_hand_over_takes_the_conversation_it_named_and_no_other() {
    // Each case: who the claim waits for, and a report that is not that.
    let cases = [
        // Another agent than the one named.
        (successor(Agent::Codex, None), Agent::Claude, 9),
        // The agent named, with another conversation than the one it holds.
        (successor(Agent::Codex, Some(2)), Agent::Codex, 3),
    ];
    for (waits_for, agent, id) in cases {
        let (root, store, capture) = fixture();
        store.capture(&capture).unwrap();
        store.hand_over(KEY, LAUNCHER, &waits_for).unwrap();
        let wrong = reported(&root, agent, id, "301:4000000");
        assert_eq!(store.capture(&wrong).unwrap(), CaptureOutcome::Mismatch);
        let kept = store.binding(KEY).unwrap().unwrap();
        assert_eq!(kept.phase, Phase::Attention);
        assert_eq!(kept.session, capture.session, "the saved identity is kept");
        // Once failed, the right report comes too late: a person decides next.
        let late = reported(&root, Agent::Codex, 2, "303:6000000");
        assert_eq!(store.capture(&late).unwrap(), CaptureOutcome::Mismatch);
        assert_eq!(
            store.binding(KEY).unwrap().unwrap().session,
            capture.session
        );
    }
    // The conversation it named is taken.
    let (root, store, capture) = fixture();
    store.capture(&capture).unwrap();
    store
        .hand_over(KEY, LAUNCHER, &successor(Agent::Codex, Some(2)))
        .unwrap();
    let named = reported(&root, Agent::Codex, 2, "301:4000000");
    assert_eq!(store.capture(&named).unwrap(), CaptureOutcome::Stored);
    assert_eq!(store.binding(KEY).unwrap().unwrap().session, named.session);
}

#[test]
fn a_later_claim_forgets_the_successor_of_an_earlier_one() {
    let (root, store, capture) = fixture();
    store.capture(&capture).unwrap();
    store
        .hand_over(KEY, LAUNCHER, &successor(Agent::Codex, None))
        .unwrap();
    // The successor never started. A person asks for the session back.
    assert!(
        store
            .fail_claim(KEY, LAUNCHER, "Could not resume: no such agent")
            .unwrap()
    );
    assert_eq!(store.retry(Some(KEY)).unwrap(), 1);
    assert_eq!(store.claim(KEY, LAUNCHER).unwrap(), Decision::Launch);
    // This claim waits for the saved conversation again, and for nothing else.
    let stray = reported(&root, Agent::Codex, 2, "301:4000000");
    assert_eq!(store.capture(&stray).unwrap(), CaptureOutcome::Mismatch);
    assert_eq!(
        store.binding(KEY).unwrap().unwrap().session,
        capture.session
    );
    // And only one launcher holds a hand-over, as with any claim.
    let (_root, store, capture) = fixture();
    store.capture(&capture).unwrap();
    let to = successor(Agent::Codex, None);
    assert_eq!(
        store.hand_over(KEY, LAUNCHER, &to).unwrap(),
        Decision::Launch
    );
    assert_eq!(
        store.hand_over(KEY, "201:1", &to).unwrap(),
        Decision::Nothing
    );
}

#[test]
fn a_state_file_from_before_hand_overs_gains_what_they_need() {
    let (root, store, capture) = fixture();
    store.capture(&capture).unwrap();
    let db = || Connection::open(store.path()).unwrap();
    let tables = |name: &str| -> i64 {
        db().query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
            [name],
            |row| row.get(0),
        )
        .unwrap()
    };
    let version = || -> u32 {
        db().pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap()
    };
    // A file written by an earlier build has no place for a successor, and
    // reading one from it finds none.
    assert_eq!(tables("successors"), 0);
    assert_eq!(store.successor(KEY).unwrap(), None);
    let before = version();
    store
        .hand_over(KEY, LAUNCHER, &successor(Agent::Codex, None))
        .unwrap();
    assert_eq!(tables("successors"), 1);
    // The version is the same, so an earlier build still opens the file.
    assert_eq!(version(), before);
    let theirs = reported(&root, Agent::Codex, 2, "301:4000000");
    assert_eq!(store.capture(&theirs).unwrap(), CaptureOutcome::Stored);
    // Nothing is left waiting once the successor reported.
    let waiting: i64 = db()
        .query_row("SELECT count(*) FROM successors", [], |row| row.get(0))
        .unwrap();
    assert_eq!(waiting, 0);
}
