//! A coordinator's private directory and the command that starts or resumes it.
//!
//! Each coordinator gets `coordinators/<key>/`: a record of what was launched,
//! the acpee MCP wiring for that session only, and acpee's own state. Nothing in
//! the person's global agent configuration is edited to start a coordinator.

use crate::acpee::Endpoint;
use crate::sessions::{Agent, SessionId, shell_quote};
use crate::{Result, acpee, files, invalid};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// What Graveyard launched under one session key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Launch {
    pub key: String,
    pub agent: Agent,
    pub cwd: PathBuf,
    pub created_at: i64,
}

/// The saved conversation to resume, with the launch options captured for it.
#[derive(Clone, Copy, Debug)]
pub struct ResumeTarget<'a> {
    pub session_id: &'a SessionId,
    pub options: &'a [String],
}

pub fn coordinator_dir(state_dir: &Path, key: &str) -> Result<PathBuf> {
    let id = Uuid::parse_str(key.trim()).map_err(|_| invalid("coordinator key must be a UUID"))?;
    Ok(state_dir.join("coordinators").join(id.to_string()))
}

const INSTRUCTIONS: &str = "[Graveyard]\n\
     You are a coordinator. Subagents are ACP sessions owned by acpee, not terminals.\n\
     Use the acpee MCP tools: list_profiles, spawn_agents, dispatch_prompts, await_events, resolve_interrupt, steer_or_cancel, inspect_agent, merge_worktree.\n\
     Start subagents with spawn_agents. Watch them with await_events. Answer questions and permission requests with resolve_interrupt.\n\
     Do not open more Graveyard terminals or Ghostty panes for subagents.\n";

impl Launch {
    pub fn new(key: String, agent: Agent, cwd: PathBuf) -> Self {
        Self {
            key,
            agent,
            cwd,
            created_at: super::pty::unix_now(),
        }
    }

    pub fn load(state_dir: &Path, key: &str) -> Option<Self> {
        let dir = coordinator_dir(state_dir, key).ok()?;
        let bytes = files::read(&dir.join("launch.json"), 65_536).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub fn label(&self) -> String {
        self.cwd
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| self.cwd.to_string_lossy().into_owned())
    }

    /// Writes the per-coordinator files. Safe to repeat; a resume calls it again
    /// so the wiring follows the acpee binary currently installed.
    pub fn prepare(&self, state_dir: &Path, acpee: &Path) -> Result<()> {
        let dir = coordinator_dir(state_dir, &self.key)?;
        files::private_dir(&dir)?;
        let endpoint = acpee::endpoint(acpee, &dir);
        acpee::write_private(&dir.join("mcp.json"), &acpee::mcp_servers_json(&endpoint)?)?;
        match self.agent {
            Agent::Grok => prepare_grok_home(&dir, &endpoint, state_dir)?,
            Agent::Agy => prepare_agy_workspace(&dir, &endpoint)?,
            Agent::Opencode => {
                acpee::write_private(&dir.join("INSTRUCTIONS.md"), INSTRUCTIONS)?;
            }
            Agent::Claude | Agent::Codex => {}
        }
        acpee::write_private(&dir.join("launch.json"), &serde_json::to_string(self)?)
    }

    /// The shell command a session host runs for this coordinator.
    ///
    /// It runs the agent with this coordinator's wiring under `shell`, and leaves
    /// a shell behind when the agent exits. With `resume` it reopens that exact
    /// conversation. With `prompt` the agent starts on that prompt. It comes
    /// last, the way each agent takes a first prompt, and is never saved as a
    /// launch option.
    pub fn command(
        &self,
        state_dir: &Path,
        acpee: &Path,
        resume: Option<ResumeTarget<'_>>,
        prompt: Option<&str>,
        shell: &Shell,
    ) -> Result<String> {
        let dir = coordinator_dir(state_dir, &self.key)?;
        let endpoint = acpee::endpoint(acpee, &dir);
        let (wiring, mut env) = wiring(self.agent, &dir, &endpoint);
        let saved = resume.map(|target| target.options).unwrap_or_default();
        crate::agents::validate_options(self.agent, saved)?;

        let mut argv = vec![self.agent.name().to_owned()];
        argv.extend(wiring);
        for flag in required_flags(self.agent) {
            if !saved.iter().any(|option| option == flag) {
                argv.push((*flag).to_owned());
            }
        }
        // A saved option that repeats part of the wiring, such as the workspace
        // directory an agent was started with, is passed once.
        let mut index = 0;
        while index < saved.len() {
            let repeated = saved.get(index + 1).is_some_and(|value| {
                argv.windows(2)
                    .any(|pair| pair[0] == saved[index] && &pair[1] == value)
            });
            if repeated && saved[index].starts_with('-') {
                index += 2;
                continue;
            }
            argv.push(saved[index].clone());
            index += 1;
        }
        if let Some(target) = resume {
            argv.push(self.agent.resume_flag().to_owned());
            argv.push(target.session_id.to_string());
        }
        if let Some(prompt) = prompt {
            if prompt.is_empty() || prompt.starts_with('-') || prompt.chars().any(char::is_control)
            {
                return Err(invalid("a first prompt must be one line of plain text"));
            }
            argv.extend(first_prompt(self.agent, prompt));
        }

        let cwd = self
            .cwd
            .to_str()
            .ok_or_else(|| invalid("working directory is not valid UTF-8"))?;
        let mut exports = Vec::new();
        if let Some(prefix) = &shell.path_prefix {
            let prefix = prefix
                .to_str()
                .ok_or_else(|| invalid("PATH prefix is not valid UTF-8"))?;
            exports.push(format!("PATH={}:\"$PATH\"", shell_quote(prefix)));
        }
        env.sort();
        exports.extend(
            env.iter()
                .map(|(name, value)| format!("{name}={}", shell_quote(value))),
        );
        let invocation = argv
            .iter()
            .map(|arg| shell_quote(arg))
            .collect::<Vec<_>>()
            .join(" ");
        // A missing directory stops the launch; the agent must not start elsewhere.
        let inner = format!(
            "cd -- {} || exit 1; export {}; {invocation}; exec {}",
            shell_quote(cwd),
            exports.join(" "),
            shell_quote(&shell.program)
        );
        Ok(format!(
            "{} {} {}",
            shell_quote(&shell.program),
            shell.flags,
            shell_quote(&inner)
        ))
    }
}

