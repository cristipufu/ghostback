//! Application workflows. Native effects stay outside the lifecycle state machine.
use crate::capture::{self, Cache, Roots};
use crate::lifecycle::{Capture, Decision};
use crate::sessions::{Agent, Store, hook_session};
use crate::{Result, invalid, macos, native, process};
use std::collections::{HashMap, HashSet};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub fn executable(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .filter(|p| p.is_absolute())
            .map(|p| p.join(name))
            .find(|p| is_executable(p))
    })
}
pub fn is_executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn agent_executable(agent: Agent, owner: &native::Process) -> PathBuf {
    let actual = owner.executable.canonicalize().ok();
    std::env::var_os("PATH")
        .and_then(|path| {
            std::env::split_paths(&path)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(agent.name()))
                .find(|candidate| {
                    actual.is_some()
                        && is_executable(candidate)
                        && candidate.canonicalize().ok() == actual
                })
        })
        .unwrap_or_else(|| owner.executable.clone())
}
pub fn home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| invalid("HOME is missing"))
}

struct RefreshReady<'a>(&'a Store);

impl Drop for RefreshReady<'_> {
    fn drop(&mut self) {
        let _ = refresh_ready(self.0);
    }
}

/// Rewrites ready markers from lifecycle state. The prompt reads these files and does not query Ghostty.
pub fn refresh_ready(store: &Store) -> Result<()> {
    let keys = store
        .prompt_terminal_keys()?
        .into_iter()
        .filter(|key| crate::enroll::is_enrolled(&store.directory, key))
        .collect::<Vec<_>>();
    crate::catalog::sync_ready(&store.directory, &keys)
}

/// Prompt policy: a cached catalog row is enough, and an idle terminal never calls inventory.
pub fn resolve_prompt_terminal(
    cached: Option<String>,
    ready: bool,
    inventory: impl FnOnce() -> Result<Option<String>>,
) -> Result<Option<String>> {
    if cached.is_some() {
        return Ok(cached);
    }
    if !ready {
        return Ok(None);
    }
    inventory()
}

pub fn register_hook(store: &Store, agent: Agent, payload: serde_json::Value) -> Result<()> {
    let _refresh = RefreshReady(store);
    let unselected = crate::sessions::unselected(agent, &payload)?;
    let tick = if agent == Agent::Opencode {
        Some(
            payload
                .get("observed_ns")
                .and_then(|v| v.as_str())
                .ok_or_else(|| invalid("bridge observation has no monotonic timestamp"))?
                .parse::<u64>()?,
        )
    } else {
        None
    };
    let session = if unselected {
        None
    } else {
        Some(hook_session(
            agent,
            payload.clone(),
            "pending-native-identity",
        )?)
    };
    let mut current = capture::inspect_process(std::process::id())?;
    let mut owner = None;
    for _ in 0..32 {
        current = capture::inspect_process(current.parent)?;
        if capture::detect_agent(&current) == Some(agent)
            && crate::agents::interactive(agent, current.agent_argv(agent))
        {
            owner = Some(current.clone());
            break;
        }
    }
    let owner = owner.ok_or_else(|| invalid("hook has no owning interactive agent process"))?;
    if agent == Agent::Opencode
        && payload.get("owner_pid").and_then(|v| v.as_u64()) != Some(u64::from(owner.pid))
    {
        return Err(invalid(
            "bridge is not running in its owning interactive agent",
        ));
    }
    let shell = native::shell_ancestor(&owner)?;
    let hint = crate::runtime_env::var("TERMINAL_KEY").ok();
    let host = crate::runtime_env::var("HOST_KEY").ok();
    let key = if let (Some(hint), Some(host)) = (hint, host) {
        if !native::has_ancestor_key(owner.pid, &host) {
            return Err(invalid("hook host identity is stale"));
        }
        uuid::Uuid::parse_str(&hint)?.to_string()
    } else {
        let tty = macos::process_tty(owner.pid)
            .or_else(|| macos::ancestor_pids_and_tty(owner.pid).1)
            .ok_or_else(|| invalid("this process has no controlling terminal"))?;
        let key = crate::catalog::lookup(&store.directory, &tty)
            .ok_or_else(|| invalid("Ghostty catalog has no row for this terminal"))?;
        if native::process_identity(owner.pid)?.key() != owner.key() {
            return Err(invalid("hook owner changed during terminal identification"));
        }
        key
    };
    if !crate::enroll::is_enrolled(&store.directory, &key) {
        return Err(crate::enroll::unmanaged());
    }
    let Some(mut session) = session else {
        store.clear_selection(
            &key,
            &owner.key(),
            tick.ok_or_else(|| invalid("missing bridge timestamp"))?,
        )?;
        return Ok(());
    };
    session.terminal_key = key;
    let binary = agent_executable(agent, &owner);
    let options = capture::replay_options(agent, owner.agent_argv(agent))?;
    store.capture_observed(
        &Capture {
            session,
            shell_key: shell.key(),
            owner_key: owner.key(),
            executable: binary,
            options,
        },
        tick,
    )
}

