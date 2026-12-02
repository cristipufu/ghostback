//! Helpers shared by the integration tests.
//!
//! Everything here runs against a temporary state directory. Sessions run a
//! stand-in agent built for the test, never a real one, and are stopped when the
//! fixture is dropped.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use graveyard::lifecycle::Capture;
use graveyard::runtime::{self, Shell};
use graveyard::sessions::{Agent, Session, Store};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use uuid::Uuid;

pub const GRAVEYARD: &str = env!("CARGO_BIN_EXE_graveyard");

/// The built binary with a temporary state directory and no ambient Graveyard
/// variables, so a test behaves the same inside and outside a Graveyard session.
pub fn cli(state: &Path) -> Command {
    let mut command = Command::new(GRAVEYARD);
    command.arg("--state-dir").arg(state);
    scrub(&mut command);
    command
}

pub fn scrub(command: &mut Command) {
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GRAVEYARD_") {
            command.env_remove(name);
        }
    }
}

pub fn session(cwd: &Path, key: &str, id: u128) -> Session {
    Session::new(
        key.into(),
        Agent::Claude,
        &Uuid::from_u128(id).to_string(),
        cwd.into(),
    )
    .unwrap()
}

pub fn capture(session: Session) -> Capture {
    Capture {
        session,
        shell_key: "100:1000000".into(),
        owner_key: "101:2000000".into(),
        executable: "/usr/bin/true".into(),
        options: Vec::new(),
    }
}

/// A path as one shell word.
pub fn quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

pub fn wait_for(what: &str, timeout: Duration, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < timeout, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Source of the stand-in agent. It reports through the real hook command,
/// exactly as an agent's lifecycle hooks would, and then idles.
///
/// The conversation is the argument after `--resume`, or the contents of
/// `<state>/fake-report` when that file exists, or a fixed ID. After the session
/// start it sends each event listed in `<state>/fake-script`, one per line as
/// `Event` or `Event:message`. It writes its arguments to
/// `<state>/fake-argv-<key>` and exits by itself after two minutes so a failed
/// test cannot leave it behind.
///
/// Further files change what it does:
/// - `fake-cwd`: the directory it reports instead of its own.
/// - `fake-nested`: one line per agent to start inside itself, as an ID
///   followed by that agent's arguments. Each reports a start and a stop.
/// - `fake-late`: events to send once `fake-go` appears.
const AGENT_SOURCE: &str = r#"
use std::io::Write;
use std::process::{Command, Stdio};

fn hook(state: &str, payload: &str) -> String {
    let mut hook = Command::new(GRAVEYARD_PATH)
        .args(["--state-dir", state, "hook", "claude", "--strict"])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    hook.stdin.take().unwrap().write_all(payload.as_bytes()).unwrap();
    let output = hook.wait_with_output().unwrap();
    format!(
        "hook={} {}",
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).trim()
    )
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let state = std::env::var("GRAVEYARD_STATE_DIR").unwrap_or_default();
    let key = std::env::var("GRAVEYARD_TERMINAL_KEY").unwrap_or_default();
    let resumed = args
        .iter()
        .position(|arg| arg == "--resume")
        .and_then(|index| args.get(index + 1))
        .cloned();
    let forced = std::fs::read_to_string(format!("{state}/fake-report"))
        .ok()
        .map(|text| text.trim().to_owned());
    let id = forced
        .or(resumed)
        .unwrap_or_else(|| "0195f2b0-7c10-7000-8000-00000000a001".to_owned());
    let cwd = std::fs::read_to_string(format!("{state}/fake-cwd"))
        .map(|text| text.trim().to_owned())
        .unwrap_or_else(|_| std::env::current_dir().unwrap().display().to_string());
    let event = |name: &str, message: &str| {
        format!(
            "{{\"hook_event_name\":{name:?},\"session_id\":\"{id}\",\"cwd\":{cwd:?},\"message\":{message:?}}}"
        )
    };
    if let Ok(nested) = std::env::var("FAKE_NESTED_ID") {
        // An agent started inside another one: it reports under its own ID and ends.
        let event = |name: &str| {
            format!("{{\"hook_event_name\":{name:?},\"session_id\":\"{nested}\",\"cwd\":{cwd:?}}}")
        };
        let said = format!(
            "{}\n{}\n",
            hook(&state, &event("SessionStart")),
            hook(&state, &event("Stop"))
        );
        let mut log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(format!("{state}/fake-nested-out-{key}"))
            .unwrap();
        log.write_all(said.as_bytes()).unwrap();
        return;
    }
    let _ = std::fs::write(format!("{state}/fake-argv-{key}"), args.join("\n"));
    println!("fake agent {id} {}", hook(&state, &event("SessionStart", "")));
    for line in std::fs::read_to_string(format!("{state}/fake-script"))
        .unwrap_or_default()
        .lines()
    {
        let (name, message) = line.split_once(':').unwrap_or((line, ""));
        println!("{name} {}", hook(&state, &event(name, message)));
    }
    for line in std::fs::read_to_string(format!("{state}/fake-nested"))
        .unwrap_or_default()
        .lines()
    {
        let mut parts = line.split_whitespace();
        let Some(nested) = parts.next() else { continue };
        let _ = Command::new(std::env::current_exe().unwrap())
            .args(parts)
            .env("FAKE_NESTED_ID", nested)
            .status();
    }
    let _ = std::fs::write(format!("{state}/fake-done-{key}"), "");
    if let Ok(late) = std::fs::read_to_string(format!("{state}/fake-late")) {
        let waiting = std::time::Instant::now();
        while !std::path::Path::new(&format!("{state}/fake-go")).exists()
            && waiting.elapsed() < std::time::Duration::from_secs(30)
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        for line in late.lines() {
            let (name, message) = line.split_once(':').unwrap_or((line, ""));
            println!("{name} {}", hook(&state, &event(name, message)));
        }
        let _ = std::fs::write(format!("{state}/fake-late-done-{key}"), "");
    }
    let mut line = String::new();
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_secs(120) {
        line.clear();
        match std::io::stdin().read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) if line.trim() == "exit" => return,
            Ok(_) => println!("echo {}", line.trim()),
        }
    }
}
"#;