/// The arguments that start an agent on a first prompt and leave it running.
fn first_prompt(agent: Agent, prompt: &str) -> Vec<String> {
    match agent {
        // These two name it. A bare argument is not a prompt to them.
        Agent::Agy => vec!["--prompt-interactive".to_owned(), prompt.to_owned()],
        Agent::Opencode => vec!["--prompt".to_owned(), prompt.to_owned()],
        Agent::Claude | Agent::Codex | Agent::Grok => vec![prompt.to_owned()],
    }
}

/// The shell a session command runs under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shell {
    pub program: String,
    /// Flags placed before the command string, ending in `c`.
    pub flags: String,
    /// A directory put first on PATH after the shell's own startup files ran.
    pub path_prefix: Option<PathBuf>,
}

impl Shell {
    /// The person's login shell, interactive, so the agent sees their usual PATH.
    pub fn login() -> Self {
        Self {
            program: user_shell(),
            flags: "-lic".into(),
            path_prefix: None,
        }
    }
}

/// Removes a coordinator's private directory once its session is closed for good.
pub fn remove(state_dir: &Path, key: &str) {
    if let Ok(dir) = coordinator_dir(state_dir, key) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Where Grok keeps its registry for this coordinator, if it has a private home.
pub fn grok_home(state_dir: &Path, key: &str) -> Option<PathBuf> {
    let home = coordinator_dir(state_dir, key).ok()?.join("grok-home");
    home.is_dir().then_some(home)
}

fn user_shell() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|shell| shell.starts_with('/') && !shell.chars().any(char::is_control))
        .unwrap_or_else(|| "/bin/zsh".into())
}

/// Flags a coordinator always runs with. Codex needs its own server so its
/// hooks run under the terminal that owns the conversation.
fn required_flags(agent: Agent) -> &'static [&'static str] {
    match agent {
        Agent::Codex => &["--no-daemon"],
        Agent::Grok => &["--no-subagents"],
        Agent::Claude | Agent::Agy | Agent::Opencode => &[],
    }
}

/// JSON string syntax is also a valid TOML basic string.
fn toml_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into())
}

