# Agent compatibility

A coordinator is a normal interactive session of one of these agents. Sign-in
and conversation storage stay with each CLI.

| Agent | How its conversation is captured | Resumed with | Reports waiting |
| --- | --- | --- | --- |
| Claude Code | Lifecycle hooks and its process registry | `claude --resume <uuid>` | Yes |
| Codex | Lifecycle hooks, under its own server | `codex resume <uuid>` | Yes, once seen |
| agy | Lifecycle hooks and its process-owned log | `agy --conversation <uuid>` | Yes, once seen |
| Grok | Its registry, by pid and process birth time, and lifecycle hooks | `grok --resume <uuid>` | Yes, once seen |
| OpenCode | A TUI plugin that reads the selected session | `opencode --session <id>` | No |

"Reports waiting" means the agent's hooks mark both the start and the end of a
turn. The hooks Graveyard uses for each:

| Agent | Hooks | Where |
| --- | --- | --- |
| Claude Code | `SessionStart`, `UserPromptSubmit`, `Stop`, `Notification`, `PostToolUse` | `~/.claude/settings.json` |
| Codex | `SessionStart`, `UserPromptSubmit`, `Stop` | `~/.codex/hooks.json` |
| agy | `SessionStart`, `PreInvocation`, `Stop` | One named entry in `~/.gemini/config/hooks.json` |
| Grok | `SessionStart`, `UserPromptSubmit`, `Stop`, `StopCancelled` | A file in the coordinator's own Grok home. Your Grok configuration is not edited |

For Claude Code, a finished tool is how Graveyard knows a permission you
granted is behind the agent.

"Once seen" means the agent is believed about its turns only after it has
reported the end of one, because the hook that reports it may not run yet.
Codex asks you to approve each hook the first time it sees it. Grok runs hooks
only in a folder you told it to trust. An agy that was running when you
upgraded Graveyard does not have the `Stop` hook until it is restarted. A turn
with a start and no end would read as working for ever, so until then these
agents show a running tool or nothing. A request for permission in the middle
of a Codex or agy turn is not reported, so it shows as working.

Grok also runs the hooks it finds in Claude Code's settings. Graveyard's
Claude hook firing in a Grok coordinator is another agent's hook: it records
nothing and is not a failure.

For OpenCode Graveyard knows which session is selected and nothing about its
turns, so it shows a running tool or nothing, and never shows it as waiting.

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

## Handing over

A coordinator can be handed between Claude Code, Codex, agy and Grok. Each
reports what was asked and what was answered, and each takes a first prompt
together with a resume:

| Agent | Prompt | Final answer | Started on a first prompt with |
| --- | --- | --- | --- |
| Claude Code | `prompt`, in `UserPromptSubmit` | `last_assistant_message`, in `Stop` | `claude --resume <uuid> "<prompt>"` |
| Codex | `prompt`, in `UserPromptSubmit` | `last_assistant_message`, in `Stop` | `codex resume <uuid> "<prompt>"` |
| agy | `lastUserInput`, in the first `PreInvocation` of a turn | The last model row of the transcript its `Stop` names | `agy --conversation <uuid> --prompt-interactive "<prompt>"` |
| Grok | `prompt`, in `UserPromptSubmit` | `last_assistant_message`, in the `Stop` whose `reason` is `end_turn` | `grok --resume <uuid> "<prompt>"` |

agy does not put its answer in a hook. Its `Stop` names the transcript of the
conversation, and the answer is read from the end of that file. Grok reports
one more `Stop` when the session itself ends; that one is not a turn.

OpenCode takes a first prompt too, but its bridge reports which session is
selected, not what was said in it, so it is neither end of a hand-over.

## What is replayed on resume

A resume passes the coordinator's wiring again, then the launch options that
are safe to repeat: model, effort, agent, permission mode, added directories,
and each agent's sandbox and approval flags. Prompts, one-shot commands,
earlier resume targets and system prompts are never replayed. That includes the
first prompt of an agent a session was handed to.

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