#[derive(Default)]
pub struct WatchState {
    cache: Cache,
    generation: Option<String>,
    previous: HashSet<String>,
    missing: std::collections::HashMap<String, u8>,
}

fn ghostty_generation() -> Result<Option<String>> {
    let text = process::output("/bin/ps", &["-axo", "pid=,comm="], Duration::from_secs(5))?;
    let mut found = Vec::new();
    for line in text.lines() {
        let mut fields = line.trim().splitn(2, char::is_whitespace);
        let pid = fields.next().and_then(|s| s.parse::<u32>().ok());
        let name = fields.next().unwrap_or("").trim();
        if name.ends_with("/Ghostty.app/Contents/MacOS/ghostty")
            && let Some(pid) = pid
        {
            found.push(native::process(pid)?.key());
        }
    }
    Ok(if found.len() == 1 { found.pop() } else { None })
}

impl WatchState {
    pub fn closed_terminals(
        &mut self,
        generation: Option<String>,
        current: HashSet<String>,
    ) -> Vec<String> {
        let same_generation = generation.is_some() && generation == self.generation;
        if !same_generation {
            self.previous.clear();
            self.missing.clear();
        }
        self.generation = generation;
        let mut closed = Vec::new();
        if same_generation {
            for key in self.previous.difference(&current) {
                let count = self.missing.entry(key.clone()).or_default();
                *count = count.saturating_add(1);
                if *count >= 2 {
                    closed.push(key.clone());
                }
            }
        }
        for key in &closed {
            self.previous.remove(key);
            self.missing.remove(key);
        }
        for key in &current {
            self.missing.remove(key);
        }
        self.previous.extend(current);
        closed
    }
}

pub fn scan(store: &Store, roots: &Roots, state: &mut WatchState) -> Result<usize> {
    scan_with(store, roots, state, macos::inventory, native::process_tree)
}

