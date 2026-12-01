# Using Graveyard

## Open the app

```sh
cargo build --release --locked
./target/release/graveyard
```

A coordinator needs acpee 0.1.1 or newer. Graveyard installs it, or upgrades an older copy, when you start a coordinator. An already compatible acpee is left alone.

`graveyard` is the app. The first launch installs capture for this account and opens the sidebar. Later launches open the sidebar directly. If Ghostty is not running, Graveyard starts it in the background so its saved windows can come back. Each restored shell resumes the agent Graveyard launched in that terminal. The sidebar lists only those sessions. Agents and shells you opened yourself stay out of it.

`graveyard --dock` pins the sidebar on the left of the current tab. `graveyard --demo` previews a sample sidebar and does not change Ghostty. `graveyard setup` is still there when you want to refresh or inspect the installation.

Setup installs a per-account login helper, shell prompt integration, lifecycle
hooks, and Ghostty's native window-restoration setting. Homebrew installations
use the stable `opt/graveyard/bin/graveyard` path. A standalone
source or archive installation copies its executable to `~/.local/bin/graveyard`.
Recovery data is stored in `~/Library/Application Support/Graveyard`. The database
file is `sessions.sqlite3`.
It merges existing configuration and records its own changes for uninstall.
Open a new Ghostty tab to load the shell integration.

Allow macOS Automation access to Ghostty when requested. Codex can also require
one-time trust for its new hook. Run `graveyard status` to confirm capture.
Existing Codex sessions using a shared server may require one fresh launch.

No Python, uv, Node runtime, tmux, account, or remote service is
needed to run a built executable. Source builds require Rust and a C compiler
for bundled SQLite. The published acpee bottle is Apple Silicon on macOS 26.
Homebrew builds acpee from source on other supported Macs and Linux.

## Everyday use

The fleet lists the agents Graveyard launched. Open, split, reorder, and close those panes from the fleet. Start an agent with `n`
in `graveyard`, or with `graveyard delegate`. Graveyard records that
conversation's exact ID, terminal, directory, process identity, and supported
launch options. An agent you start yourself stays out of the fleet.
Several conversations in one repository remain distinct.

The background helper reads process-owned metadata for terminals Graveyard
launched. Agent lifecycle hooks still supply the conversation ID for those
launches, and they ignore every other session. Codex runs through a small
PATH shim inside Ghostty to keep its server attributable to one terminal.
Custom functions that bypass PATH should be checked with `status`.

Exiting an agent returns to the original shell and retires that binding. Closing
a terminal retires its binding after the watcher confirms its disappearance.
A laptop waking from sleep retains live agents; they are not relaunched.

## Sidebar and coordinators

Run `graveyard` (or `graveyard --dock` to split a 260 px sidebar on the left
of the active Ghostty tab). The sidebar is the screen. It lists each
coordinator Graveyard launched and, nested under it, the subagents that
coordinator spawned through acpee.

The toolbar shows `1×1`, `1×2`, `2×1`, `2×2`, and `3×3`. Those cells are
coordinator panes. Choosing a smaller grid closes the extra viewports and
leaves those coordinators running. They stay in the list with a hidden badge.
Click a coordinator to select it. A click does not open a split. Right-click a
coordinator to add it to screen 1 through N of the grid that is open: one
screen for `1×1`, two for `1×2` or `2×1`, four for `2×2`, and nine for `3×3`.
The menu also hides it or closes it, and it stays open until you pick an
action, press Esc, or click outside it. Drag a coordinator onto another to
swap those panes. The touchpad and mouse wheel scroll the list. Keyboard `j`
and `k` move the selection. Hide keeps the coordinator working. Close stops
its pane and asks that coordinator's acpee daemon to stop, so its workers are
reaped. If the recorded pid is not that daemon, the pane still closes, the
reason is shown, and the saved coordinator directory stays.

A subagent row shows its profile, role, status, current tool, and a waiting
badge. It has no screen. Right-click tells you to answer it in the coordinator
terminal. Questions and permission prompts stay there.

