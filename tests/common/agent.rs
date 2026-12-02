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
    hook_as(&own_name(), state, payload)
}

/// Runs the hook command of `agent`. Grok also runs the hooks it finds in
/// Claude Code's settings, so a hook can name another agent than the one
/// that fired it.
fn hook_as(agent: &str, state: &str, payload: &str) -> String {
    let mut hook = Command::new(GRAVEYARD_PATH)
        .args(["--state-dir", state, "hook", agent, "--strict"])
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

/// How one agent spells what it reports. The scripted events use Claude
/// Code's names; this turns each into what the agent it plays would send.
struct Voice {
    agent: String,
    state: String,
    id: String,
    cwd: String,
    /// agy sends the prompt of the turn with every event of it.
    asked: std::cell::RefCell<String>,
}

impl Voice {
    /// Where the stand-in agy keeps its transcript: under a directory named
    /// after the conversation, as the real one does.
    fn transcript(&self) -> String {
        format!("{}/fake-brain/{}/logs/transcript_full.jsonl", self.state, self.id)
    }

    fn write_row(&self, source: &str, kind: &str, content: &str) {
        let path = self.transcript();
        std::fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
        writeln!(file, "{{\"source\":{source:?},\"type\":{kind:?},\"status\":\"DONE\",\"content\":{content:?}}}").unwrap();
    }

    /// Reports one event through the real hook command and says how it went.
    /// An event written `claude!Name` goes to Claude Code's hook command
    /// instead of this agent's own.
    fn say(&self, name: &str, message: &str) -> String {
        let (id, cwd) = (&self.id, &self.cwd);
        if let Some(name) = name.strip_prefix("claude!") {
            let payload = format!(
                "{{\"hook_event_name\":{name:?},\"session_id\":\"{id}\",\"cwd\":{cwd:?},\"prompt\":{message:?}}}"
            );
            return hook_as("claude", &self.state, &payload);
        }
        let payload = match self.agent.as_str() {
            "agy" => {
                let common = format!("\"conversationId\":\"{id}\",\"workspacePaths\":[{cwd:?}],\"cwd\":{cwd:?},\"transcriptPath\":{:?}", self.transcript());
                match name {
                    "SessionStart" => format!("{{\"hookEventName\":\"SessionStart\",{common},\"lastUserInput\":\"\"}}"),
                    "UserPromptSubmit" => {
                        *self.asked.borrow_mut() = message.to_owned();
                        self.write_row("USER_EXPLICIT", "USER_INPUT", message);
                        format!("{{\"hookEventName\":\"PreInvocation\",{common},\"lastUserInput\":{message:?},\"invocationNum\":0}}")
                    }
                    "Stop" => {
                        self.write_row("MODEL", "PLANNER_RESPONSE", message);
                        format!("{{\"hookEventName\":\"Stop\",{common},\"lastUserInput\":{:?},\"terminationReason\":\"NO_TOOL_CALL\"}}", self.asked.borrow())
                    }
                    // agy has no other event these tests script.
                    _ => return "hook=skipped".to_owned(),
                }
            }
            "grok" if name == "Stop" => format!(
                "{{\"hook_event_name\":\"Stop\",\"hookEventName\":\"stop\",\"session_id\":\"{id}\",\"cwd\":{cwd:?},\"reason\":\"end_turn\",\"last_assistant_message\":{message:?}}}"
            ),
            _ => format!(
                "{{\"hook_event_name\":{name:?},\"session_id\":\"{id}\",\"cwd\":{cwd:?},\"message\":{message:?},\"prompt\":{message:?},\"last_assistant_message\":{message:?}}}"
            ),
        };
        hook(&self.state, &payload)
    }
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
    let after = |flag: &str| {
        args.iter()
            .position(|arg| arg == flag)
            .and_then(|index| args.get(index + 1))
            .cloned()
    };
    let (resume_flag, fixed) = match agent.as_str() {
        "codex" => ("resume", "0195f2b0-7c10-7000-8000-00000000c0de"),
        "agy" => ("--conversation", "0195f2b0-7c10-7000-8000-00000000a970"),
        "grok" => ("--resume", "0195f2b0-7c10-7000-8000-000000006a0c"),
        _ => ("--resume", "0195f2b0-7c10-7000-8000-00000000a001"),
    };
    let resumed = after(resume_flag);
    let forced = std::fs::read_to_string(format!("{state}/fake-report"))
        .ok()
        .map(|text| text.trim().to_owned());
    let reopened = resumed.is_some();
    let id = forced.or(resumed).unwrap_or_else(|| fixed.to_owned());
    let cwd = std::fs::read_to_string(format!("{state}/fake-cwd"))
        .map(|text| text.trim().to_owned())
        .unwrap_or_else(|_| std::env::current_dir().unwrap().display().to_string());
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
    let voice = Voice {
        agent: agent.clone(),
        state: state.clone(),
        id: id.clone(),
        cwd,
        asked: std::cell::RefCell::new(String::new()),
    };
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
    // agy reports a session's start once, when the conversation is new.
    if agent == "agy" && reopened {
        println!("fake agent {id} hook=none");
    } else {
        println!("fake agent {id} {}", voice.say("SessionStart", ""));
    }
    // A first prompt: agy takes it as a flag's value, the others as the last argument.
    let first = if agent == "agy" {
        after("--prompt-interactive")
    } else {
        args.last().cloned()
    }
    .filter(|prompt| prompt.starts_with("[Graveyard handoff]"));
    if let Some(first) = first {
        println!("handoff {}", voice.say("UserPromptSubmit", &first));
        println!("read {}", voice.say("Stop", "I have read the note."));
    }
    for line in std::fs::read_to_string(format!("{state}/fake-script"))
        .unwrap_or_default()
        .lines()
    {
        let (name, message) = line.split_once(':').unwrap_or((line, ""));
        println!("{name} {}", voice.say(name, message));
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
            println!("{name} {}", voice.say(name, message));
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