/// `inventory` and `processes` are called once. Tests pass fakes; the watcher passes the live sources.
pub fn scan_with(
    store: &Store,
    roots: &Roots,
    state: &mut WatchState,
    inventory: impl FnOnce() -> Result<Vec<crate::catalog::Terminal>>,
    processes: impl FnOnce() -> Result<HashMap<u32, Vec<u32>>>,
) -> Result<usize> {
    let _refresh = RefreshReady(store);
    let terminals = match inventory() {
        Ok(terminals) => terminals,
        Err(error) => {
            if crate::fault_kind(&error) == Some(crate::FaultKind::Offline) {
                let _ = crate::catalog::clear(&store.directory);
            }
            return Err(error);
        }
    };
    let children = processes()?;
    crate::catalog::publish(&store.directory, &terminals)?;
    crate::catalog::publish_processes(&store.directory, &children)?;
    let live_ptys = crate::runtime::list_live_ptys(&store.directory);
    let generation = ghostty_generation()?;
    let mut current: HashSet<String> = terminals
        .iter()
        .map(|t| t.terminal_key.to_string())
        .collect();
    for pty in &live_ptys {
        current.insert(pty.pty_id.clone());
    }
    for key in state.closed_terminals(generation, current) {
        if crate::enroll::is_enrolled(&store.directory, &key) {
            store.retire(&key, "Terminal was deliberately closed.")?;
        }
    }
    let mut targets: Vec<(String, u32, PathBuf)> = terminals
        .into_iter()
        .map(|t| (t.terminal_key.to_string(), t.pid, t.cwd))
        .collect();
    for pty in live_ptys {
        targets.push((pty.pty_id, pty.child_pid, pty.cwd));
    }
    let mut captured = 0;
    for (key, pid, cwd) in targets {
        state.missing.remove(&key);
        if !crate::enroll::is_enrolled(&store.directory, &key) {
            continue;
        }
        let mut owner = match capture::inspect_process(pid) {
            Ok(process) => process,
            Err(_) => continue,
        };
        for _ in 0..6 {
            if owner.name != "graveyard" && !owner.is_shell() {
                break;
            }
            let procs: Vec<_> = children
                .get(&owner.pid)
                .into_iter()
                .flatten()
                .filter_map(|pid| capture::inspect_process(*pid).ok())
                .collect();
            let matched: Vec<_> = procs
                .iter()
                .filter(|p| capture::detect_agent(p).is_some() || p.name == "graveyard")
                .cloned()
                .collect();
            if matched.len() == 1 {
                owner = matched
                    .into_iter()
                    .next()
                    .ok_or_else(|| invalid("agent disappeared"))?;
                continue;
            }
            let shells: Vec<_> = procs.into_iter().filter(|p| p.is_shell()).collect();
            if matched.is_empty() && shells.len() == 1 {
                owner = shells
                    .into_iter()
                    .next()
                    .ok_or_else(|| invalid("shell disappeared"))?;
                continue;
            }
            break;
        }
        let Some(owner_agent) = capture::detect_agent(&owner) else {
            continue;
        };
        if !crate::agents::interactive(owner_agent, owner.agent_argv(owner_agent)) {
            continue;
        }
        if owner_agent == Agent::Opencode {
            // Their UI bridge is authoritative. Rewriting a snapshot here could undo a switch.
            let binding = store
                .bindings()?
                .into_iter()
                .find(|b| b.session.terminal_key == key);
            if binding
                .as_ref()
                .is_some_and(|b| b.owner_key == owner.key() && b.phase == "active")
            {
                store.health(&format!("terminal.{key}"), "captured")?;
                captured += 1;
            } else {
                let reason = "Exact UI selection is unavailable. Restart the agent after graveyard setup; check plugins are enabled.";
                if let Some(binding) = binding {
                    store.attention_if_unchanged(
                        &key,
                        &binding.owner_key,
                        &binding.phase,
                        reason,
                    )?;
                }
                store.health(&format!("terminal.{key}"), reason)?;
            }
            continue;
        }
        let outcome = capture::resolve(
            store,
            roots,
            &owner,
            &key,
            &cwd,
            &mut state.cache,
            &children,
        );
        match outcome {
            Ok(Some(mut observed)) => {
                observed.executable = agent_executable(observed.session.agent, &owner);
                store.capture(&observed)?;
                store.health(&format!("terminal.{key}"), "captured")?;
                captured += 1;
            }
            Ok(None) => {
                let reason = "Exact conversation identity is unavailable. Start the agent after setup, or inspect graveyard status.";
                store.attention(&key, reason)?;
                store.health(&format!("terminal.{key}"), reason)?;
            }
            Err(error) => {
                store.attention(&key, &error.to_string())?;
                store.health(&format!("terminal.{key}"), &error.to_string())?;
            }
        }
    }
    store.health("watcher", "running")?;
    Ok(captured)
}