- **New coordinator**: Press `n`. Graveyard opens one real harness pane in the
  directory where `graveyard` was launched. `e` edits that path and `[` / `]`
  picks another open terminal's directory. The pane is a coordinator: Graveyard
  injects the acpee MCP for a private state directory and does not inject
  `graveyard_delegate`. The coordinator starts subagents with acpee. Those
  subagents are headless ACP processes, not Ghostty panes.
- **acpee**: Coordinators need `acpee` 0.1.1 or newer. Graveyard installs or
  upgrades it when a coordinator is launched, and uses a compatible binary
  unchanged. Each coordinator has its own daemon. Status is read from
  `acpee status`, which does not start a daemon.
- **Terminal children**: `graveyard delegate`, `ask`, `reply`, `wait`, and
  `tasks` still exist for an enrolled terminal child. That path is not what
  `n` launches.

## Reopening Ghostty

1. Ghostty restores its native windows, tabs, splits, and directories.
2. Each shell loads its prompt integration.
3. Graveyard matches that shell's TTY to a saved native terminal UUID.
4. A new, idle shell atomically claims its saved conversation.
5. The agent starts with its exact resume ID and supported options.
6. A lifecycle hook or fresh owned-process observation confirms the conversation.

The normal flow needs no per-tab `/resume`, conversation picker, or restore
button. Graveyard never pastes commands into your terminals. Recovery reloads
conversation history; it does not checkpoint running tools, preserve network
connections through reboot, or automatically resubmit interrupted prompts.

## Resolving a failure

Run `graveyard status`. It shows the phase, agent, conversation ID, terminal
UUID, directory, and reason for an unresolved binding. `graveyard doctor` reports
tool paths, Ghostty version, installation state, and whether the recorded helper
process is still alive.

Restore a missing directory or agent executable, resolve sign-in, or repair the
reported configuration. Then run:

```sh
graveyard retry
# Or: graveyard retry --terminal <native-terminal-uuid>
```

Press Enter in each affected terminal. Retry is armed for the next shell prompt;
it does not interrupt a running program. Retired sessions are not rearmed by a
blanket retry. An interrupted claim needs this explicit step rather than an
unbounded automatic retry loop.

A missing or ambiguous conversation identity is retained as a diagnostic. A newer
conversation is never substituted. If an executable moved, rerun setup and check
its path; launch the agent manually once if its old binding still points at a
removed executable.

## Configuration and removal

Setup supports zsh and bash, `ZDOTDIR` within the account home, Ghostty's normal
macOS/XDG config locations, and `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `GROK_HOME`, and `OPENCODE_CONFIG_DIR`.
OpenCode honors
`XDG_CONFIG_HOME`; existing JSONC comments and other plugins are preserved.
See [agent compatibility](agents.md) for bridge requirements and excluded modes.
Use absolute configuration-root paths. Fish, remote SSH hosts, and native Linux
recovery are outside this release's support scope.

`graveyard uninstall` removes managed shell blocks, hooks, login integration,
and unchanged owned executable files. It keeps recovery state and modified or
unowned files. Open a new
shell afterward to discard functions already loaded into existing shell processes.

For an upgrade, rebuild this tree and run `graveyard setup`.
Restart OpenCode to load an updated bridge.
Existing agents continue running.

## Release acceptance scenario

Use a disposable account or VM for destructive qualification:

1. Start eight mixed-agent conversations, including several of one agent in the
   same repository, plus an ordinary shell and a split terminal.
2. Switch a conversation inside each agent; confirm `status` changes its exact ID.
3. Exit one agent deliberately, close one tab, and reorder the others.
4. Quit/reopen Ghostty, then repeat with an actual macOS restart and sleep/wake.
5. Compare every restored terminal UUID and conversation ID. Require zero
   duplicate launches and no unintended resurrection.
6. Repeat with delayed shell startup, a missing worktree, a moved CLI, expired
   authentication, Automation denial, and a helper crash during recovery.
7. Repair failed cases and retry. Successful terminals must not launch again.
8. Install/uninstall over existing hooks and shell customizations, then verify
   the packaged, signed build under a clean login environment.

The automated native fixture uses its own Ghostty window, generated shell
integration, and fake agents. It verifies command launch and acknowledgement
without sending input to existing user terminals. It does not replace the
real reboot and authenticated-agent release matrix.
