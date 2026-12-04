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

- 260 Rust tests and 2 Node tests pass on macOS. Four more run against the
  real acpee and are ignored by default; see "Run against acpee". They also pass when run from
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
  record acpee 0.2.1 writes, where either of the last two can be null. Every
  subagent row has its mark, its role at the right of its name, what it is
  doing, and what it runs with. A frame is the same text wherever the
  selection is. A narrow pane drops the role, and the agent before the model.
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

## Run against Ghostty

These were run on Ghostty 1.4.0, in a scratch tab, touching only panes the run
itself created.

- **Every script.** Building 2×2, 3×3 and 4×4 grids, rebuilding with the old
  panes closed, title, focus, close and resize, each with pane IDs in the lower
  case Graveyard passes them in. This is the run that found panes could not
  open: Ghostty resolves a pane reference by the exact text of its ID.
- **The whole flow.** The real sidebar with a throwaway home and state
  directory and a stand-in agent, driven with real keys: start a coordinator and
  see its pane open beside the sidebar, start a second, cycle the grid through
  every size, hide, show, close both, quit. Nothing was left running.
- **The sidebar's width.** 34 columns after every one of those steps. Before
  the fix it was 57 columns in most layouts and 27 in single-row ones.
- **The placement map.** Enter opens it and changes nothing. Moving and
  pressing Enter trades two panes, and trades them back. A hidden coordinator
  placed through the map takes the free pane.
- **Timing.** From key to pane ready: about 1.5 s for a launch and 1 to 1.6 s
  for a change of grid size. Listing Ghostty's panes was most of the earlier
  2 to 4 s; it now asks only for each pane's ID and tty.

## Run against acpee

`cargo test --test real_acpee -- --ignored --test-threads=1` starts real
subagents under the installed acpee, in a temporary repository and state
directory, and runs Graveyard's own teardown code on them. The subagents are
real acpee workers with real worktrees; the harness each one runs is a
stand-in that answers the protocol and does no work. Run with acpee 0.3.0:

- The close question's numbers come out right: three builders and a reviewer
  that works in one builder's worktree are three worktrees, one of them with
  uncommitted work. acpee's own total counts that worktree twice.
- After the teardown no acpee process is left, the worktrees are gone, the
  repository lists no stale worktree, and the one branch with a commit is
  still there. A second teardown finds nothing to do.
- A worktree a subagent moved to another branch is kept by acpee. Graveyard
  reports it, with acpee's reason, and does not delete the directory.
- A daemon started by acpee 0.2.1, and by 0.2.3, cannot tear down. It is
  stopped by its recorded pid and the state it left is then torn down by
  0.3.0. This path is macOS only, like the rest of process inspection.

The tests of the report parser use four reports acpee 0.3.0 printed in those
runs, kept in `tests/data/acpee`.

The same was run through the real sidebar in a scratch Ghostty tab, with a
stand-in coordinator that starts the subagents through `acpee stdio`: `x`
showed `its 4 subagents go with it` and, within a second, `1 has uncommitted
work`; `y` closed the session, removed the worktrees and the directory, and
said `1 branch kept`. With a worktree acpee keeps, the session closed, the
message gave acpee's reason, and the directory stayed with that worktree in it.

## Handing a coordinator over

What the tests run, with real session hosts and a stand-in agent that reports
through the real hook command under the name of each agent, in that agent's
own spelling:

- A session goes round every agent that can hold it: Claude Code, agy, Grok,
  Codex, and back to agy, which reopens its own conversation. Each is started
  on its first prompt the way it takes one, and each one's prompts and answers
  are recorded under its own conversation.

- A session goes to Codex and back. Each time the outgoing agent and its host
  are gone, the incoming agent runs under a new host with the same key, and a
  stand-in daemon started in its own process group by the first agent, as
  acpee starts its own, is still the same process.