pub fn watch(store: &Store, once: bool) -> Result<()> {
    let _lock = crate::files::Lock::acquire(&store.directory.join("watch.lock"))?;
    if !once {
        store.health(
            "watcher.process",
            &native::process(std::process::id())?.key(),
        )?;
    }
    let roots = Roots::from_home(&home()?);
    let mut state = WatchState::default();
    let current = std::env::current_exe()?;
    loop {
        #[cfg(unix)]
        if !once {
            use std::os::unix::process::CommandExt;
            match crate::install::homebrew_upgrade(&store.directory, &current) {
                Ok(Some(binary)) => {
                    let error = Command::new(binary)
                        .arg("--state-dir")
                        .arg(&store.directory)
                        .arg("watch")
                        .exec();
                    store.health("watcher.upgrade", &error.to_string())?;
                }
                Err(error) => store.health("watcher.upgrade", &error.to_string())?,
                Ok(None) => {}
            }
        }
        if let Err(error) = scan(store, &roots, &mut state) {
            store.health("watcher", &error.to_string())?;
            if once {
                return Err(error);
            }
        }
        if once {
            store.health("watcher", "capture completed")?;
            return Ok(());
        }
        for _ in 0..10 {
            if crate::catalog::take_rescan(&store.directory) {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

pub fn shell_identity(store: &Store, shell_pid: u32) -> Result<String> {
    let me = native::process_identity(std::process::id())?;
    let shell = native::process_identity(shell_pid)?;
    if me.parent != shell_pid || !shell.is_shell() {
        return Err(invalid(
            "shell-identity must be invoked directly by its owning shell",
        ));
    }
    if !io::stdin().is_terminal() {
        return Ok(String::new());
    }
    let Some(tty) = macos::current_tty() else {
        return Ok(String::new());
    };
    let Some(key) = crate::catalog::lookup(&store.directory, &tty) else {
        return Ok(String::new());
    };
    let key = crate::sessions::shell_quote(&key);
    let host = crate::sessions::shell_quote(&shell.key());
    Ok(format!(
        "export GRAVEYARD_TERMINAL_KEY={key}\nexport GRAVEYARD_HOST_KEY={host}\n"
    ))
}

/// Writes a fresh terminal catalog and the process tree from the same pass.
/// The process listing runs only after inventory succeeds, and neither file is
/// replaced until both reads succeed.
pub fn publish_catalog_with_processes(
    state: &Path,
    inventory: impl FnOnce() -> Result<Vec<crate::catalog::Terminal>>,
    processes: impl FnOnce() -> Result<HashMap<u32, Vec<u32>>>,
) -> Result<Vec<crate::catalog::Terminal>> {
    let rows = inventory()?;
    let children = processes()?;
    crate::catalog::publish(state, &rows)?;
    crate::catalog::publish_processes(state, &children)?;
    Ok(rows)
}

pub fn shell_ready(store: &Store, shell_pid: u32) -> Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(invalid("shell-ready requires an interactive terminal"));
    }
    let me = native::process_identity(std::process::id())?;
    let shell = native::process_identity(shell_pid)?;
    if me.parent != shell_pid || !shell.is_shell() {
        return Err(invalid(
            "shell-ready must be invoked directly by its owning shell",
        ));
    }
    let _refresh = RefreshReady(store);
    let Some(tty) = macos::current_tty() else {
        return Err(invalid("this process has no controlling terminal"));
    };
    let cached = crate::catalog::lookup(&store.directory, &tty);
    let prompt_work = store
        .prompt_terminal_keys()?
        .iter()
        .any(|key| crate::enroll::is_enrolled(&store.directory, key));
    let state_dir = store.directory.clone();
    let tty_for_inventory = tty.clone();
    let Some(key) = resolve_prompt_terminal(cached, prompt_work, || {
        let rows = publish_catalog_with_processes(
            &state_dir,
            || macos::inventory_within(Duration::from_millis(1500)),
            native::process_tree,
        )?;
        Ok(macos::match_terminal(&rows, &tty_for_inventory)
            .ok()
            .map(|id| id.to_string()))
    })?
    else {
        return Ok(());
    };
    if !crate::enroll::is_enrolled(&store.directory, &key) {
        return Ok(());
    }
    let Some(binding) = store
        .bindings()?
        .into_iter()
        .find(|b| b.session.terminal_key == key)
    else {
        return Ok(());
    };
    if native::alive(&binding.owner_key) {
        return Ok(());
    }
    if binding.shell_key != shell.key() && native::alive(&binding.shell_key) {
        return Ok(());
    }
    let decision = store.prepare(&key, &shell.key())?;
    if decision != Decision::Launch {
        return Ok(());
    }
    let binding = store
        .bindings()?
        .into_iter()
        .find(|b| {
            b.session.terminal_key == key && b.phase == "claim" && b.claim_shell == shell.key()
        })
        .ok_or_else(|| invalid("restore claim changed before launch"))?;
    if !binding.session.cwd.is_dir() {
        store.attention(
            &key,
            "Working directory is missing. Restore it, then run graveyard retry.",
        )?;
        return Ok(());
    }
    if let Err(error) = binding.session.validate_resume() {
        store.attention(&key, &error.to_string())?;
        return Ok(());
    }
    if !is_executable(&binding.executable) {
        store.attention(&key,"Agent executable moved or is unavailable. Run graveyard setup to refresh its path, then retry.")?;
        return Ok(());
    }
    crate::agents::validate_options(binding.session.agent, &binding.options)?;
    let _ = writeln!(
        io::stderr().lock(),
        "Graveyard · resuming {}",
        binding.session.agent.name()
    );
    let host = me.key();
    let mut command = Command::new(&binding.executable);
    let mut options = binding.options.clone();
    if binding.session.agent == Agent::Codex && !options.iter().any(|s| s == "--no-daemon") {
        options.push("--no-daemon".into());
    }
    command
        .args(&options)
        .arg(binding.session.agent.resume_flag())
        .arg(
            binding
                .session
                .session_file
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| binding.session.session_id.to_string()),
        )
        .current_dir(&binding.session.cwd)
        .env("GRAVEYARD_TERMINAL_KEY", &key)
        .env("GRAVEYARD_HOST_KEY", &host);
    let result = command.status();
    match result {
        Ok(status) if status.success() => {
            let acknowledged = store.bindings()?.into_iter().any(|b| {
                b.session.terminal_key == key
                    && b.phase == "active"
                    && b.shell_key == shell.key()
                    && !native::alive(&b.owner_key)
            });
            if acknowledged {
                store.retire(&key, "Restored agent exited normally.")?;
            } else {
                store.attention(&key,"Agent exited before its exact conversation could be acknowledged. Inspect the session, then retry.")?;
            }
        }
        Ok(status) => {
            store.attention(
                &key,
                &format!("Agent exited with {status}. Check sign-in and graveyard retry."),
            )?;
        }
        Err(error) => {
            store.attention(&key, &format!("Could not launch agent: {error}"))?;
        }
    }
    Ok(())
}

pub fn run_codex(store: &Store, binary: &Path, args: &[String]) -> Result<i32> {
    if !binary.is_absolute() || !is_executable(binary) {
        return Err(invalid(
            "Codex executable is not an absolute executable file",
        ));
    }
    let shim = store.directory.join("shims/codex");
    if shim.exists() && shim.canonicalize()? == binary.canonicalize()? {
        return Err(invalid(
            "Codex shim cannot launch itself; rerun setup with the original Codex on PATH",
        ));
    }
    let passthrough = args
        .iter()
        .any(|s| matches!(s.as_str(), "--help" | "-h" | "--version" | "-V"))
        || args.first().is_some_and(|s| {
            matches!(
                s.as_str(),
                "exec"
                    | "doctor"
                    | "app-server"
                    | "login"
                    | "logout"
                    | "update"
                    | "mcp"
                    | "completion"
            )
        });
    let mut command = Command::new(binary);
    if !passthrough {
        if !args.iter().any(|s| s == "--no-daemon") {
            command.arg("--no-daemon");
        }
        let inherited = crate::runtime_env::var("TERMINAL_KEY")
            .ok()
            .is_some_and(|value| !value.is_empty())
            && crate::runtime_env::var("HOST_KEY")
                .ok()
                .is_some_and(|value| !value.is_empty());
        if !inherited {
            match macos::current_tty()
                .and_then(|tty| crate::catalog::lookup(&store.directory, &tty))
            {
                Some(key) => {
                    let host = native::process_identity(std::process::id())?.key();
                    command
                        .env("GRAVEYARD_TERMINAL_KEY", &key)
                        .env("GRAVEYARD_HOST_KEY", &host);
                }
                None => {
                    store.health(
                        "codex.capture",
                        "Ghostty catalog has no row for this terminal",
                    )?;
                }
            }
        }
    }
    let status = command.args(args).status()?;
    Ok(status.code().unwrap_or(130))
}
