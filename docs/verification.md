# Verification

What has been checked, and what has not. Evidence was collected on
December 1, 2026, on Apple Silicon macOS with Ghostty installed.

## Automated checks

Run them with:

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
node --test tests/bridges.mjs
```

- 199 Rust tests and 2 Node tests pass on macOS. They also pass when run from
  inside a Graveyard coordinator: every test clears the ambient `GRAVEYARD_*`
  variables and uses a temporary state directory.
- The release executable is about 2.8 MiB, under the 10 MiB budget CI enforces
  on each platform. It links only `libSystem` and `libiconv`.
- Process-level tests are macOS only, because process inspection has a macOS
  implementation only. The rest also pass on Linux: the CI steps were run in a
  Linux container with the CI toolchain (format, Clippy, tests, the bridge
  tests, and a release build).

## What the tests exercise for real

These run real processes in a temporary state directory, with no terminal
application involved:

- **Session host.** `graveyard pty-host` is started, daemonizes, and reports
  ready. A failed start returns the reason. Stopping a session stops its
  processes, verified by pid and birth time, and removes its socket and record.
- **Viewport.** `graveyard attach` relays a 300 KB paste to a raw-mode program
  and receives the echo byte for byte. A viewport that attaches late receives
  the terminal modes and the replay. A viewport follows its record to another
  session, and exits when told to close.
- **Capture.** A stand-in agent, built by the test and named `claude`, calls
  the real `graveyard hook` command the way a lifecycle hook does. The
  conversation it reports is saved under the session key its host set.
- **Turn state.** The stand-in sends `UserPromptSubmit` and `Notification`
  events, and the sidebar's model reports working and waiting accordingly.
- **Resume.** The host and agent are killed without warning. The watcher pass
  leaves the row resumable. A resume starts a new host under the same key; the
  stand-in is started with `--resume <the saved ID>` and the coordinator
  wiring; the row returns to active when it reports that ID. A second resume
  attempt is refused while the first is under way.
- **Refusals.** A resumed agent that reports another conversation is marked for
  attention and the saved ID is kept. A missing directory fails the resume. An
  agent that exited, and a session that ended by itself, are retired and not
  resumed.
- **Retry.** While the mismatched agent is still running, a retry is refused
  and a later watcher pass does not replace the saved ID. Once it has exited,
  a retry stops the leftover shell and resumes the saved conversation under a
  new host.
- **Agents named after their version.** The stand-in is installed as
  `versions/9.9.9` behind a `claude` launcher, so its process is named
  `9.9.9`. It is captured, and it is still recognised, with its later hooks
  accepted, after the launcher is pointed at a newer version.
- **Nested agents.** A one-shot run and an interactive run started inside a
  coordinator fire a session start and a stop under the coordinator's key, with
  another conversation ID. The saved conversation and the turn state do not
  change.
- **Stopping.** A child that ignores the hangup is ended when its session is
  stopped. A session that is over is forgotten on the next watcher pass.
- **Launch directory.** An agent that reports another working directory is
  still saved, and resumed, in the directory it was started in.
- **Generated commands.** Coordinator launch commands are run through `/bin/sh`
  against stand-in agents, with a directory containing quotes and a command
  substitution. The stand-ins receive the exact directory and arguments. For
  all five agents, the arguments a coordinator is started with read back as an
  interactive session, and a resume built from them starts it the same way.

## Pure logic

- Lifecycle: one exclusive claim under eight concurrent launchers; a launcher
  cannot fail another's claim; a stale observer cannot demote or retire a newer
  row; a retired process cannot be revived by a late observation; an unreadable
  row does not hide the others; old retired rows are purged.
- Watcher decision: a vanished host is never retired; an agent that exited
  under a live host is; a claim is given time, then marked for attention.
- Subagents: the agent, model and effort of each are read from the status
  record acpee 0.2.1 writes, where either of the last two can be null. The
  agent ends each subagent row, the model and effort show for the selected
  coordinator only, and a narrow pane drops the agent first.
- Sidebar state: every action names its session by key; closing needs `y`;
  pasted text is never run as keys; selection follows the session across
  refreshes; the demo never produces an effect.
- Renderer: at 32 columns no row exceeds the pane, the help, the confirmation
  and the new-coordinator form are not cut, and double-width text cannot push a
  row past the edge.
- Input: sequences split across reads, a lone escape, bracketed paste, and
  split UTF-8.
- Effects, against a recording terminal: a launch builds the grid beside the
  sidebar's own pane; the grid replaces only panes Graveyard created; nothing
  is arranged while the sidebar's pane is unknown; a full grid displaces the
  last slot; closing retires, stops and forgets; a terminal failure is reported
  and leaves sessions alone.
- Installer: dry run writes nothing; setup is idempotent byte for byte; hook
  edits keep order and formatting; an upgrade that adds an event appends it and
  moves nothing a person wrote; a value it cannot read blocks an install but
  not a removal; symlinked configuration is edited through
  the link; shell startup files are never touched; an upgrade removes blocks
  older versions wrote; agents that are not installed are skipped; uninstall
  removes only files setup created; interrupted setup rolls back; no backup
  copies are left behind.
- Storage: concurrent writers in threads and processes; a writer killed
  mid-transaction; a corrupt database and a future schema are left intact.

## Checked by hand

- The four AppleScript sources compile against Ghostty's scripting dictionary
  (`osacompile`). They were not run.
- The sidebar was driven in a private pty at 33 columns. With two spinners
  animating it writes about 1.4 KB a second and uses about 0.1% of one core.
- `pgrep -x ghostty` run from inside Ghostty finds nothing, because `pgrep`
  skips its own ancestors. The code no longer uses it.

## Not verified

These need a person at a real Ghostty window. None of them was run:

- Building, rearranging and closing the grid through Ghostty's AppleScript
  interface, including the sidebar width after a rebuild.
- That Ghostty shows the notification Graveyard asks for when a coordinator
  starts waiting.
- A real agent of each kind as a coordinator: launch, hook capture, resume
  after a reboot, and the acpee wiring. The tests use a stand-in for Claude
  Code only.
- Claude Code's `Stop` and `Notification` hooks firing as the tests assume.
- The first-run setup prompt, the LaunchAgent under launchd, and macOS
  Automation permission being granted, denied or revoked.
- Installing acpee through Homebrew from the sidebar.
- Upgrading an installation made by an earlier version on a real account.

`examples/launch_agent_e2e.rs` starts the watcher under a temporary launchd
job. It is opt-in and was not run for this document.
