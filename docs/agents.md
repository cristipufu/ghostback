# Agent compatibility

Graveyard restores conversations in native Ghostty 1.4+ terminals on macOS with
zsh or bash. Agent authentication and conversation storage remain with each CLI.

| Agent | Capture | Exact recovery target |
| --- | --- | --- |
| Claude Code | Lifecycle hooks and process registry | `claude --resume <uuid>` |
| Codex | Dedicated interactive server and lifecycle hooks | `codex resume <uuid>` |
| Antigravity (`agy`) | Lifecycle hooks and process-owned log | `agy --conversation <uuid>` |
| Grok Build | Registry with PID and process birth time | `grok --resume <uuid>` |
| OpenCode | TUI plugin reading its selected session route | `opencode --session <id>` |

## OpenCode

The integration is verified with `opencode-ai` **1.19.5** and its TUI plugin API.
Setup adds one local file-URL plugin entry to `~/.config/opencode/tui.json`, or
`tui.jsonc` when present. It respects `XDG_CONFIG_HOME` and an absolute
`OPENCODE_CONFIG_DIR`. Existing comments, settings, and plugins survive setup
and uninstall. The bridge itself is owned under Graveyard's state directory.
Restart OpenCode after setup.

The plugin reads the selected session from the TUI route and uses that session's
own directory. Activity in another session on the backend cannot select it.
The home screen clears the recoverable selection. Loading states and unrelated
plugin routes do not manufacture a conversation ID.

This release supports the normal **local interactive TUI**. Remote `attach`,
headless `run`/`serve`/ACP, the `--mini` interface, `--pure`, and disabled TUI
plugins are outside this integration. Remote server addresses or passwords are
not stored. An existing project can disable a global plugin; check `graveyard
status` after launching with custom configuration.

Supported options include model, agent, and `--auto`. Resume/continue/fork
selectors are replaced by the captured session's exact ID. Prompt arguments
are never replayed.

The adapter follows the versioned [TUI plugin API](https://github.com/anomalyco/opencode/blob/v1.19.5/packages/plugin/src/tui.ts)
and [TUI config loader](https://github.com/anomalyco/opencode/blob/v1.19.5/packages/opencode/src/config/tui.ts).

## Upgrading an existing installation

Rebuild the release binary, then run `graveyard setup`.

Open a new Ghostty shell and restart OpenCode, then check `graveyard status`.
OpenCode needs its bridge loaded before it can be captured. Setup is
idempotent and refuses to overwrite modified or unowned bridge files. Schema v3
keeps previous conversations; older Graveyard binaries refuse the newer schema
rather than modifying it.
