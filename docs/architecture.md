# Architecture

Graveyard runs coding agents as coordinators inside its own detachable
sessions, shows them in a Ghostty sidebar, and resumes the exact conversation
of any coordinator whose processes did not survive.

## Identity

A coordinator is named by a **session key**: a random version 4 UUID created
when it is launched. The key names its session host, its saved conversation,
and its private directory. It never changes, and nothing else identifies a
coordinator.

- The session host sets `GRAVEYARD_TERMINAL_KEY` and `GRAVEYARD_HOST_KEY` for
  the agent it starts. A lifecycle hook is trusted only when its key is one
  Graveyard launched, the hook process descends from that host, and the agent
  it runs under is the session's own: an interactive run with no other agent
  between it and the host. A copied variable is not an identity, and a
  one-shot run or a subagent inside a coordinator does not speak for it.
- An agent's process is often named after its version or its runtime. It is
  recognised by the name it was started under, read from its arguments, so an
  older version that is still running after an update is still recognised.
- A process is named by its pid together with its birth time. Every signal
  Graveyard sends goes to a process checked that way first, so a reused pid is
  never signalled.
- A process is read even when its program file is gone. An upgrade deletes the
  version a running session was started from, and macOS then has no path for
  that process. Its pid, birth time, name and arguments still identify it, and
  its path is given as the one it was started from. Taking such a process for
  unreadable made hooks give up at the session host, and taking it for gone
  left an acpee daemon running.
- A conversation is the exact ID the agent reports. It is never inferred from a
  directory, a title, a transcript's modification time, or which pane is
  focused.

Ghostty's `GHOSTTY_SURFACE_ID` is a transient core identifier and is used only
to tell that the sidebar runs inside Ghostty. Panes are addressed by the
AppleScript terminal `id`, which Ghostty exposes for its `SurfaceView` UUID.

## Modules

| Module | Responsibility |
| --- | --- |
| `sessions` | Agent names, conversation ID validation, the SQLite store |
| `lifecycle` | Phases, guarded transitions, the exclusive resume claim and the successor it can name |
| `agents` | Which launch options are replayed on resume, and which runs are interactive |
| `capture` | Reading a conversation from an agent's own registry, log, or rollout |
| `activity` | The turn state an agent's hooks report: working, waiting, blocked |
| `reported` | What an agent's hook says was asked and answered, in each agent's own spelling |
| `handoff` | What ties one session's agents together: the record of prompts and answers, the conversation each agent holds, and the note an incoming agent reads |
| `hook` | Applying one lifecycle hook payload |
| `watch` | The capture watcher and its decision rule for sessions that ended |
| `enroll` | The set of session keys Graveyard launched |
| `native` | Process identity, the process table, verified signalling |
| `runtime::pty` | Session hosts, viewport clients, and their registry |
| `runtime::launch` | A coordinator's private directory and its launch command |
| `runtime::resume` | Starting a new host for a saved coordinator |
| `runtime::handover` | Handing a running coordinator to another agent, with its subagents |
| `acpee` | Finding the external `acpee` binary, reading its status, asking it to tear down what it made |
| `terminal` | The `Terminals` trait and its Ghostty implementation |
| `ui` | The sidebar: state machine, renderer, input parser, effects |
| `install` | Journaled setup, rollback, and uninstall |
| `files`, `process` | Bounded reads, atomic and cache writes, bounded subprocesses |
| `main` | Argument parsing and printing |

Policy modules (`sessions`, `lifecycle`, `agents`, `activity`, `watch::judge`,
`handoff::note`, `ui::state`, `ui::model::classify`) are pure. They take facts and return
decisions, and they are tested without a process or a terminal.

Nothing outside `terminal` names a terminal application. The sidebar reaches
the terminal through six operations: list panes, focus one, close one, title
one, build a grid beside the sidebar, and move a pane's edge. Tests substitute
a recording implementation.

Listing panes returns each pane's ID and tty and nothing else: the IDs in one
request, then each tty asked of that exact ID, so a pane that opens or closes
in between cannot pair an ID with another pane's tty.

A pane ID taken from outside is only ever compared with the IDs the terminal
reports. Ghostty resolves a reference by the exact text of the ID, in its own
letter case, so every script finds the pane first and then uses the ID Ghostty
gave. The sidebar's width is not assumed either: after a grid is built the
sidebar measures its own pane and moves the edge until it is 34 columns.

## Sessions

