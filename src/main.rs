use clap::{Parser, Subcommand};
use graveyard::sessions::{Agent, Session, Store, default_state_dir, hook_session};
use graveyard::{Error, Result, app, install, invalid, macos, process, runtime, ui};
use serde_json::json;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAX_HOOK_BYTES: u64 = 1_048_576;

#[derive(Parser)]
#[command(
    version,
    about = "Orchestrate the coding agents Graveyard launched, and bring those sessions back."
)]
struct Cli {
    #[arg(long, global = true)]
    state_dir: Option<PathBuf>,
    /// Dock the session list on the left of the current Ghostty tab.
    #[arg(long)]
    dock: bool,
    /// Open on the compact session list.
    #[arg(long)]
    sidebar: bool,
    /// Render one frame and exit.
    #[arg(long, hide = true)]
    once: bool,
    /// Preview a sample fleet. Does not change Ghostty or your setup.
    #[arg(long)]
    demo: bool,
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Install automatic capture and recovery for this macOS account.
    Setup {
        #[arg(long)]
        dry_run: bool,
        #[arg(long, hide = true)]
        no_launch: bool,
    },
    /// Remove only Graveyard-owned integrations. Keep saved sessions.
    Uninstall {
        #[arg(long, hide = true)]
        no_launch: bool,
    },
    /// Inspect captured sessions, recovery outcomes, and helper health.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Capture once, or keep the background watcher running.
    Watch {
        #[arg(long)]
        once: bool,
    },
    /// Arm failed sessions for retry at their next shell prompt.
    #[command(alias = "restore")]
    Retry {
        #[arg(long)]
        terminal: Option<String>,
    },
    #[command(hide = true)]
    ShellReady {
        #[arg(long)]
        shell_pid: u32,
    },
    #[command(hide = true)]
    ShellIdentity {
        #[arg(long)]
        shell_pid: u32,
    },
    #[command(hide = true)]
    Run {
        #[arg(long)]
        binary: PathBuf,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Inspect installed tools without controlling Ghostty.
    Doctor,
    /// Read native Ghostty terminal identities on macOS.
    Inventory,
    /// Record an exact conversation for a terminal.
    Record {
        #[arg(long, value_enum)]
        agent: Agent,
        #[arg(long)]
        session_id: String,
        #[arg(long)]
        session_file: Option<PathBuf>,
        #[arg(long)]
        terminal_key: String,
        #[arg(long)]
        cwd: Option<PathBuf>,
    },
    /// Record a native lifecycle hook supplied as JSON on stdin.
    Hook {
        #[arg(value_enum)]
        agent: Agent,
        /// Return native capture failures to the caller (for diagnostics).
        #[arg(long, hide = true, conflicts_with = "quiet")]
        strict: bool,
        /// Keep optional hook errors in Graveyard diagnostics.
        #[arg(long, hide = true)]
        quiet: bool,
    },
    /// Preview exact recovery commands. Does not execute them.
    Plan {
        #[arg(long)]
        json: bool,
    },
    /// Remove a specific conversation binding; late exits cannot erase a new one.
    Forget {
        #[arg(long)]
        terminal_key: String,
        #[arg(long)]
        session_id: String,
    },
    /// Opens the fleet. `graveyard` does this on its own.
    #[command(hide = true, visible_aliases = ["board", "sidebar"])]
    Ui {
        /// Start in compact vertical sidebar mode.
        #[arg(long)]
        sidebar: bool,
        /// Split the current Ghostty terminal on the left and dock the sidebar UI.
        #[arg(long)]
        dock: bool,
        /// Render a single snapshot frame to stdout and exit.
        #[arg(long)]
        once: bool,
        /// Populate an in-memory 8-agent demo fleet for previewing the UI.
        #[arg(long)]
        demo: bool,
    },
    /// Spawn a child/reviewer agent in another harness and coordinate until done.
    #[command(visible_aliases = ["spawn-child", "pair"])]
    Delegate {
        /// Target child agent harness to spawn (codex, claude, agy, grok, opencode).
        #[arg(long, value_enum)]
        to: Agent,
        /// Role for the child agent (reviewer, worker, advisor).
        #[arg(long, value_enum, default_value_t = runtime::TaskRole::Reviewer)]
        role: runtime::TaskRole,
        /// Optional model name or slug for the child agent (e.g. sol-6.1, gpt-5.1-codex, claude-opus-4-6).
        #[arg(long, short = 'm')]
        model: Option<String>,
        /// Optional reasoning/thinking effort level (minimal, low, medium, high, xhigh, max).
        #[arg(long, short = 'e')]
        effort: Option<String>,
        /// Optional extra CLI flags to forward to the child harness.
        #[arg(long = "arg")]
        extra_args: Vec<String>,
        /// Task brief or review prompt for the child agent.
        #[arg(long)]
        prompt: Option<String>,
        /// Optional parent terminal UUID (auto-detected from Ghostty TTY when omitted).
        #[arg(long)]
        parent: Option<String>,
        /// Optional working directory (defaults to current directory).
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Block until the child agent sends its reply via `graveyard reply`.
        #[arg(long)]
        wait: bool,
        /// Maximum seconds to wait per CLI call when `--wait` is enabled (defaults to 90s to stay under 120s Bash tool timeouts).
        #[arg(long, default_value_t = 90)]
        timeout_secs: u64,
        /// Skip spawning a native Ghostty surface (for headless/scripted testing).
        #[arg(long, hide = true)]
        no_spawn: bool,
    },
    /// Run the built-in stdio MCP server for coordinating coding agents.
    Mcp,
    /// Send a follow-up revision or message from the parent agent to a child agent.
    Ask {
        /// Task ID (auto-detected from current parent terminal if omitted).
        #[arg(long)]
        task: Option<String>,
        /// Block until the child agent responds via `graveyard reply`.
        #[arg(long)]
        wait: bool,
        /// Maximum seconds to wait per CLI call when `--wait` is enabled.
        #[arg(long, default_value_t = 90)]
        timeout_secs: u64,
        /// Message or revision summary to send to the child agent.
        message: String,
    },
    /// Send a review verdict or task update from a child agent back to its parent.
    Reply {
        /// Task ID (auto-detected from GRAVEYARD_TASK_ID or current child terminal if omitted).
        #[arg(long)]
        task: Option<String>,
        /// Verdict / status of this turn (changes-requested, approved, done, comment).
        #[arg(long, value_enum, default_value_t = runtime::ReplyVerdict::ChangesRequested)]
        status: runtime::ReplyVerdict,
        /// Block until the parent agent sends the next round via `graveyard ask`.
        #[arg(long)]
        wait: bool,
        /// Maximum seconds to wait per CLI call when `--wait` is enabled.
        #[arg(long, default_value_t = 90)]
        timeout_secs: u64,
        /// Detailed findings, review feedback, or sign-off message.
        message: String,
    },
    /// Continue waiting for a peer agent's response on an active task without sending a duplicate message.
    Wait {
        /// Task id. Repeat to wait on several tasks and take the next child reply.
        #[arg(long = "task")]
        task: Vec<String>,
        /// Which peer to wait for (`parent` or `child`; auto-detected when omitted).
        #[arg(long = "for")]
        r#for: Option<String>,
        /// Maximum seconds to wait before returning a continuation prompt.
        #[arg(long, default_value_t = 90)]
        timeout_secs: u64,
    },
    /// Inspect cross-harness parent-child tasks and conversation rounds.
    #[command(visible_alias = "messages")]
    Tasks {
        /// Optional task ID to inspect full message history.
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        json: bool,
    },
    #[command(hide = true)]
    PtyHost {
        #[arg(long)]
        id: String,
        #[arg(long)]
        cwd: PathBuf,
        #[arg(long, default_value = "")]
        label: String,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        cmd: Vec<String>,
    },
    #[command(hide = true)]
    Attach {
        #[arg(long)]
        pty: String,
        #[arg(long)]
        slot: Option<String>,
    },
}

fn find_program(name: &str) -> Option<PathBuf> {
    app::executable(name)
}

fn doctor(state_dir: &Path) -> serde_json::Value {
    let ghostty = find_program("ghostty").or_else(|| {
        let path = PathBuf::from("/Applications/Ghostty.app/Contents/MacOS/ghostty");
        path.is_file().then_some(path)
    });
    let version = ghostty.as_ref().map(|path| {
        let path = path
            .to_str()
            .ok_or_else(|| invalid("Ghostty executable path is not valid UTF-8"))?;
        process::output(path, &["+version"], Duration::from_secs(10))
    });
    let (version, error) = match version {
        Some(Ok(text)) => (text.lines().next().map(str::to_owned), None),
        Some(Err(error)) => (None, Some(error.to_string())),
        None => (None, Some("Ghostty executable not found".into())),
    };
    let store = Store::new(state_dir.to_owned()).ok();
    let helper = store
        .as_ref()
        .and_then(|s| s.health_status().ok())
        .and_then(|health| health.get("watcher.process").cloned())
        .is_some_and(|key| graveyard::native::alive(&key));
    json!({
        "installation": {"configured":state_dir.join("install.json").is_file(), "pending_setup":state_dir.join("setup-pending.json").is_file(), "helper_alive":helper},
        "graveyard": env!("CARGO_PKG_VERSION"),
        "platform": std::env::consts::OS,
        "architecture": std::env::consts::ARCH,
        "ghostty": {"path": display_path(ghostty), "version": version, "error": error},
        "agents": {"agy": display_path(find_program("agy")), "codex": display_path(find_program("codex")), "claude": display_path(find_program("claude")), "grok": display_path(find_program("grok")), "opencode": display_path(find_program("opencode"))},
        "state_directory": state_dir.to_string_lossy(),
        "automatic_restore": "available after graveyard setup; runs at restored shell prompts",
        "terminal_integration_target": "macOS, Ghostty 1.4+"
    })
}

fn display_path(path: Option<PathBuf>) -> Option<String> {
    path.map(|value| value.to_string_lossy().into_owned())
}

fn read_hook(store: &Store, agent: Agent, strict: bool) -> Result<()> {
    let mut bytes = Vec::new();
    io::stdin()
        .take(MAX_HOOK_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_HOOK_BYTES {
        return Err(invalid("hook payload exceeds the 1 MiB limit"));
    }
    let payload = serde_json::from_slice(&bytes)?;
    // Reject malformed input before native automation or diagnostic writes.
    if !graveyard::sessions::unselected(agent, &payload)? {
        hook_session(agent, payload.clone(), "unbound")?;
    }
    if std::env::var_os("GHOSTTY_SURFACE_ID").is_some()
        || graveyard::runtime_env::var_os("HOST_KEY").is_some()
    {
        let result = app::register_hook(store, agent, payload);
        let diagnostic = match result {
            Ok(()) => "captured".to_owned(),
            Err(error) if graveyard::enroll::is_unmanaged(&error) && !strict => {
                format!("Capture skipped: {error}")
            }
            Err(error) if strict || agent == Agent::Opencode => {
                return Err(error);
            }
            Err(error) => format!("Capture skipped: {error}"),
        };
        // An optional native hook must never disrupt the user's agent prompt.
        // A diagnostic write failure must not turn into a second hook failure.
        let _ = store.health(&format!("hook.{}", agent.name()), &diagnostic);
    }
    Ok(())
}

fn launch_fleet(
    store: &Store,
    sidebar: bool,
    dock: bool,
    once: bool,
    demo: bool,
    out: &mut impl Write,
) -> Result<()> {
    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal() && !once && !demo;
    let notice = if interactive {
        prepare_fleet(store)?
    } else {
        None
    };
    ui::run(store, sidebar, dock, once, demo, notice, out)
}

fn prepare_fleet(store: &Store) -> Result<Option<(String, bool)>> {
    if !cfg!(target_os = "macos") {
        return Ok(None);
    }
    let mut parts = Vec::new();
    let mut failed = false;
    if !install::installation_current(&app::home()?, &store.directory, &std::env::current_exe()?)? {
        install::setup(&install::Options {
            home: app::home()?,
            state: store.directory.clone(),
            source: std::env::current_exe()?,
            dry_run: false,
            launch: true,
        })?;
        parts.push("Setup is complete.".to_string());
    }
    match macos::open_if_needed() {
        Ok(true) => parts.push("Ghostty is opening the sessions Graveyard launched.".to_string()),
        Ok(false) => {}
        Err(error) => {
            failed = true;
            parts.push(format!("Ghostty did not open ({error})."));
        }
    }
    Ok((!parts.is_empty()).then(|| (parts.join(" "), failed)))
}

fn run(cli: Cli, out: &mut impl Write) -> Result<i32> {
    let state_dir = match cli.state_dir {
        Some(path) => path,
        None => default_state_dir()?,
    };
    let store = Store::new(state_dir)?;
    macos::set_effect_directory(store.directory.clone());
    if cli.command.is_some() && (cli.dock || cli.sidebar || cli.once || cli.demo) {
        return Err(invalid(
            "run `graveyard --dock` or `graveyard --demo` on its own",
        ));
    }
    let command = match cli.command {
        None => Commands::Ui {
            sidebar: cli.sidebar,
            dock: cli.dock,
            once: cli.once,
            demo: cli.demo,
        },
        Some(command) => command,
    };
    match command {
        Commands::Setup { dry_run, no_launch } => {
            let paths = install::setup(&install::Options {
                home: app::home()?,
                state: store.directory.clone(),
                source: std::env::current_exe()?,
                dry_run,
                launch: !no_launch,
            })?;
            for path in paths {
                writeln!(
                    out,
                    "{} {}",
                    if dry_run {
                        "Would configure"
                    } else {
                        "Configured"
                    },
                    path.display()
                )?;
            }
            if !dry_run {
                writeln!(
                    out,
                    "\nGraveyard is installed. Open a new Ghostty tab to load shell integration.\nAllow macOS Automation access when prompted. Codex may ask you to trust its new hook once.\nRun graveyard status to inspect capture. Graveyard records agents it launches. Agents you start yourself are left alone."
                )?;
            }
        }
        Commands::Uninstall { no_launch } => {
            for path in install::uninstall(&store.directory, !no_launch)? {
                writeln!(out, "Removed integration: {}", path.display())?;
            }
            writeln!(
                out,
                "Saved sessions are retained. Open a new shell to discard already-loaded functions."
            )?;
        }
        Commands::Status { json: as_json } => {
            let bindings = store
                .bindings()?
                .into_iter()
                .filter(|binding| {
                    graveyard::enroll::is_enrolled(&store.directory, &binding.session.terminal_key)
                })
                .collect::<Vec<_>>();
            let mut health = store.health_status()?;
            if let Some(key) = health.get("watcher.process") {
                let alive = graveyard::native::alive(key);
                health.insert("watcher.alive".into(), alive.to_string());
            }
            if as_json {
                writeln!(
                    out,
                    "{}",
                    serde_json::to_string_pretty(&json!({"sessions":bindings,"health":health}))?
                )?;
            } else {
                if bindings.is_empty() {
                    writeln!(
                        out,
                        "No Graveyard sessions yet. Press n, or run graveyard delegate."
                    )?;
                }
                for binding in bindings {
                    writeln!(
                        out,
                        "{:<10} {:<6} {}\n  terminal: {}\n  {}\n  {}",
                        binding.phase,
                        binding.session.agent.name(),
                        binding.session.session_id,
                        binding.session.terminal_key,
                        binding.session.cwd.display(),
                        binding.reason
                    )?;
                }
                for (key, value) in health {
                    if value != "captured" {
                        writeln!(out, "{key}: {value}")?;
                    }
                }
            }
        }
        Commands::Watch { once } => app::watch(&store, once)?,
        Commands::Retry { terminal } => {
            let keys = if let Some(key) = terminal.as_deref() {
                if graveyard::enroll::is_enrolled(&store.directory, key) {
                    vec![key.to_owned()]
                } else {
                    Vec::new()
                }
            } else {
                store
                    .bindings()?
                    .into_iter()
                    .filter(|binding| {
                        matches!(binding.phase.as_str(), "attention" | "claim")
                            && graveyard::enroll::is_enrolled(
                                &store.directory,
                                &binding.session.terminal_key,
                            )
                    })
                    .map(|binding| binding.session.terminal_key)
                    .collect::<Vec<_>>()
            };
            if terminal.is_some() && keys.is_empty() {
                writeln!(out, "That terminal is not a Graveyard session.")?;
                return Ok(0);
            }
            let mut count = 0;
            for key in &keys {
                count += store.retry(Some(key))?;
            }
            let _ = app::refresh_ready(&store);
            writeln!(
                out,
                "Armed {count} session(s). Press Enter in each affected terminal; recovery never types into a busy tab."
            )?;
        }
        Commands::ShellReady { shell_pid } => {
            if let Err(error) = app::shell_ready(&store, shell_pid) {
                store.health("restore", &error.to_string())?;
            }
        }
        Commands::ShellIdentity { shell_pid } => match app::shell_identity(&store, shell_pid) {
            Ok(script) => write!(out, "{script}")?,
            Err(error) => {
                store.health("shell.identity", &error.to_string())?;
            }
        },
        Commands::Run { args, binary } => return app::run_codex(&store, &binary, &args),
        Commands::Doctor => writeln!(
            out,
            "{}",
            serde_json::to_string_pretty(&doctor(&store.directory))?
        )?,
        Commands::Inventory => writeln!(
            out,
            "{}",
            serde_json::to_string_pretty(&macos::inventory()?)?
        )?,
        Commands::Record {
            agent,
            session_id,
            session_file,
            terminal_key,
            cwd,
        } => {
            let cwd = cwd.unwrap_or(std::env::current_dir()?);
            let cwd = cwd.canonicalize()?;
            if !cwd.is_dir() {
                return Err(invalid("working directory is not a directory"));
            }
            let mut session = Session::new(terminal_key, agent, &session_id, cwd)?;
            session.session_file = session_file.map(|p| p.canonicalize()).transpose()?;
            session.validate_resume()?;
            store.record(&session)?;
            if uuid::Uuid::parse_str(&session.terminal_key).is_ok() {
                graveyard::enroll::enroll(&store.directory, &session.terminal_key)?;
            }
            writeln!(
                out,
                "Recorded {} {} for {}.",
                agent.name(),
                session.session_id,
                session.terminal_key
            )?;
        }
        Commands::Hook {
            agent,
            strict,
            quiet,
        } => {
            if let Err(error) = read_hook(&store, agent, strict) {
                if !quiet {
                    return Err(error);
                }
                let _ = store.health(
                    &format!("hook.{}", agent.name()),
                    &format!("Capture skipped: {error}"),
                );
            }
        }
        Commands::Plan { json: as_json } => {
            let sessions = store
                .list()?
                .into_iter()
                .filter(|session| {
                    graveyard::enroll::is_enrolled(&store.directory, &session.terminal_key)
                })
                .collect::<Vec<_>>();
            if as_json {
                let rows: Vec<_> = sessions.iter().map(|s| json!({
                    "terminal_key": s.terminal_key, "agent": s.agent, "session_id": s.session_id,
                    "cwd": s.cwd, "session_file": s.session_file, "argv": s.argv(), "cwd_exists": s.cwd.is_dir()
                })).collect();
                writeln!(out, "{}", serde_json::to_string_pretty(&rows)?)?;
            } else if sessions.is_empty() {
                writeln!(
                    out,
                    "No recorded sessions. Run graveyard setup, then check graveyard status."
                )?;
            } else {
                for session in sessions {
                    writeln!(out, "# {}\n{}", session.terminal_key, session.command()?)?;
                    if !session.cwd.is_dir() {
                        writeln!(
                            io::stderr().lock(),
                            "graveyard: directory is missing: {}",
                            session.cwd.display()
                        )?;
                    }
                }
            }
        }
        Commands::Forget {
            terminal_key,
            session_id,
        } => {
            let removed = store.forget(&terminal_key, &session_id)?;
            let _ = app::refresh_ready(&store);
            writeln!(
                out,
                "{}",
                if removed {
                    "Forgot recorded conversation."
                } else {
                    "No matching conversation; nothing changed."
                }
            )?;
        }
        Commands::Ui {
            sidebar,
            dock,
            once,
            demo,
        } => {
            launch_fleet(&store, sidebar, dock, once, demo, out)?;
        }
        Commands::Delegate {
            to,
            role,
            model,
            effort,
            extra_args,
            prompt,
            parent,
            cwd,
            wait,
            timeout_secs,
            no_spawn,
        } => {
            let cwd = cwd.unwrap_or(std::env::current_dir()?);
            let cwd = cwd.canonicalize().unwrap_or(cwd);
            let exe = std::env::current_exe()?;
            let raw_prompt = prompt.as_deref().unwrap_or("");
            let (task, seq, _) = runtime::delegate_task(
                &store,
                &runtime::DelegateSpec {
                    exe: &exe,
                    parent_key: parent.as_deref(),
                    parent_agent: None,
                    target_uuid: None,
                    child_agent: to,
                    role,
                    raw_prompt,
                    options: runtime::AgentLaunchOptions {
                        model,
                        effort,
                        extra_args,
                    },
                    cwd: &cwd,
                    no_spawn,
                    sidebar_cmd: None,
                },
            )?;
            if wait && !no_spawn {
                let text = runtime::wait_or_timeout_for_parent(
                    &store,
                    &exe,
                    task,
                    seq,
                    Duration::from_secs(timeout_secs.max(1)),
                )?;
                write!(out, "{text}")?;
            } else {
                writeln!(
                    out,
                    "Spawned {} ({}) for task {} in terminal {}.\nWait for reply with:\n  graveyard wait --task {} --for child",
                    to.name(),
                    role.label(),
                    task.task_id,
                    task.child_terminal_key,
                    task.task_id
                )?;
            }
        }
        Commands::Mcp => {
            runtime::run_mcp_server(&store, io::stdin().lock(), out)?;
        }
        Commands::Ask {
            task,
            wait,
            timeout_secs,
            message,
        } => {
            let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("graveyard"));
            let my_key = runtime::resolve_caller_terminal_key(&store);
            let task_id =
                runtime::resolve_task_id(&store, task.as_deref(), my_key.as_deref(), false)?;
            let (updated_task, seq) = runtime::record_parent_message(&store, &task_id, &message)?;
            if wait {
                let text = runtime::wait_or_timeout_for_parent(
                    &store,
                    &exe,
                    updated_task,
                    seq,
                    Duration::from_secs(timeout_secs.max(1)),
                )?;
                write!(out, "{text}")?;
            } else {
                writeln!(
                    out,
                    "Sent round {} update to {} on task {}.",
                    updated_task.round,
                    updated_task.child_agent.name(),
                    updated_task.task_id
                )?;
            }
        }
        Commands::Reply {
            task,
            status,
            wait,
            timeout_secs,
            message,
        } => {
            let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("graveyard"));
            let my_key = runtime::resolve_caller_terminal_key(&store);
            let task_id =
                runtime::resolve_task_id(&store, task.as_deref(), my_key.as_deref(), true)?;
            let (updated_task, seq) =
                runtime::record_child_reply(&store, &task_id, status, &message)?;
            if wait && !status.is_terminal() {
                let text = runtime::wait_or_timeout_for_child(
                    &store,
                    &exe,
                    updated_task,
                    seq,
                    Duration::from_secs(timeout_secs.max(1)),
                )?;
                write!(out, "{text}")?;
            } else {
                writeln!(
                    out,
                    "Recorded {} reply (round {}) for task {}.",
                    status.as_str(),
                    updated_task.round,
                    updated_task.task_id
                )?;
            }
        }
        Commands::Wait {
            task,
            r#for,
            timeout_secs,
        } => {
            let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("graveyard"));
            let expected = match r#for
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase())
                .as_deref()
            {
                Some("parent") => "parent",
                Some("child") => "child",
                _ => {
                    if graveyard::runtime_env::var_os("TASK_ID").is_some() {
                        "parent"
                    } else {
                        "child"
                    }
                }
            };
            let is_child = expected == "parent";
            let text = if task.len() > 1 {
                if expected != "child" {
                    return Err(invalid(
                        "a wait over several tasks collects child replies; pass --for child",
                    ));
                }
                runtime::wait_for_fanout_formatted(
                    &store,
                    &exe,
                    &task,
                    Duration::from_secs(timeout_secs.max(1)),
                )?
            } else {
                let my_key = runtime::resolve_caller_terminal_key(&store);
                let task_id = runtime::resolve_task_id(
                    &store,
                    task.first().map(String::as_str),
                    my_key.as_deref(),
                    is_child,
                )?;
                runtime::wait_for_peer_formatted(
                    &store,
                    &exe,
                    &task_id,
                    expected,
                    Duration::from_secs(timeout_secs.max(1)),
                )?
            };
            write!(out, "{text}")?;
        }
        Commands::Tasks {
            task,
            json: as_json,
        } => {
            if let Some(task_id) = task {
                let (t, msgs) = runtime::get_task(&store, &task_id)?
                    .ok_or_else(|| invalid(format!("unknown task: {task_id}")))?;
                if as_json {
                    writeln!(
                        out,
                        "{}",
                        serde_json::to_string_pretty(&t.to_json(Some(&msgs)))?
                    )?;
                } else {
                    writeln!(
                        out,
                        "Task {} · {} ⇄ {} ({}) · Round {} · {}",
                        t.task_id,
                        t.parent_agent.map(Agent::name).unwrap_or("parent"),
                        t.child_agent.name(),
                        t.role.label(),
                        t.round,
                        t.status.badge()
                    )?;
                    for m in msgs {
                        let v = if m.verdict.is_empty() {
                            String::new()
                        } else {
                            format!(" [{}]", m.verdict)
                        };
                        writeln!(out, "  [R{} · {}{}] {}", m.round, m.sender_agent, v, m.body)?;
                    }
                }
            } else {
                let tasks = runtime::list_tasks(&store)?;
                if as_json {
                    let rows: Vec<_> = tasks.iter().map(|t| t.to_json(None)).collect();
                    writeln!(out, "{}", serde_json::to_string_pretty(&rows)?)?;
                } else if tasks.is_empty() {
                    writeln!(
                        out,
                        "No active parent-child tasks. Spawn one with `graveyard delegate --to codex` or press `p`."
                    )?;
                } else {
                    for t in tasks {
                        writeln!(
                            out,
                            "{:<10} {:<14} {} ⇄ {} ({}) · R{}\n  parent: {}\n  child:  {}\n  cwd:    {}\n  goal:   {}",
                            t.task_id,
                            t.status.as_str(),
                            t.parent_agent.map(Agent::name).unwrap_or("parent"),
                            t.child_agent.name(),
                            t.role.label(),
                            t.round,
                            t.parent_terminal_key,
                            t.child_terminal_key,
                            t.cwd.display(),
                            t.goal
                        )?;
                    }
                }
            }
        }
        Commands::PtyHost {
            id,
            cwd,
            label,
            cmd,
        } => {
            runtime::run_pty_host(&store.directory, &id, &cwd, &label, &cmd)?;
        }
        Commands::Attach { pty, slot } => {
            runtime::run_attach(&store.directory, &pty, slot.as_deref())?;
        }
    }
    out.flush()?;
    Ok(0)
}

fn is_broken_pipe(error: &Error) -> bool {
    error
        .downcast_ref::<io::Error>()
        .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
}

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    match run(cli, &mut io::stdout().lock()) {
        Ok(code) => std::process::ExitCode::from(code.clamp(0, 255) as u8),
        Err(error) if is_broken_pipe(&error) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr().lock(), "graveyard: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