/// A directory holding the stand-in agent as `claude`, built once per test binary.
pub fn agent_bin() -> &'static Path {
    static BIN: OnceLock<TempDir> = OnceLock::new();
    BIN.get_or_init(|| {
        let dir = TempDir::new().unwrap();
        let source = dir.path().join("main.rs");
        std::fs::write(
            &source,
            format!("const GRAVEYARD_PATH: &str = {GRAVEYARD:?};\n{AGENT_SOURCE}"),
        )
        .unwrap();
        let built = Command::new("rustc")
            .arg("-o")
            .arg(dir.path().join("claude"))
            .arg(&source)
            .output()
            .expect("rustc builds the stand-in agent");
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        dir
    })
    .path()
}

/// A plain shell with the stand-in agent first on PATH. No startup files run.
pub fn test_shell() -> Shell {
    Shell {
        program: "/bin/sh".into(),
        flags: "-c".into(),
        path_prefix: Some(agent_bin().to_path_buf()),
    }
}

/// A temporary state directory whose sessions are stopped on drop.
pub struct Sandbox {
    pub root: TempDir,
    pub store: Store,
    pub workspace: PathBuf,
}

impl Sandbox {
    pub fn new() -> Self {
        let root = TempDir::new().unwrap();
        let store = Store::new(root.path().join("state")).unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&store.directory).unwrap();
        let workspace = workspace.canonicalize().unwrap();
        Self {
            root,
            store,
            workspace,
        }
    }

    pub fn state(&self) -> &Path {
        &self.store.directory
    }

    /// A stand-in acpee path. Launch only writes it into the coordinator's wiring.
    pub fn acpee(&self) -> PathBuf {
        PathBuf::from("/nonexistent/acpee")
    }

    pub fn exe(&self) -> &'static Path {
        Path::new(GRAVEYARD)
    }

    /// Stops a session's processes abruptly, the way a crash or a reboot would:
    /// no chance to clean up, and nothing recorded about how it ended.
    pub fn crash(&self, key: &str) {
        let Some(meta) = runtime::live_pty(self.state(), key) else {
            return;
        };
        // The host goes first. One that outlives its agent, even for a moment,
        // sees the agent end and records that the session ended by itself,
        // which is the opposite of a crash.
        graveyard::native::signal(&meta.host_key, libc::SIGKILL);
        graveyard::native::signal_group(&meta.child_key, libc::SIGKILL);
        wait_for(
            "the crashed host to disappear",
            Duration::from_secs(5),
            || {
                !graveyard::native::alive(&meta.host_key)
                    && !graveyard::native::alive(&meta.child_key)
            },
        );
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        for meta in runtime::list_live_ptys(self.state()) {
            let _ = runtime::kill_pty(self.state(), &meta.pty_id);
        }
    }
}