`graveyard pty-host` is a daemon that owns one pty and the agent running on it.
A pane shows a session by running `graveyard attach`, a viewport client. The
sidebar points a viewport at another session, or closes it, by rewriting a
small record and signalling the client. The agent is not involved in any of
that.

- The host forks its daemon before it opens any database or starts any thread.
  The launcher waits for the daemon to report ready over a pipe and exits, so
  nothing is left to reap and a failed start returns the daemon's own error.
- Output is queued per viewport and input is queued toward the pty. The host
  stops reading a source while its sink is full. A viewport that falls more
  than 4 MiB behind is redrawn from the replay buffer. No byte is dropped.
- The host keeps the last 128 KiB of output and the private terminal modes the
  program set (alternate screen, mouse reporting, bracketed paste, cursor). A
  viewport that attaches later gets the modes, then the replay.
- Sockets live in a directory under the per-user temporary root that only this
  account can enter. Each host has its own socket name, and refreshes the
  socket's times so the system's temporary-file cleanup leaves it alone.
- Stopping a session stops everything it started. Each process is named by pid
  and birth time while the tree is intact, hung up, and ended after a short
  wait if it ignored that.
- The session's command gets the pty as its three standard streams and no
  other descriptor.
- A host that sees its session end by itself records that. A host that is
  killed, or lost in a reboot, leaves no such record. This is how an exit is
  told apart from a crash.
- A session is stopped in one of two ways, and the caller says which. Stopped
  for good, its viewports are told to leave their panes and everything it
  started ends. Stopped for replacement, to make room for a new host under the
  same key, its viewports wait in their panes for that host, and one process is
  spared with everything under it. A viewport waits only while a replacement
  is announced, and the announcement lapses by itself.

## Capture

Each agent reports its own conversation. Graveyard reads what the agent wrote
and nothing more.

| Agent | Evidence |
| --- | --- |
| Claude Code | Lifecycle hooks; the per-process session registry |
| Codex | Lifecycle hooks under a dedicated `--no-daemon` server; the rollout the process holds open |
| agy | Lifecycle hooks; the conversation in its process-owned log |
| Grok | Its active-session registry, matched by pid and process birth time |
| OpenCode | A TUI plugin that reports the selected session route |

The watcher is a LaunchAgent. Each pass it lists processes in-process through
libproc, finds the agent under each session host, and records the conversation
that agent owns. It writes only when something changed, and it never talks to
Ghostty. With no coordinators it does nothing but sleep.

Hooks are installed once per account, so they fire for every session of those
agents. A hook from a session Graveyard did not launch returns before it opens
the database or inspects a process.

Only supported launch options are saved for a resume. Prompts, one-shot
commands, earlier resume targets and the coordinator's own wiring are never
replayed, and process environments are never read.

## Lifecycle

```mermaid
stateDiagram-v2
    [*] --> active: exact conversation observed
    active --> retired: agent exited, or closed by a person
    active --> claim: host gone and no exit recorded
    retry --> claim: resume started
    claim --> active: agent confirms the same conversation
    active --> claim: a person hands it to another agent
    claim --> active: that agent reports its conversation
    claim --> attention: mismatch, early exit, or timeout
    active --> attention: agent dropped its conversation
    attention --> retry: a person asks
```

Every transition is one guarded statement or one immediate transaction. A
caller states the phase and owning process it observed, and the write applies
only while the row still matches. A slow observer cannot undo a newer fact.

- **Claim.** Resuming moves the row to `claim` in a single conditional update,
  so two launchers cannot both start it.
- **Retry.** Only a failed row can be armed again, and only when no agent is
  running in its session. A resume under way is never restarted.
- **Acknowledgement.** The row returns to `active` only when the resumed agent
  reports the same conversation ID. Starting the command is not acknowledgement.
- **Mismatch.** A different ID moves the row to `attention` and keeps the saved
  one.
- **Hand-over.** A claim can name a successor: another agent, and the
  conversation that agent holds in this session if it holds one. The claim and
  the successor are written in one transaction. The row keeps the outgoing
  conversation until the successor reports, and takes the successor's then, in
  the transaction that reads the claim. Any other report is a mismatch. The
  next claim on the row, of either kind, forgets the successor, so a hand-over
  that failed cannot be completed later by accident. A successor that is
  running is waited for longer than a resumed agent, fifteen minutes, because
  an agent new to a folder asks the person a question before it reports.
- **A vanished host is never retired.** That is what a crash and a reboot look
  like, and those are the sessions to resume. A row is retired when the agent
  exited under a live host, when the host recorded the session's own end, or
  when a person closed it.
