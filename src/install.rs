//! Transactional installation. Configuration edits are owned and reversible.
//!
//! Setup touches as little of the account as it can: the agents' own hook
//! files, the OpenCode plugin list, a copy of the executable for standalone
//! installs, and one LaunchAgent. It does not edit shell startup files or the
//! terminal's configuration. Blocks an older version wrote there are removed.
use crate::distribution::{self, Distribution};
use crate::sessions::shell_quote;
use crate::{Result, files, invalid, process, runtime_env};
use jsonc_parser::cst::{CstInputValue, CstObject, CstRootNode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const BEGIN: &str = "# >>> graveyard >>>";
const END: &str = "# <<< graveyard <<<";
const LABEL: &str = "dev.graveyard.agent";
/// Largest configuration file setup will read and rewrite.
const MAX_BINARY: u64 = 10 * 1024 * 1024;
/// Largest executable setup will copy. A debug build is far above the release budget.
const MAX_EXECUTABLE: u64 = 256 * 1024 * 1024;
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Hook events Graveyard has ever installed. Removal looks at all of them.
const HOOK_EVENTS: [&str; 5] = [
    "SessionStart",
    "UserPromptSubmit",
    "Stop",
    "Notification",
    "PostToolUse",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Kind {
    Block,
    Hook { agent: String, command: String },
    Owned { digest: String },
    Plugin { specifier: String },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstalledFile {
    pub path: PathBuf,
    pub kind: Kind,
    /// Setup created this file. Uninstall removes it again if nothing else is in it.
    #[serde(default)]
    pub created: bool,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub generation: String,
    pub home: PathBuf,
    pub binary: PathBuf,
    #[serde(default)]
    pub distribution: Distribution,
    /// Written by versions that installed a Codex PATH shim. Unused now.
    #[serde(default)]
    pub codex_binary: Option<PathBuf>,
    pub files: Vec<InstalledFile>,
    /// The Graveyard version that wrote this manifest.
    #[serde(default)]
    pub version: String,
    /// Agents whose configuration existed, and was edited, at setup time.
    #[serde(default)]
    pub agents: Vec<String>,
}

/// What setup will do, or did, to one path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Create,
    Modify,
    Delete,
    Unchanged,
}

impl Change {
    pub const fn verb(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Modify => "modify",
            Self::Delete => "delete",
            Self::Unchanged => "unchanged",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned {
    pub path: PathBuf,
    pub change: Change,
}
#[derive(Serialize, Deserialize)]
struct JournalEntry {
    path: PathBuf,
    backup: Option<PathBuf>,
    after_digest: Option<String>,
    #[serde(default)]
    mode: Option<u32>,
}
#[derive(Serialize, Deserialize)]
struct Journal {
    manifest_digest: String,
    home: PathBuf,
    entries: Vec<JournalEntry>,
}
struct Edit {
    path: PathBuf,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
    kind: Kind,
    executable: bool,
    mode: Option<u32>,
}
pub struct Options {
    pub home: PathBuf,
    pub state: PathBuf,
    pub source: PathBuf,
    pub dry_run: bool,
    pub launch: bool,
}

/// The command an agent's hook runs: this state directory's Graveyard, told
/// which agent is reporting. It reports nothing back to the agent.
pub fn hook_command(binary: &Path, state: &Path, agent: &str) -> String {
    format!(
        "{} --state-dir {} hook {agent} --quiet",
        shell_quote(&binary.to_string_lossy()),
        shell_quote(&state.to_string_lossy())
    )
}

/// The Graveyard executable setup installed for this state directory, which is
/// the one hooks should name: it stays where it is across upgrades.
pub fn installed_binary(state: &Path) -> Option<PathBuf> {
    let bytes = optional(&state.join("install.json")).ok()??;
    let manifest: Manifest = serde_json::from_slice(&bytes).ok()?;
    Some(manifest.binary)
}

/// True when this binary is already installed for `home` and no setup was interrupted.
pub fn installation_current(home: &Path, state: &Path, source: &Path) -> Result<bool> {
    if state.join("setup-pending.json").is_file() {
        return Ok(false);
    }
    let Some(bytes) = optional(&state.join("install.json"))? else {
        return Ok(false);
    };
    let Ok(manifest) = serde_json::from_slice::<Manifest>(&bytes) else {
        return Ok(false);
    };
    if manifest.home != home {
        return Err(invalid("installation manifest belongs to another home"));
    }
    let location = distribution::installation_binary(source, home)?;
    Ok(manifest.binary == location.path
        && manifest.distribution == location.distribution
        && manifest.version == VERSION
        && manifest.agents == present_agents(home))
}

/// Where each agent keeps the configuration setup edits, for agents that are installed.
fn agent_roots(home: &Path) -> Vec<(&'static str, PathBuf)> {
    let roots = installation_roots(home);
    let own_home = runtime_env::home().is_ok_and(|actual| actual == home);
    [
        ("claude", roots.claude),
        ("codex", roots.codex),
        ("agy", home.join(".gemini")),
        ("opencode", crate::bridges::opencode_root(home, own_home)),
    ]
    .into_iter()
    .filter(|(_, root)| root.is_dir())
    .collect()
}

fn present_agents(home: &Path) -> Vec<String> {
    agent_roots(home)
        .into_iter()
        .map(|(agent, _)| agent.to_owned())
        .collect()
}

pub fn digest(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    Sha256::digest(bytes)
        .iter()
        .flat_map(|byte| {
            [
                char::from(HEX[(byte >> 4) as usize]),
                char::from(HEX[(byte & 0x0f) as usize]),
            ]
        })
        .collect()
}
fn optional(path: &Path) -> Result<Option<Vec<u8>>> {
    optional_limited(path, MAX_BINARY)
}

fn optional_limited(path: &Path, limit: u64) -> Result<Option<Vec<u8>>> {
    match files::read(path, limit) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}
fn text(path: &Path) -> Result<String> {
    Ok(String::from_utf8(optional(path)?.unwrap_or_default())?)
}

pub fn marked(content: &str, body: Option<&str>) -> Result<String> {
    let mut output = strip_marked(content, BEGIN, END)?;
    if let Some(body) = body {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str(&format!("{BEGIN}\n{body}\n{END}\n"));
    }
    Ok(output)
}

fn strip_marked(content: &str, begin: &str, end: &str) -> Result<String> {
    let starts = content.matches(begin).count();
    let ends = content.matches(end).count();
    if starts != ends || starts > 1 {
        return Err(invalid("configuration has malformed Graveyard markers"));
    }
    if starts == 0 {
        return Ok(content.to_owned());
    }
    let (Some(start), Some(end_at)) = (content.find(begin), content.find(end)) else {
        return Err(invalid("configuration has malformed Graveyard markers"));
    };
    if end_at < start {
        return Err(invalid("configuration markers are reversed"));
    }
    if start > 0 && content.as_bytes()[start - 1] != b'\n' {
        return Err(invalid("Graveyard marker is not on its own line"));
    }
    let mut finish = end_at + end.len();
    if content.as_bytes().get(finish) == Some(&b'\n') {
        finish += 1;
    }
    Ok(format!("{}{}", &content[..start], &content[finish..]))
}

fn hook_entry(command: &str) -> CstInputValue {
    CstInputValue::Object(vec![
        ("type".into(), CstInputValue::String("command".into())),
        ("command".into(), CstInputValue::String(command.into())),
        ("timeout".into(), CstInputValue::Number("10".into())),
    ])
}

fn string_field(object: &CstObject, name: &str) -> Option<String> {
    object
        .get(name)?
        .value()?
        .as_string_lit()?
        .decoded_value()
        .ok()
}

/// Events installed for one agent. Claude reports the end of a turn, a request
/// for attention, and each finished tool, which is what lets the sidebar say
/// who is waiting. Codex reports the end of a turn, with its final answer.
fn hook_events(agent: &str) -> &'static [&'static str] {
    match agent {
        "claude" => &HOOK_EVENTS,
        "codex" => &HOOK_EVENTS[..3],
        _ => &HOOK_EVENTS[..2],
    }
}

/// Adds or removes Graveyard's hook in an agent's configuration text.
///
/// The edit keeps the file's own formatting, key order and comments; only the
/// entries carrying `command` are touched. An empty input is an empty object.
pub fn merge_hook(input: &str, agent: &str, command: &str, remove: bool) -> Result<String> {
    let root = CstRootNode::parse(
        if input.trim().is_empty() {
            "{}\n"
        } else {
            input
        },
        &Default::default(),
    )
    .map_err(|error| invalid(error.to_string()))?;
    let object = root
        .object_value()
        .ok_or_else(|| invalid("agent configuration must be an object"))?;
    if agent == "agy" {
        merge_named_hook(&object, command, remove)?;
    } else {
        merge_event_hooks(&object, hook_events(agent), command, remove)?;
    }
    Ok(root.to_string())
}

/// The events hooked for agy. Two of them name the conversation. `Stop` ends
/// a turn.
const AGY_EVENTS: [&str; 3] = ["SessionStart", "PreInvocation", "Stop"];

/// agy keys hooks by name. Graveyard owns the entry named `graveyard` only
/// while it still carries the description and command setup wrote. An entry
/// it owns that an earlier version wrote, with fewer events, is rewritten.
fn merge_named_hook(object: &CstObject, command: &str, remove: bool) -> Result<()> {
    let existing = object.get("graveyard");
    let entry = existing.as_ref().and_then(|prop| prop.object_value());
    let runs = |event: &str| {
        entry
            .as_ref()
            .and_then(|entry| entry.array_value(event))
            .is_some_and(|rows| {
                rows.elements().iter().any(|row| {
                    row.as_object()
                        .and_then(|row| string_field(&row, "command"))
                        .as_deref()
                        == Some(command)
                })
            })
    };
    let owned = entry.as_ref().is_some_and(|entry| {
        string_field(entry, "description").as_deref() == Some("Managed by Graveyard")
    }) && runs("SessionStart");
    if remove {
        if owned && let Some(prop) = existing {
            prop.remove();
        }
        return Ok(());
    }
    if existing.is_some() && !owned {
        return Err(invalid("an unrelated hook is already named graveyard"));
    }
    if owned && AGY_EVENTS.iter().all(|event| runs(event)) {
        // Already installed; leave the file as it is.
        return Ok(());
    }
    let mut fields = vec![(
        "description".to_owned(),
        CstInputValue::String("Managed by Graveyard".into()),
    )];
    fields.extend(AGY_EVENTS.iter().map(|event| {
        (
            (*event).to_owned(),
            CstInputValue::Array(vec![hook_entry(command)]),
        )
    }));
    let wanted = CstInputValue::Object(fields);
    match existing {
        Some(prop) => prop.set_value(wanted),
        None => {
            object.append("graveyard", wanted);
        }
    }
    Ok(())
}

/// Claude Code and Codex share one shape: `hooks.<Event>` is a list of groups,
/// each with its own `hooks` list of commands.
fn merge_event_hooks(
    object: &CstObject,
    events: &[&str],
    command: &str,
    remove: bool,
) -> Result<()> {
    let hooks = match object.get("hooks") {
        None if remove => return Ok(()),
        None => object
            .object_value_or_create("hooks")
            .ok_or_else(|| invalid("hooks must be an object"))?,
        Some(prop) => prop
            .object_value()
            .ok_or_else(|| invalid("hooks must be an object"))?,
    };
    // Each event is settled on its own, and an entry that is already where it
    // should be is not touched. A repeated setup leaves the file byte for byte
    // as it was, and nothing a person added is moved.
    let mut removed_any = false;
    for event in HOOK_EVENTS {
        let wanted = !remove && events.contains(&event);
        let Some(prop) = hooks.get(event) else {
            if wanted {
                append_hook_group(&hooks, event, command)?;
            }
            continue;
        };
        let Some(groups) = prop.array_value() else {
            // Someone else's value. It blocks an install and is not ours to remove.
            if wanted {
                return Err(invalid("hook event must be an array"));
            }
            continue;
        };
        let mut ours = Vec::new();
        for group in groups.elements() {
            let Some(entries) = group.as_object().and_then(|g| g.array_value("hooks")) else {
                continue;
            };
            for entry in entries.elements() {
                if entry
                    .as_object()
                    .and_then(|entry| string_field(&entry, "command"))
                    .as_deref()
                    == Some(command)
                {
                    ours.push((group.clone(), entries.clone(), entry));
                }
            }
        }
        let had = !ours.is_empty();
        // Keep the first entry where one is wanted; drop duplicates and unwanted ones.
        for (group, entries, entry) in ours.into_iter().skip(usize::from(wanted)) {
            entry.remove();
            removed_any = true;
            if entries.elements().is_empty() {
                group.remove();
            }
        }
        if wanted && !had {
            append_hook_group(&hooks, event, command)?;
        }
        // An event list is removed only when this call emptied it.
        if !wanted && had && groups.elements().is_empty() {
            prop.remove();
        }
    }
    if removed_any
        && hooks.properties().is_empty()
        && let Some(prop) = object.get("hooks")
    {
        prop.remove();
    }
    Ok(())
}

fn append_hook_group(hooks: &CstObject, event: &str, command: &str) -> Result<()> {
    hooks
        .array_value_or_create(event)
        .ok_or_else(|| invalid("hook event must be an array"))?
        .append(CstInputValue::Object(vec![(
            "hooks".into(),
            CstInputValue::Array(vec![hook_entry(command)]),
        )]));
    Ok(())
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
pub fn launch_agent(binary: &Path, state: &Path, home: &Path, path: &str) -> String {
    let roots = installation_roots(home);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>Label</key><string>{LABEL}</string>
<key>ProgramArguments</key><array><string>{}</string><string>--state-dir</string><string>{}</string><string>watch</string></array>
<key>RunAtLoad</key><true/><key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict><key>ThrottleInterval</key><integer>10</integer>
<key>ProcessType</key><string>Background</string>
<key>EnvironmentVariables</key><dict><key>HOME</key><string>{}</string><key>PATH</key><string>{}</string>
<key>CODEX_HOME</key><string>{}</string><key>CLAUDE_CONFIG_DIR</key><string>{}</string><key>GROK_HOME</key><string>{}</string></dict>
<key>StandardOutPath</key><string>/dev/null</string><key>StandardErrorPath</key><string>/dev/null</string></dict></plist>
"#,
        xml(&binary.to_string_lossy()),
        xml(&state.to_string_lossy()),
        xml(&home.to_string_lossy()),
        xml(path),
        xml(&roots.codex.to_string_lossy()),
        xml(&roots.claude.to_string_lossy()),
        xml(&roots.grok.to_string_lossy())
    )
}

fn installation_roots(home: &Path) -> crate::capture::Roots {
    if runtime_env::home().is_ok_and(|actual| actual == home) {
        crate::capture::Roots::from_home(home)
    } else {
        crate::capture::Roots {
            claude: home.join(".claude"),
            codex: home.join(".codex"),
            grok: home.join(".grok"),
        }
    }
}

/// The file an edit should write. A symlink is followed to its target, so
/// configuration kept in a dotfiles checkout is edited in place and the link
/// itself is never replaced.
fn edit_target(path: PathBuf) -> Result<PathBuf> {
    validate_path(&path)?;
    if !path
        .symlink_metadata()
        .is_ok_and(|meta| meta.file_type().is_symlink())
    {
        return Ok(path);
    }
    let target = path.canonicalize().map_err(|error| {
        invalid(format!(
            "{} is a symlink that cannot be followed: {error}",
            path.display()
        ))
    })?;
    if !target.is_file() {
        return Err(invalid(format!(
            "{} links to something that is not a regular file",
            path.display()
        )));
    }
    validate_path(&target)?;
    Ok(target)
}

fn make_edit(path: PathBuf, after: Vec<u8>, kind: Kind, executable: bool) -> Result<Edit> {
    let path = edit_target(path)?;
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().ok().map(|m| m.permissions().mode())
    };
    #[cfg(not(unix))]
    let mode = None;
    Ok(Edit {
        before: optional_limited(
            &path,
            if executable {
                MAX_EXECUTABLE
            } else {
                MAX_BINARY
            },
        )?,
        path,
        after: Some(after),
        kind,
        executable,
        mode,
    })
}

fn validate_path(path: &Path) -> Result<()> {
    if !path.is_absolute()
        || path
            .to_str()
            .is_none_or(|s| s.chars().any(char::is_control))
    {
        return Err(invalid(
            "installation paths must be absolute UTF-8 paths without control characters",
        ));
    }
    Ok(())
}

fn plan(edits: &[Edit]) -> Vec<Planned> {
    edits
        .iter()
        .map(|edit| Planned {
            path: edit.path.clone(),
            change: match (&edit.before, &edit.after) {
                (None, Some(_)) => Change::Create,
                (Some(_), None) => Change::Delete,
                (before, after) if before == after => Change::Unchanged,
                _ => Change::Modify,
            },
        })
        .collect()
}

/// Plans every edit, validates the whole plan, then applies it as one journaled
/// transaction. With `dry_run` nothing is written and the plan is returned.
pub fn setup(options: &Options) -> Result<Vec<Planned>> {
    if options.launch && !cfg!(target_os = "macos") {
        return Err(invalid("native installation supports macOS"));
    }
    for path in [&options.home, &options.state, &options.source] {
        validate_path(path)?;
    }
    let home = &options.home;
    let state = &options.state;
    let location = distribution::installation_binary(&options.source, home)?;
    let binary = location.path;
    let manifest_path = state.join("install.json");
    let _lock = if options.dry_run {
        None
    } else {
        Some(files::Lock::acquire(&state.join("install.lock"))?)
    };
    if !options.dry_run && state.join("setup-pending.json").is_file() {
        recover_unlocked(state, home)?;
    }
    let previous = optional(&manifest_path)?
        .map(|bytes| serde_json::from_slice::<Manifest>(&bytes))
        .transpose()?;
    if previous.as_ref().is_some_and(|m| m.home != *home) {
        return Err(invalid("installation manifest belongs to another home"));
    }
    let owned_now = |path: &Path, current: &[u8]| {
        previous.as_ref().is_some_and(|m| {
            m.files.iter().any(|f| {
                f.path == path
                    && matches!(&f.kind, Kind::Owned { digest: hash } if hash == &digest(current))
            })
        })
    };
    let mut edits = Vec::new();
    // A file Graveyard writes whole. It is replaced only while it is still the
    // file a previous setup wrote.
    let own = |path: PathBuf, after: Vec<u8>, executable: bool| -> Result<Edit> {
        let limit = if executable {
            MAX_EXECUTABLE
        } else {
            MAX_BINARY
        };
        if let Some(current) = optional_limited(&path, limit)?
            && !owned_now(&path, &current)
            && path != options.source
        {
            return Err(invalid(format!(
                "refusing to overwrite an unowned or changed file: {}",
                path.display()
            )));
        }
        let hash = digest(&after);
        make_edit(path, after, Kind::Owned { digest: hash }, executable)
    };
    if location.distribution == Distribution::Standalone {
        edits.push(own(
            binary.clone(),
            files::read(&options.source, MAX_EXECUTABLE)?,
            true,
        )?);
    }
    let agents = agent_roots(home);
    let hook_command = |agent: &str| hook_command(&binary, state, agent);
    for (agent, root) in &agents {
        validate_path(root)?;
        let path = match *agent {
            "claude" => root.join("settings.json"),
            "codex" => root.join("hooks.json"),
            "agy" => root.join("config/hooks.json"),
            _ => continue,
        };
        let path = edit_target(path)?;
        let mut content = text(&path)?;
        let command = hook_command(agent);
        // A hook command from an earlier install can differ, for example after
        // the executable moved. Take the old one out before adding the new one.
        // The same command stays where it is.
        for file in previous.iter().flat_map(|m| &m.files) {
            if file.path == path
                && let Kind::Hook {
                    agent: old_agent,
                    command: old_command,
                } = &file.kind
                && (old_agent != agent || old_command != &command)
            {
                content = merge_hook(&content, old_agent, old_command, true)?;
            }
        }
        let after = merge_hook(&content, agent, &command, false)?;
        edits.push(make_edit(
            path,
            after.into_bytes(),
            Kind::Hook {
                agent: (*agent).into(),
                command,
            },
            false,
        )?);
    }
    if let Some((_, opencode_root)) = agents.iter().find(|(agent, _)| *agent == "opencode") {
        validate_path(opencode_root)?;
        let plugin = state.join("integrations/opencode.mjs");
        edits.push(own(
            plugin.clone(),
            crate::bridges::source("opencode", &binary, state)?,
            false,
        )?);
        let tui_config = edit_target(if opencode_root.join("tui.jsonc").is_file() {
            opencode_root.join("tui.jsonc")
        } else {
            opencode_root.join("tui.json")
        })?;
        let specifier = crate::bridges::file_url(&plugin)?;
        let mut input = text(&tui_config)?;
        for file in previous.iter().flat_map(|m| &m.files) {
            if file.path == tui_config
                && let Kind::Plugin {
                    specifier: previous_specifier,
                } = &file.kind
                && previous_specifier != &specifier
            {
                input = crate::bridges::merge_plugin(&input, previous_specifier, true)?;
            }
        }
        let after = crate::bridges::merge_plugin(&input, &specifier, false)?;
        edits.push(make_edit(
            tui_config,
            after.into_bytes(),
            Kind::Plugin { specifier },
            false,
        )?);
    }
    let path = std::env::var_os("PATH")
        .map(|p| {
            std::env::split_paths(&p)
                .filter(|p| p.is_absolute() && p != &state.join("shims"))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let path = std::env::join_paths(path)?.to_string_lossy().into_owned();
    let plist = home.join(format!("Library/LaunchAgents/{LABEL}.plist"));
    let plist_bytes = launch_agent(&binary, state, home, &path).into_bytes();
    let plist_hash = digest(&plist_bytes);
    if let Some(current) = optional(&plist)?
        && !owned_now(&plist, &current)
    {
        return Err(invalid(
            "LaunchAgent file was changed or belongs to another installation",
        ));
    }
    edits.push(make_edit(
        plist.clone(),
        plist_bytes,
        Kind::Owned { digest: plist_hash },
        false,
    )?);
    let manifest = Manifest {
        generation: generation()?,
        home: home.clone(),
        binary: binary.clone(),
        distribution: location.distribution,
        codex_binary: None,
        files: edits
            .iter()
            .map(|e| InstalledFile {
                path: e.path.clone(),
                kind: e.kind.clone(),
                created: e.before.is_none()
                    || previous
                        .as_ref()
                        .is_some_and(|m| m.files.iter().any(|f| f.path == e.path && f.created)),
            })
            .collect(),
        version: VERSION.to_owned(),
        agents: agents
            .iter()
            .map(|(agent, _)| (*agent).to_owned())
            .collect(),
    };
    if let Some(previous) = &previous {
        // Whatever an older version installed and this one no longer does, such
        // as shell startup blocks and the Codex shim, is taken out here.
        append_retired_integrations(&mut edits, previous)?;
    }
    let planned = plan(&edits);
    if options.dry_run {
        return Ok(planned);
    }
    apply_transaction(state, home, &edits, &manifest)?;
    if options.launch {
        start_watcher(&plist)?;
    }
    Ok(planned)
}

fn generation() -> Result<String> {
    Ok(format!(
        "{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    ))
}

fn launchd_domain() -> String {
    format!("gui/{}", current_uid())
}

/// Reloads the watcher job. launchd can still be tearing the old job down when
/// the new one is submitted, so the submit is retried briefly.
fn start_watcher(plist: &Path) -> Result<()> {
    let domain = launchd_domain();
    let _ = process::output(
        "/bin/launchctl",
        &["bootout", &format!("{domain}/{LABEL}")],
        Duration::from_secs(10),
    );
    let mut last = None;
    for attempt in 0..4 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(400));
        }
        match process::output(
            "/bin/launchctl",
            &["bootstrap", &domain, &plist.to_string_lossy()],
            Duration::from_secs(15),
        ) {
            Ok(_) => return Ok(()),
            Err(error) => last = Some(error),
        }
    }
    Err(invalid(format!(
        "setup finished, but the background watcher did not start: {}. It will be started again the next time you run graveyard.",
        last.map(|error| error.to_string()).unwrap_or_default()
    )))
}

/// Starts the watcher job if setup ran but the watcher is not running, for
/// example after a failed bootstrap. Returns whether it had to be started.
pub fn ensure_watcher(home: &Path, state: &Path, alive: bool) -> Result<bool> {
    if alive || !cfg!(target_os = "macos") || !state.join("install.json").is_file() {
        return Ok(false);
    }
    let plist = home.join(format!("Library/LaunchAgents/{LABEL}.plist"));
    if !plist.is_file() {
        return Ok(false);
    }
    let domain = launchd_domain();
    let loaded = process::output(
        "/bin/launchctl",
        &["print", &format!("{domain}/{LABEL}")],
        Duration::from_secs(10),
    )
    .is_ok();
    if loaded {
        process::output(
            "/bin/launchctl",
            &["kickstart", &format!("{domain}/{LABEL}")],
            Duration::from_secs(10),
        )?;
    } else {
        process::output(
            "/bin/launchctl",
            &["bootstrap", &domain, &plist.to_string_lossy()],
            Duration::from_secs(15),
        )?;
    }
    Ok(true)
}

fn append_retired_integrations(edits: &mut Vec<Edit>, previous: &Manifest) -> Result<()> {
    for file in &previous.files {
        if edits.iter().any(|e| e.path == file.path) {
            continue;
        }
        let Some(current) = optional_limited(&file.path, MAX_EXECUTABLE)? else {
            continue;
        };
        let after = match &file.kind {
            Kind::Owned { digest: expected } => {
                if digest(&current) != *expected {
                    continue;
                }
                None
            }
            Kind::Block => Some(marked(&String::from_utf8(current.clone())?, None)?.into_bytes()),
            Kind::Plugin { specifier } => Some(
                crate::bridges::merge_plugin(
                    &String::from_utf8(current.clone())?,
                    specifier,
                    true,
                )?
                .into_bytes(),
            ),
            Kind::Hook { agent, command } => Some(
                merge_hook(&String::from_utf8(current.clone())?, agent, command, true)?
                    .into_bytes(),
            ),
        };
        let mut edit = make_edit(file.path.clone(), Vec::new(), file.kind.clone(), false)?;
        edit.before = Some(current);
        edit.after = after;
        edits.push(edit);
    }
    Ok(())
}

/// The watcher may replace itself after Homebrew changes the stable opt link.
pub fn homebrew_upgrade(state: &Path, current: &Path) -> Result<Option<PathBuf>> {
    let Some(bytes) = optional(&state.join("install.json"))? else {
        return Ok(None);
    };
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    if manifest.distribution != Distribution::Homebrew {
        return Ok(None);
    }
    let next = manifest.binary.canonicalize()?;
    let location = distribution::installation_binary(&next, &manifest.home)?;
    if location.distribution != Distribution::Homebrew || location.path != manifest.binary {
        return Err(invalid(
            "saved Homebrew path no longer identifies a managed executable",
        ));
    }
    let current = current
        .canonicalize()
        .unwrap_or_else(|_| current.to_owned());
    Ok((next != current).then_some(location.path))
}

fn apply_transaction(state: &Path, home: &Path, edits: &[Edit], manifest: &Manifest) -> Result<()> {
    for edit in edits {
        if optional_limited(&edit.path, MAX_EXECUTABLE)? != edit.before {
            return Err(invalid("configuration changed during setup; rerun setup"));
        }
    }
    let backup = state.join("setup-backup").join(generation()?);
    files::private_dir(&backup)?;
    let mut journal = Journal {
        manifest_digest: digest(&serde_json::to_vec_pretty(manifest)?),
        home: home.into(),
        entries: Vec::new(),
    };
    for (index, edit) in edits.iter().enumerate() {
        let original = if let Some(bytes) = &edit.before {
            let path = backup.join(index.to_string());
            files::atomic_write(&path, bytes)?;
            Some(path)
        } else {
            None
        };
        journal.entries.push(JournalEntry {
            path: edit.path.clone(),
            backup: original,
            after_digest: edit.after.as_deref().map(digest),
            mode: edit.mode,
        });
    }
    files::atomic_write(
        &state.join("setup-pending.json"),
        &serde_json::to_vec_pretty(&journal)?,
    )?;
    let apply = (|| -> Result<()> {
        for edit in edits {
            if optional_limited(&edit.path, MAX_EXECUTABLE)? != edit.before {
                return Err(invalid("configuration changed while setup was applying"));
            }
            if edit.before != edit.after {
                if let Some(after) = &edit.after {
                    files::atomic_write(&edit.path, after)?;
                } else {
                    fs::remove_file(&edit.path)?;
                }
            }
            #[cfg(unix)]
            if edit.executable && edit.after.is_some() {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&edit.path, fs::Permissions::from_mode(0o755))?;
            }
        }
        files::atomic_write(
            &state.join("install.json"),
            &serde_json::to_vec_pretty(manifest)?,
        )?;
        Ok(())
    })();
    if let Err(error) = apply {
        let recovery = recover_unlocked(state, home);
        if let Err(recovery) = recovery {
            return Err(invalid(format!(
                "setup failed: {error}; rollback needs attention: {recovery}"
            )));
        }
        return Err(error);
    }
    fs::remove_file(state.join("setup-pending.json"))?;
    // The manifest is committed, so the copies of the old files are no longer
    // needed. Earlier versions left one generation behind per run; sweep those too.
    let _ = fs::remove_dir_all(state.join("setup-backup"));
    Ok(())
}

pub fn recover(state: &Path, home: &Path) -> Result<()> {
    let _lock = files::Lock::acquire(&state.join("install.lock"))?;
    recover_unlocked(state, home)
}

fn recover_unlocked(state: &Path, home: &Path) -> Result<()> {
    let pending = state.join("setup-pending.json");
    let journal: Journal = serde_json::from_slice(&files::read(&pending, files::MAX_JSON)?)?;
    if journal.home != home {
        return Err(invalid("setup journal belongs to another home"));
    }
    if optional(&state.join("install.json"))?
        .is_some_and(|bytes| digest(&bytes) == journal.manifest_digest)
    {
        fs::remove_file(pending)?;
        return Ok(());
    }
    for entry in &journal.entries {
        validate_path(&entry.path)?;
        if let Some(backup) = &entry.backup {
            validate_path(backup)?;
            if !backup.starts_with(state.join("setup-backup"))
                || backup
                    .components()
                    .any(|part| matches!(part, std::path::Component::ParentDir))
            {
                return Err(invalid("invalid backup path"));
            }
        }
    }
    for entry in journal.entries.iter().rev() {
        if optional_limited(&entry.path, MAX_EXECUTABLE)?
            .as_deref()
            .map(digest)
            != entry.after_digest
        {
            continue;
        }
        if let Some(backup) = &entry.backup {
            if !backup.starts_with(state.join("setup-backup")) {
                return Err(invalid("invalid backup path"));
            }
            files::atomic_write(&entry.path, &files::read(backup, MAX_EXECUTABLE)?)?;
            #[cfg(unix)]
            if let Some(mode) = entry.mode {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&entry.path, fs::Permissions::from_mode(mode))?;
            }
        } else {
            fs::remove_file(&entry.path)?;
        }
    }
    fs::remove_file(pending)?;
    let _ = fs::remove_dir_all(state.join("setup-backup"));
    Ok(())
}

#[cfg(unix)]
fn current_uid() -> u32 {
    // SAFETY: geteuid has no arguments or side effects.
    unsafe { libc::geteuid() }
}
#[cfg(not(unix))]
fn current_uid() -> u32 {
    0
}

/// Removes what setup installed and leaves anything the person changed.
/// Saved sessions stay. Every edit is validated before the first one is applied.
pub fn uninstall(state: &Path, launch: bool) -> Result<Vec<PathBuf>> {
    let _lock = files::Lock::acquire(&state.join("install.lock"))?;
    let path = state.join("install.json");
    let pending = state.join("setup-pending.json");
    if pending.is_file()
        && let Some(home) = optional(&path)?
            .and_then(|bytes| serde_json::from_slice::<Manifest>(&bytes).ok())
            .map(|manifest| manifest.home)
            .or_else(|| runtime_env::home().ok())
    {
        // Finish or undo an interrupted setup first, so nothing half-applied is left.
        recover_unlocked(state, &home)?;
    }
    let Some(bytes) = optional(&path)? else {
        return Ok(Vec::new());
    };
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    let mut edits = Vec::<(PathBuf, Option<Vec<u8>>)>::new();
    for file in &manifest.files {
        let Some(current) = optional_limited(&file.path, MAX_EXECUTABLE)? else {
            continue;
        };
        let remainder = match &file.kind {
            Kind::Owned { digest: expected } => {
                if digest(&current) == *expected {
                    edits.push((file.path.clone(), None));
                }
                continue;
            }
            Kind::Block => marked(&String::from_utf8(current.clone())?, None)?,
            Kind::Plugin { specifier } => {
                crate::bridges::merge_plugin(&String::from_utf8(current.clone())?, specifier, true)?
            }
            Kind::Hook { agent, command } => {
                merge_hook(&String::from_utf8(current.clone())?, agent, command, true)?
            }
        };
        if remainder.as_bytes() == current.as_slice() {
            continue;
        }
        // A file setup created, and that holds nothing else, is removed instead of left as a stub.
        if file.created && removable_remainder(remainder.as_bytes()) {
            edits.push((file.path.clone(), None));
        } else {
            edits.push((file.path.clone(), Some(remainder.into_bytes())));
        }
    }
    if launch && cfg!(target_os = "macos") {
        let _ = process::output(
            "/bin/launchctl",
            &["bootout", &format!("{}/{LABEL}", launchd_domain())],
            Duration::from_secs(10),
        );
    }
    let mut changed = Vec::new();
    for (path, bytes) in edits {
        match bytes {
            Some(bytes) => files::atomic_write(&edit_target(path.clone())?, &bytes)?,
            None => fs::remove_file(&path)?,
        }
        changed.push(path);
    }
    fs::remove_file(state.join("install.json"))?;
    let _ = fs::remove_dir_all(state.join("setup-backup"));
    Ok(changed)
}

/// True when what is left of a configuration file setup created is nothing, an
/// empty object, or the empty plugin list setup itself added.
fn removable_remainder(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    let compact: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
    compact.is_empty() || compact == "{}" || compact == "{\"plugin\":[]}"
}
