// The stand-in agent the tests build and run. See `AGENT_SOURCE` in `mod.rs`
// for what it does. `GRAVEYARD_PATH` is prepended when it is built.
use std::io::Write;
use std::process::{Command, Stdio};

fn own_name() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.file_name().map(|name| name.to_string_lossy().into_owned()))
        .unwrap_or_default()
}

fn hook(state: &str, payload: &str) -> String {
    let mut hook = Command::new(GRAVEYARD_PATH)
        .args(["--state-dir", state, "hook", &own_name(), "--strict"])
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

/// Starts the stand-in daemon unless the one on record is still running.
fn ensure_daemon() {
    use std::os::unix::process::CommandExt;
    let Ok(dir) = std::env::var("ACPEE_STATE_DIR") else {
        return;
    };
    let record = format!("{dir}/daemon.json");
    let running = std::fs::read_to_string(&record)
        .ok()
        .and_then(|text| text.trim_matches(|c: char| !c.is_ascii_digit()).parse::<i32>().ok())
        .is_some_and(|pid| Command::new("kill").args(["-0", &pid.to_string()]).status().is_ok_and(|s| s.success()));
    if running {
        return;
    }
    let program = std::env::current_exe().unwrap().with_file_name("acpee");
    let daemon = Command::new(program)
        .args(["--state-dir", &dir, "daemon", "run", "--background"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    std::fs::write(&record, format!("{{\"pid\":{}}}", daemon.id())).unwrap();
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let agent = own_name();
    if agent == "acpee" {
        std::thread::sleep(std::time::Duration::from_secs(120));
        return;
    }
    let state = std::env::var("GRAVEYARD_STATE_DIR").unwrap_or_default();
    let key = std::env::var("GRAVEYARD_TERMINAL_KEY").unwrap_or_default();
    let resume_flag = if agent == "codex" { "resume" } else { "--resume" };
    let resumed = args
        .iter()
        .position(|arg| arg == resume_flag)
        .and_then(|index| args.get(index + 1))
        .cloned();
    let forced = std::fs::read_to_string(format!("{state}/fake-report"))
        .ok()
        .map(|text| text.trim().to_owned());
    let fixed = if agent == "codex" {
        "0195f2b0-7c10-7000-8000-00000000c0de"
    } else {
        "0195f2b0-7c10-7000-8000-00000000a001"
    };
    let id = forced.or(resumed).unwrap_or_else(|| fixed.to_owned());
    let cwd = std::fs::read_to_string(format!("{state}/fake-cwd"))
        .map(|text| text.trim().to_owned())
        .unwrap_or_else(|_| std::env::current_dir().unwrap().display().to_string());
    let event = |name: &str, message: &str| {
        format!(
            "{{\"hook_event_name\":{name:?},\"session_id\":\"{id}\",\"cwd\":{cwd:?},\"message\":{message:?},\"prompt\":{message:?},\"last_assistant_message\":{message:?}}}"
        )
    };
    if let Ok(nested) = std::env::var("FAKE_NESTED_ID") {
        // An agent started inside another one: it reports under its own ID and ends.
        let event = |name: &str| {
            format!("{{\"hook_event_name\":{name:?},\"session_id\":\"{nested}\",\"cwd\":{cwd:?},\"last_assistant_message\":\"a nested answer\"}}")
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
    if std::path::Path::new(&format!("{state}/fake-daemon")).exists() {
        ensure_daemon();
    }
    if let Ok(helper) = std::fs::read_to_string(format!("{state}/fake-helper-{agent}")) {
        // Something the agent keeps running beside itself, as a real one keeps
        // its MCP servers. It is a child of the agent, like they are.
        let _ = Command::new("/bin/sh")
            .args(["-c", helper.trim()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn();
    }
    println!("fake agent {id} {}", hook(&state, &event("SessionStart", "")));
    if let Some(first) = args.last().filter(|arg| arg.starts_with("[Graveyard handoff]")) {
        println!("handoff {}", hook(&state, &event("UserPromptSubmit", first)));
        println!("read {}", hook(&state, &event("Stop", "I have read the note.")));
    }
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
