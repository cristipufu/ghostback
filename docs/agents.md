# Agent compatibility

A coordinator is a normal interactive session of one of these agents. Sign-in
and conversation storage stay with each CLI.

| Agent | How its conversation is captured | Resumed with | Reports waiting |
| --- | --- | --- | --- |
| Claude Code | Lifecycle hooks and its process registry | `claude --resume <uuid>` | Yes |
| Codex | Lifecycle hooks, under its own server | `codex resume <uuid>` | No |
| agy | Lifecycle hooks and its process-owned log | `agy --conversation <uuid>` | No |
| Grok | Its registry, by pid and process birth time | `grok --resume <uuid>` | No |
| OpenCode | A TUI plugin that reads the selected session | `opencode --session <id>` | No |

"Reports waiting" means the agent's hooks mark both the start and the end of a
turn. Graveyard installs `SessionStart`, `UserPromptSubmit`, `Stop`,
`Notification` and `PostToolUse` hooks for Claude Code. A finished tool is how
it knows a permission you granted is behind the agent. For the other agents it
knows a turn began at most, so it shows a running tool or nothing, and never
shows them as waiting.

Only the coordinator's own agent process is listened to. A one-shot run
(`claude -p`), or an agent started inside the coordinator, fires the same hooks
under the same session; those are ignored, so they cannot replace the saved
conversation or make the coordinator look idle.

## What a coordinator is started with

The acpee MCP is passed to that one session. Nothing in your global agent
configuration is edited to start a coordinator.

| Agent | How the session gets acpee |
| --- | --- |
| Claude Code | `--mcp-config` with a per-coordinator file, `--allowedTools mcp__acpee__*` |
| Codex | `-c mcp_servers.acpee.*` overrides, and `--no-daemon` |
| agy | `--add-dir` with a per-coordinator workspace that holds the plugin |
| OpenCode | `OPENCODE_CONFIG_CONTENT` for that process |
| Grok | A private `GROK_HOME` built from your config, with your sign-in linked in |

Codex runs with `--no-daemon` so its hooks run under the session that owns the
conversation. A Codex you start yourself inside a coordinator's leftover shell
uses the shared server and may not be captured.

Grok reads MCP servers from its home, so each Grok coordinator gets a private
one. It is rebuilt from `~/.grok/config.toml` whenever the coordinator starts or
resumes. A `[mcp_servers.acpee]` table of your own in that file takes
precedence over the coordinator's.

## What is replayed on resume

A resume passes the coordinator's wiring again, then the launch options that
are safe to repeat: model, effort, agent, permission mode, added directories,
and each agent's sandbox and approval flags. Prompts, one-shot commands,
earlier resume targets and system prompts are never replayed.

## OpenCode

The integration follows the TUI plugin API of `opencode-ai` 1.19.5. Setup adds
one local plugin entry to `tui.json`, or `tui.jsonc` when present, and keeps
your comments, settings and other plugins. Restart OpenCode after setup.

The plugin reports the session selected in the TUI. The home screen clears the
selection. It does nothing in a session Graveyard did not launch, and it backs
off after a failed report instead of retrying every second.

Only the local interactive TUI is supported. `attach`, `run`, `serve`, `acp`,
`--mini`, `--pure`, and sessions with plugins disabled are not coordinators.

## Upgrading

After upgrading, run `graveyard` once; it refreshes its hooks and watcher.
Restart OpenCode to load an updated plugin. Running agents keep running.