- The incoming agent starts on the note as its last argument, through two
  layers of shell quoting and a path with a space and an apostrophe in it. An
  agent new to the session starts a new conversation; one that held it reopens
  its own by exact ID. Neither the prompt nor the conversation is kept as a
  launch option.
- The note for a returning agent holds only what happened after it left, and
  leaves out Graveyard's own first prompt and the reply to it.
- Only the session's own agent writes to the record of prompts and answers.
  An agent started inside the coordinator does not.
- An incoming agent that reports another conversation than the one it holds
  is refused. The row keeps the outgoing agent and conversation, and a retry
  resumes those.
- A hand-over that cannot happen stops nothing: to the same agent, to one that
  cannot take a session, from a session that is not running, and when the
  recorded daemon is some other process, which is not signalled.
- A viewport client stays attached through the hand-over and shows the
  incoming agent. One that was promised a new host that never comes leaves.

Each of four guards was removed in turn to see its test fail: sparing the
daemon, checking the successor's identity, checking who reports a turn, and
the viewport waiting for the new host.

Against the real acpee 0.4.1 (`tests/real_acpee.rs`, the fourth ignored test):
a coordinator whose stand-in agent keeps a real `acpee stdio` connection, with
three real builders and a reviewer, is handed over under a real session host.
The daemon is the same process afterwards, by pid and birth time. acpee
reports the same four subagents. The incoming agent's own connection is
handed all four by `await_events`, and the note names them with their roles.
Closing the session afterwards stops the daemon through acpee.

Through the real sidebar in a scratch Ghostty window, with the same stand-ins
and the real acpee: `a` then `y` handed a Claude session to Codex and back.
The row changed agent, the same daemon ran throughout, the subagents were not
restarted, and the window had the same panes before and after each hand-over.
`x` then `y` stopped the daemon and every subagent and deleted the directory.

The first of those runs started the real Codex by mistake, because the scratch
shell put Homebrew's directory ahead of the stand-ins. Codex was not signed in
under the throwaway home and never reported. The session stayed on Claude's
saved conversation, which is what a hand-over to an agent that does not come
up is meant to do. The script now refuses to run unless both agents resolve to
the stand-ins.

Through the same scratch window, later, with all four stand-ins: Claude to
agy, to Grok, to Codex, and back to Claude, choosing the agent in the question
with the keys. The daemon and the four subagent processes were the same ones
at every step, the panes did not change, and each incoming agent's own acpee
connection was handed the four subagents.

Checked against the real agents, outside Graveyard, with one-word prompts:

- Claude Code 2.1.334, Codex 0.172.0, agy 1.5.21 and Grok 2.0.5 each resume a
  conversation by ID with a first prompt, in the same conversation. agy takes
  the prompt as the value of `--prompt-interactive`; the others as the last
  argument.
- Claude Code's hooks carry the prompt and the final answer under the names
  Graveyard reads. Codex's are read from its own hook schema at that version.
- agy's hooks, loaded from a scratch workspace, carry the conversation, the
  prompt and the path of its transcript, and the transcript's last model row
  is the answer. The payloads and the transcript are kept in `tests/data/agy`
  and the tests read them.
- Grok's hooks, loaded from a private Grok home with the sign-in linked as a
  coordinator's is, fire in a headless and in an interactive session, carry
  the prompt and the final answer, and report one more stop at session end.
  Those payloads are kept in `tests/data/grok`. In an interactive session
  Grok asks whether to trust the folder first, and reports nothing before the
  answer.

## Checked by hand

- The sidebar was also driven in a private pty at 33 columns. With two spinners
  animating it writes about 1.4 KB a second and uses about 0.1% of one core.
- `pgrep -x ghostty` run from inside Ghostty finds nothing, because `pgrep`
  skips its own ancestors. The code no longer uses it.

## Seen on a real coordinator

Observed on the owner's machine, with Claude Code as the coordinator and six
Codex builders under acpee 0.2.2:

- The coordinator's conversation was captured through its hooks, and its turn
  state was recorded as working while it was mid-turn.