/// Arguments and environment that give one session the acpee MCP and its instructions.
fn wiring(agent: Agent, dir: &Path, endpoint: &Endpoint) -> (Vec<String>, Vec<(String, String)>) {
    let mut args = Vec::new();
    let mut env = vec![(
        "ACPEE_STATE_DIR".to_owned(),
        dir.to_string_lossy().into_owned(),
    )];
    match agent {
        Agent::Claude => {
            args.extend([
                "--mcp-config".to_owned(),
                dir.join("mcp.json").to_string_lossy().into_owned(),
                "--allowedTools".to_owned(),
                "mcp__acpee__*".to_owned(),
                "--append-system-prompt".to_owned(),
                INSTRUCTIONS.to_owned(),
            ]);
        }
        Agent::Codex => {
            let arguments =
                serde_json::to_string(&endpoint.args).unwrap_or_else(|_| "[\"stdio\"]".into());
            for setting in [
                format!(
                    "mcp_servers.acpee.command={}",
                    toml_string(&endpoint.command)
                ),
                format!("mcp_servers.acpee.args={arguments}"),
                "mcp_servers.acpee.tool_timeout_sec=1800".to_owned(),
                "mcp_servers.acpee.startup_timeout_sec=30".to_owned(),
                format!("developer_instructions={}", toml_string(INSTRUCTIONS)),
            ] {
                args.extend(["-c".to_owned(), setting]);
            }
        }
        Agent::Agy => {
            args.extend([
                "--add-dir".to_owned(),
                dir.join("agy-workspace").to_string_lossy().into_owned(),
            ]);
        }
        Agent::Opencode => {
            let command: Vec<String> = std::iter::once(endpoint.command.clone())
                .chain(endpoint.args.iter().cloned())
                .collect();
            let config = json!({
                "instructions": [dir.join("INSTRUCTIONS.md").to_string_lossy()],
                "mcp": {"acpee": {"type": "local", "command": command, "enabled": true}},
            });
            env.push(("OPENCODE_CONFIG_CONTENT".to_owned(), config.to_string()));
        }
        Agent::Grok => {
            args.extend(["--rules".to_owned(), INSTRUCTIONS.to_owned()]);
            env.push((
                "GROK_HOME".to_owned(),
                dir.join("grok-home").to_string_lossy().into_owned(),
            ));
        }
    }
    (args, env)
}

fn prepare_agy_workspace(dir: &Path, endpoint: &Endpoint) -> Result<()> {
    let workspace = dir.join("agy-workspace");
    let plugin = workspace.join(".agents").join("plugins").join("acpee");
    std::fs::create_dir_all(workspace.join(".git"))?;
    std::fs::create_dir_all(&plugin)?;
    acpee::write_private(&workspace.join("AGENTS.md"), INSTRUCTIONS)?;
    acpee::write_private(
        &plugin.join("plugin.json"),
        &json!({
            "name": "acpee",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "ACP supervisor for this Graveyard coordinator",
        })
        .to_string(),
    )?;
    acpee::write_private(
        &plugin.join("mcp_config.json"),
        &acpee::mcp_servers_json(endpoint)?,
    )
}

/// The hooks a Grok coordinator reports through. Grok reads hook files from
/// its home, and a coordinator's home is its own, so nothing of the person's
/// is edited. `StopCancelled` is how Grok reports a turn that was interrupted.
fn grok_hooks(state_dir: &Path) -> String {
    let binary = crate::install::installed_binary(state_dir)
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_else(|| PathBuf::from("graveyard"));
    let command = crate::install::hook_command(&binary, state_dir, Agent::Grok.name());
    let group = json!([{"hooks": [{"type": "command", "command": command, "timeout": 10}]}]);
    json!({"hooks": {
        "SessionStart": group,
        "UserPromptSubmit": group,
        "Stop": group,
        "StopCancelled": group,
    }})
    .to_string()
}

/// Grok reads its MCP servers and its hooks from its home, so a coordinator
/// gets a private one: the person's config plus the acpee table, Graveyard's
/// hooks, and a link to their sign-in.
fn prepare_grok_home(dir: &Path, endpoint: &Endpoint, state_dir: &Path) -> Result<()> {
    let home = dir.join("grok-home");
    files::private_dir(&home)?;
    files::private_dir(&home.join("hooks"))?;
    acpee::write_private(
        &home.join("hooks").join("graveyard.json"),
        &grok_hooks(state_dir),
    )?;
    let mut body = String::new();
    if let Some(user_home) = std::env::var_os("HOME").filter(|home| !home.is_empty()) {
        let user_grok = PathBuf::from(user_home).join(".grok");
        link_regular_file(&user_grok.join("auth.json"), &home.join("auth.json"))?;
        body = read_regular_limited(&user_grok.join("config.toml"), 262_144).unwrap_or_default();
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
    }
    if !body.contains("[mcp_servers.acpee]") {
        let arguments = endpoint
            .args
            .iter()
            .map(|arg| toml_string(arg))
            .collect::<Vec<_>>()
            .join(", ");
        body.push_str(&format!(
            "\n[mcp_servers.acpee]\ncommand = {}\nargs = [{arguments}]\nenabled = true\nstartup_timeout_sec = 30\ntool_timeout_sec = 1800\n",
            toml_string(&endpoint.command),
        ));
    }
    acpee::write_private(&home.join("config.toml"), &body)
}

fn read_regular_limited(path: &Path, limit: u64) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() || meta.len() > limit {
        return None;
    }
    String::from_utf8(files::read(path, limit).ok()?).ok()
}

/// Links the person's sign-in into the private home. A missing source is fine.
fn link_regular_file(source: &Path, dest: &Path) -> Result<()> {
    if dest.symlink_metadata().is_ok() {
        return Ok(());
    }
    let Ok(meta) = std::fs::symlink_metadata(source) else {
        return Ok(());
    };
    if !meta.file_type().is_file() {
        return Ok(());
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(source, dest)?;
    Ok(())
}
