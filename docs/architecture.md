# Architecture

Graveyard has one job: reconnect an exact agent conversation to its original
native Ghostty terminal when a new shell is ready.

## Terminal and process identity

Ghostty 1.4 serializes its macOS `SurfaceView` UUID when saving native window
state. The AppleScript terminal `id` exposes that UUID. Graveyard stores it as
the terminal key and lets Ghostty own windows, tabs, splits, and layout recovery.

`GHOSTTY_SURFACE_ID` is a separate core identifier: a u64 formatted as hex.
It identifies the environment as Ghostty, but is never used as the persistent
terminal UUID. The owning agent's controlling TTY joins a hook to the native
terminal inventory; the hook subprocess itself can be detached and have no TTY.
An ambiguous join is rejected.

Process identities combine PID and OS process birth time, not PID alone. Reads
are checked against the owner again after resolving conversation metadata.
Directories, titles, transcript modification times, and selected tabs are never
conversation identity.

Ghostty source references checked at v1.4.0:

- [AppleScript API](https://ghostty.org/docs/features/applescript)
- [Native terminal ID](https://github.com/ghostty-org/ghostty/blob/v1.4.0/macos/Sources/Features/AppleScript/ScriptTerminal.swift)
- [UUID serialization](https://github.com/ghostty-org/ghostty/blob/v1.4.0/macos/Sources/Ghostty/Surface%20View/SurfaceView_AppKit.swift)

## Boundaries

| Module | Responsibility |
| --- | --- |
| `sessions` | Validated conversation model, exact resume commands, SQLite schema |
| `lifecycle` | Captures, restore claims, acknowledgement, retirement, retry |
| `enroll` | Terminals whose agent Graveyard launched. Hooks and the watcher only adopt these |
| `agents` | Agent-specific interactive modes and replayable argument policy |
| `capture` | Owned-process registries, hooks, and incremental log adapters |
| `bridges` | Embedded agent-runtime bridges, configuration roots, comment-preserving TUI config edits |
| `native` | macOS PID/birth identity, ancestry, and argv inspection for agent-like processes |
| `catalog` | Watcher-published tty index, fleet snapshot, and per-terminal ready markers |
| `macos` | Live Ghostty inventory for the watcher, plus AppleScript focus/split/title effects |
| `applescript` | Native Ghostty AppleScript automation templates for focus, title overrides, and split/tab creation |
| `app` | Capture watcher, shell identity, shell readiness, and agent launch orchestration |
| `acpee` | External `acpee` binary, 0.1.1 or newer: locate it, install or upgrade when needed, own one state directory per coordinator, read status JSON, and stop that daemon |
| `runtime` | Stored terminal-child tasks, turn waiting, pty viewports, and the `graveyard delegate` pipeline |
| `runtime::launch` | Turns an acpee endpoint into harness argv and coordinator files. The older terminal-child path still injects `graveyard mcp` |
| `runtime::mcp` | Built-in stdio JSON-RPC 2.0 MCP server (`graveyard_delegate`, `graveyard_ask`, `graveyard_reply`, `graveyard_wait`, `graveyard_tasks`) |
| `ui` | Sidebar TUI, background refresh, and native Ghostty effect execution. Board and Fleet renderers stay compiled |
| `ui::snapshot` | Fleet snapshot assembly, live process/tool classification, and zero-subprocess `.git/HEAD` inspection |
| `ui::demo` | Offline sample fleet and Parent ⇄ Child task data for `graveyard --demo` |
| `ui::canvas` | 2D truecolor cell buffer, synchronized ANSI renderer, and mouse hit-testing regions |
| `ui::input` | ANSI CSI/SS3 keyboard sequence and SGR mouse event parser |
| `ui::state` | Pure UI state machine, Sidebar tree grouping, and modal/view interaction handlers |
| `ui::render` | Board, Fleet, Sidebar, and Inspector view rendering onto `Canvas` |
| `ui::modals` | Spawn, title, session menu, and help rendering onto `Canvas` |
| `distribution` | Executable ownership and stable Homebrew path detection |
| `install` | Configuration planning, ownership, journaled setup, rollback, uninstall |
| `files` | Bounded reads, atomic configuration writes, exclusive helper locks |
| `process` | Subprocess deadlines, bounded nonblocking output, owned-child cleanup |
| `main` | CLI parsing and presentation |

The conversation model, storage, lifecycle, and parsing policies build on Linux.
Native restoration currently has a macOS adapter only. There is no tmux layer,
terminal-input injection, transcript copy, embedded interpreter, or network service.

The live screen is the sidebar. `n` launches one Ghostty coordinator in the
directory Graveyard was started from and injects the `acpee` MCP into that
session only. The synthetic enroll UUID is the coordinator key and the
directory name under `coordinators/`. Graveyard shells out to the `acpee`
executable. It does not compile acpee in, and it does not speak to the daemon
over HTTP. `acpee status` does not start a daemon. A missing binary or a
missing coordinator directory yields no worker rows.

Subagents are ACP processes owned by that coordinator's daemon. They are not
fleet items, they are not grid cells, and they have no pane to type into.
Questions and permission prompts stay in the coordinator terminal. The grid
(`1×1`, `1×2`, `2×1`, `2×2`, `3×3`) places coordinators only. Closing a
coordinator closes its pane and signals the recorded daemon pid only when
`ps` shows both `acpee` and that coordinator directory. A mismatch leaves the
process running, explains why, and keeps the coordinator directory.

## Capture contracts

| Agent | Evidence |
| --- | --- |
| Claude Code | Lifecycle hooks; per-PID session registry with startup timestamp |
| Codex | Lifecycle hooks bound through a dedicated `--no-daemon` TUI; unambiguous process-owned rollout metadata as fallback |
| agy | Lifecycle hooks; current conversation in its process-owned log |
| Grok Build | Active-session registry matching both PID and exact process birth time |
| OpenCode | TUI plugin reading the selected route and matching session metadata |

The watcher is the only steady-state Ghostty query. It samples every two seconds,
publishes a tty catalog, and wakes within about 200ms when the fleet UI requests
a rescan. Open-file discovery is cached for fifteen seconds per process
generation. One process table is built per pass and published with the catalog, including the rare prompt refresh that fills a missing catalog.
The fleet UI reads that process tree only while collecting a snapshot. A snapshot
built without a state directory does not list processes. When Ghostty is not
running, inventory is an offline fault and the watcher clears the catalog.
Argument vectors are read only
for processes whose command looks like an agent, Node, Bun, or graveyard. agy
logs are read incrementally; partial lines, truncation, and rotation are handled
explicitly. An empty selection is distinct from missing evidence, so an old hook
cannot revive a cleared conversation.

Only supported launch options are persisted. Prompts, one-shot commands,
previous resume targets, and arbitrary configuration arguments are not replayed.
Process environment values are not collected.

Codex's shared server can own several conversations without exposing their TUI
association. Setup therefore installs a PATH shim for interactive Codex inside
Ghostty. It adds `--no-daemon` and, when the shell has not already exported one,
the catalog row for the current tty. It preserves normal aliases, models, and
permission flags. Sessions started before this integration can remain unresolved;
the fallback never guesses by directory.

OpenCode emits selection changes through a bounded child process with JSON on
stdin, never through a shell. The bridge's claimed PID must match the
interactive process found through OS ancestry. Only supported launch options
and the executable path reach storage.

Each UI observation includes a monotonic timestamp. SQLite serializes it with
capture or selection clearing, rejecting late callbacks from the same process.
The watcher reads these bindings for diagnostics and never recaptures stale UI
snapshots. Compare-and-update diagnostics cannot overwrite a fresh bridge
acknowledgement. Empty/unpersisted selection enters attention while preserving
the old identity. Shutdown events alone do not retire sessions.

OpenCode uses `opencode --session <id>` in the selected session's directory.
`sessions.session_file` remains in schema v3 and is never written. `validate()`
rejects any row that still has one.

Graveyard records a terminal only when it launches that agent, from the fleet
or a delegate. The mark is a file under the state directory, not a schema
change. Hooks still report the conversation ID for those launches. A hook,
watcher pass, or prompt for any other terminal is skipped, and saved rows for
those terminals stay on disk without being restored or shown. The fleet lists
that same set. The Graveyard pane stays in the snapshot so docking and the grid
can find this window, and it is not shown as a session.

Running `graveyard` with no command opens the fleet. The first launch installs
capture. When Ghostty is not running, Graveyard starts it in the background so
saved windows return, and each restored shell resumes the enrolled agent.
Changing the grid, or hiding a pane, closes that viewport only. The agent
process keeps running. Right-click it to add it to a numbered screen of the
open grid. Close session is the action that stops it. A click in the sidebar
selects a session. The wheel scrolls the list.

Native agent hooks use best-effort capture. Failures are visible in `status`
rather than agent prompt errors; managed hook commands also use `--quiet` to
contain malformed-input failures. `hook --strict` is available for diagnosis.
No successful exit code is treated as a restore acknowledgement without the
actual captured binding.

## Durable lifecycle

```mermaid
stateDiagram-v2
    [*] --> active: Exact capture
    active --> retired: Original shell returns to prompt
    active --> claim: New shell claims saved terminal
    claim --> active: Exact conversation observed
    claim --> attention: Interrupted, mismatched, or failed attempt
    active --> attention: Identity becomes unavailable
    attention --> retry: Explicit retry
    retry --> claim: Matching shell reaches prompt
    active --> retired: Deliberately closed terminal
```

Claims are committed before launch using an immediate SQLite transaction.
Repeated readiness from the same shell cannot launch twice. An interrupted
claim observed by another shell requires explicit retry. A mismatched
conversation cannot overwrite the saved identity. Successful acknowledgement
clears the old claim, allowing later conversation switches.

Recovery runs from a generated zsh `precmd` hook or bash `PROMPT_COMMAND` only
when that terminal has a ready marker. The prompt resolves its Ghostty UUID once
from the published catalog and does not send Apple Events. A catalog miss with
an active, claimed, or retrying session may inventory once, with a short timeout.
An idle prompt spawns nothing. The direct parent must be the owning shell. A live
saved owner or still-running original shell prevents launch. No keystrokes are
delivered to terminal apps. The fleet UI reads the same catalog and the published process tree, and asks the
watcher to rescan; it does not walk Ghostty itself.

A successful process exit alone is insufficient acknowledgement. A lifecycle
hook or fresh registry observation must confirm the exact conversation first.
Failed attempts preserve their IDs and enter `attention`, avoiding sign-in loops.
A delayed capture of an already-retired process cannot revive it.

Missing terminals are retired only after two observations in the same Ghostty
process generation. A helper restart or a new Ghostty process resets that
comparison, preserving recovery data across application shutdown.

## Persistence and installation

SQLite uses WAL, full synchronization, bounded busy waits, and transactions.
Schema v1/v2 recordings remain readable; a write upgrades transactionally to v3,
adding agent-specific string IDs, an unused `session_file` column, and ordered UI
observations. Existing UUID identities are preserved.
Unknown newer schemas are refused before modification. State is local and its
new directory is private to the account.

Setup plans and validates every edit before application. It merges hooks, comment-preserving OpenCode plugin entries, and
managed configuration blocks, refuses unrelated executable ownership, and
records SHA-256 fingerprints. A write-ahead setup journal and private backups
allow recovery after interrupted application. The installed manifest is the
commit marker; a leftover committed journal is not rolled back. Rollback
preserves concurrent user changes and restores original file modes.

A nonblocking file lock admits one watcher and one installer per state directory.
Atomic writes use exclusive temporary files, synchronization, and rename.
Uninstall removes owned integrations, preserves modified files, and keeps
conversation state. Standalone CLI upgrades can be applied by rerunning setup.

Homebrew setup references the stable `opt/graveyard/bin/graveyard` link and never
copies or claims ownership of the Cellar executable. Standalone-to-Homebrew
migration removes old owned hooks and unchanged copies in the same journaled
transaction; modified user files survive. Deletions have rollback backups too.
The watcher checks for a changed Homebrew target between capture passes and
executes the new version. Its lock descriptor is close-on-exec so the replacement
can acquire the watcher lock. Uninstall leaves package removal to Homebrew.

## Extension rules

Add an adapter only when its conversation identity is tied to an owned process
or authenticated lifecycle event. Add fixtures for selection changes and stale
metadata. Keep OS effects outside the lifecycle policy. Avoid introducing a
plugin framework or background daemon protocol until a second real integration
requires one.

The foundation favors explicit responsibilities and small testable policies.
It does not claim a perfect architecture or exhaustive proof against failures
in Ghostty, agent versions, authentication, or the operating system. See
[verification](verification.md) for the evidence and remaining release checks.