- The acpee wiring worked: the coordinator listed profiles, spawned builders in
  worktrees, dispatched prompts, awaited events and answered a builder's
  question.
- Each builder's agent, model and effort came through. What each was doing did
  not: acpee writes one flat record per subagent, and the sidebar looked for the
  tool in a nested object. Fixed, with a test that uses the record as it was
  printed.
- Upgrading acpee from 0.2.1 to 0.2.2 while the coordinator ran broke nothing.
- Later, under acpee 0.4.1, a builder and its reviewer on one task were named
  alike but for the first letter, were both idle, and ran the same model. The
  two rows read as one subagent listed twice. Rows now carry the role and a
  status mark, and the 0.1.8 build drew that coordinator's five builders, and
  real acpee builders and a reviewer in a scratch Ghostty window, with both.

## Found after an upgrade

The owner upgraded Graveyard and acpee with Homebrew while that coordinator
ran. Homebrew deleted the versions the session host and the acpee daemon were
started from, and macOS then reported no program path for either process.
Graveyard treated a process without a readable path as one it could not read:

- Every hook of that coordinator gave up at the session host. `status` showed
  `Capture skipped: No such file or directory`, and the turn state stopped
  changing at the minute of the upgrade.
- Stopping the acpee daemon by its recorded pid took the daemon for one that
  had exited. Closing the coordinator would have left it running.
- While Homebrew swapped acpee, one status read failed and the subagent rows
  disappeared until the next one.
- `acpee status` was 406 KB by then, most of it the reports of 83 finished
  tasks. The reader stopped at 1 MiB.

The tests reproduce the first two with a program that is started and then
deleted: reading it failed with that same error before the fix. One test runs
a whole session whose host was started from a copy of the program, deletes the
copy, and checks that a later hook is recorded and the session can be closed.
The checks in "Run against acpee" were repeated with acpee 0.4.0.

## Sidebar scrolling in 0.2.3

The release binary ran in demo mode in an isolated 34-column, 12-row
pseudoterminal. At the bottom, both horizontal wheel reports kept the same
body lines in view. A downward and an upward report sent together moved the
list up two lines. The test supplied terminal events directly. A physical
trackpad gesture in Ghostty still needs a hands-on check.

The UI tests also exercise arriving and disappearing subagents, changing
footer height, pane resizes, and paging through a single coordinator's
workers while keeping actions targeted to the selected coordinator.

## Not verified

None of these was run:

- A hand-over between real agents, through Graveyard, from the first prompt
  to the incoming agent acting on its note. Each piece was checked against
  each of the four real agents by itself; the whole was run with stand-in
  agents.
- That agy and Grok show `◆` after a real turn in a coordinator. The events
  that decide it were seen from the real agents; the sidebar was not.
- That Codex runs the `Stop` hook once it is approved, and sends the final
  answer in it. Loading an unapproved hook for a test needs Codex's own flag
  for bypassing that approval, which was not used.
- How a real agent reads a long note, and whether a returning agent re-reads
  the files the note tells it changed.
- Resume after a crash or a reboot with a real agent, and coordinators other
  than Claude Code.
- Closing a coordinator whose subagents run real agents and hold worktrees of
  many gigabytes: how long acpee takes to remove them, and how the sidebar
  reads meanwhile.
- The watcher tearing down a coordinator whose agent exited by itself. It
  calls the same code as the sidebar, but under launchd it was not run.
- That the sidebar shows a coordinator as waiting when Claude Code stops for a
  permission prompt or ends its turn.
- That Ghostty shows the notification Graveyard asks for when a coordinator
  starts waiting.
- First-time setup on a real account, the LaunchAgent starting under launchd,
  and macOS Automation permission being denied or revoked.
- Installing acpee through Homebrew from the sidebar.

`examples/launch_agent_e2e.rs` starts the watcher under a temporary launchd
job. It is opt-in and was not run for this document.