- **Failure is not fatal to a pass.** One session's unreadable registry is
  recorded for that session and the watcher moves on.
- **A session that is over is forgotten.** Once a retired session has no host
  left, the watcher has acpee tear down its subagents, removes its private
  directory and stops watching it. The saved row stays until it ages out.
- **Whoever made a thing removes it.** acpee makes the subagents, their
  worktrees and their branches, so `acpee teardown` removes them. Graveyard
  deletes a coordinator's directory only after acpee reports that nothing of
  its own is left there, and keeps it otherwise. The sidebar and the watcher
  both do this; `teardown.lock` in that directory lets one of them at a time.
- **The launch directory is the saved directory.** An agent reports wherever
  its tools moved to; the conversation is filed under where it was started.

## Hand-over

A coordinator is one thread of work that Claude Code, Codex, agy and Grok can
hold in turn. Each keeps its own conversation. What ties them together is kept as
files in the coordinator's private directory, by the `handoff` module, which
knows nothing about processes or panes:

| File | Holds |
| --- | --- |
| `thread.jsonl` | Each prompt and each final answer, as the agent's hooks reported them |
| `seats.json` | The conversation each agent holds, its launch options, and how far through the thread and the repository it had seen when it left |
| `handoff/NNN-to-<agent>.md` | The note written for each incoming agent |

`runtime::handover` puts a hand-over together, in an order that loses nothing
if any step fails:

1. Find acpee's daemon for this coordinator. If the recorded process cannot be
   told to be that daemon, stop here.
2. Write the note and save the outgoing agent's seat, while that agent still
   runs.
3. Stop the session for replacement, sparing the daemon. The subagents are
   children of the daemon, and the daemon is a child of the agent's own acpee
   connection, so an ordinary stop would end the whole team.
4. Claim the row with the successor, and start the incoming agent under a new
   host with the same key and the same acpee wiring.

The status sample used for the note supplies both the worker rows and the optional
`await_events` cursor. The incoming agent discovers the tools of the connected
daemon through MCP. It reads open work and linked reports from acpee. Graveyard
stores the cursor in the note and keeps the worker list bounded. If the read failed
or the daemon has no board, the hand-over can still proceed.

Only the session's own agent writes to the thread. A hook from a one-shot run
or from an agent started inside the coordinator is refused before anything is
recorded, by the same check that keeps it from changing the turn state. So is
a hook that belongs to another agent's configuration: Grok also runs the hooks
it finds in Claude Code's settings.

The agents spell what they report differently, and `reported` is the one
module that knows how. agy does not put its answer in a hook. Its `Stop` names
the transcript of its conversation, and the answer is the last model row of
that file. The path is used only when it is a regular `.jsonl` file under a
directory named after the conversation the same payload names, and only the
end of the file is read.

Grok's hooks are a file in the coordinator's private Grok home, written each
time the coordinator is started or resumed. Nothing of the person's own Grok
configuration is edited.

The note is the only place the session's words go. The incoming agent's first
prompt is one fixed sentence and the note's path, so no conversation text is on
a command line. In the note, everything quoted from the person, the other
agent, git and acpee sits below a line that says it is a record, and each
quoted line is marked as a quotation. A commit ID is the only saved value that
reaches git as an argument, and only when it is one.

## Storage and installation

SQLite in WAL mode with full synchronisation. The schema is created once; later
connections only read its version. An unknown newer schema is refused before
anything is written. One table, `successors`, was added after the first
release. It changes nothing an earlier build reads, so the version is the
same, and it is created by the first write that needs it. A saved row that no longer validates is reported as
unreadable and does not hide the others. Retired rows are purged after 30 days.

Setup plans every edit, validates the whole plan, then applies it as one
journaled transaction with rollback. It records a SHA-256 of each file it owns
and refuses to overwrite or delete one that changed. It follows a symlinked
configuration file to its target instead of replacing the link. Hook edits keep
the file's own formatting, key order and comments. It records which files it
created, and uninstall removes only those.

One non-blocking file lock admits one watcher and one installer per state
directory.

## Extension rules

Add an agent only when its conversation identity is tied to an owned process or
an authenticated lifecycle event. Keep terminal effects behind `Terminals`.
Keep decisions in pure functions and test them there. A second terminal needs a
second implementation of the trait and its own answer for how panes are
identified; nothing else should have to change.

This document describes what is implemented. See
[verification](verification.md) for what has been tested and what has not.
