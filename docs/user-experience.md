# Using Graveyard

## Open the sidebar

```sh
brew install ctrlaltship/tap/graveyard
graveyard
```

Run `graveyard` in a Ghostty tab on macOS. That pane becomes the sidebar.
Outside Ghostty it says so and exits. A source build works the same way:
`cargo build --release --locked`, then `./target/release/graveyard`.

The first run sets itself up: it adds its hook to the agents you have installed
and starts the watcher. So does the first run after an upgrade. It asks
nothing. `graveyard setup --dry-run` shows exactly what it would touch.

`graveyard --demo` shows a sample sidebar. Every key works, and nothing is
launched, closed, rearranged or written.

## Start a coordinator

Press `n`. The form shows the directory you launched `graveyard` from and the
agent you used last.

- `←` `→`, or a digit, picks the agent.
- `e` edits the directory. A relative path is taken from the launch directory,
  and `~` is your home.
- `↵` starts it. `esc` cancels.

The coordinator opens in a pane to the right of the sidebar. It is a normal
interactive session of that agent, with the acpee MCP available in that session
only. Its subagents are headless; they appear one step in under it, three
lines each, laid out like the coordinator's own row:

- The first line is the subagent's mark, its name, and at the right edge its
  role: `builder`, `reviewer` or `advisor`. The marks are the coordinator's,
  listed under "Read the list": a spinner in a turn, `·` between turns, `◆`
  when it needs an answer. The role is what tells a builder from its reviewer,
  so a long name is cut to make room for it.
- The second line says what it is doing: the tool it is running, or between
  tools its last thought, or `thinking`. A subagent that needs an answer says
  `waiting` there. Answer it in the coordinator.
- The third line is what it runs with: agent, model and effort. That needs
  acpee 0.2.1 or newer; with an older one you see the agent only.

The rows come from asking acpee every few seconds. When acpee does not answer,
because it is being upgraded or the machine is busy, the rows stay as they
were. After 30 seconds without an answer they go, and a line under the title
says `<project>: no answer from acpee`. They return with the next answer.

Coordinators need acpee 0.1.1 or newer. If none is installed, Graveyard asks
before running `brew install ctrlaltship/tap/acpee`, and the footer shows that
it is installing.

With an acpee 0.4.5 daemon, the coordinator can track an assignment from its first builder turn through review and merge. The same work item holds review verdicts, pending questions and the Git result. The coordinator uses compact waits for new completions and can open a single full review when it needs the findings. Older daemons use the worker workflow.

## Arrange panes

The grid is the set of panes to the right of the sidebar. `m` cycles its size:
`1×1`, `1×2`, `2×1`, `2×2`, `3×3`, `4×4`.

- `↵` opens a small map of the grid. Move with the arrows, or `h` `j` `k` `l`,
  and press `↵` again to put the coordinator in that pane. The line under the
  map says what will happen: focus it, trade places, replace what is there, or
  take a free pane. What is replaced keeps running, hidden. `esc` leaves.
- In a `1×1` grid there is nothing to pick, so `↵` shows it at once.
- `1`–`9` puts it in that slot directly. Two visible coordinators swap.
- `u` shows the next coordinator that needs you, without the map.
- `h` hides its pane.
- A slot number at the right of a row means that coordinator is on screen.

Graveyard closes only the panes it created. Your own panes in the same tab are
left alone. It never acts on a pane it cannot identify: if the sidebar's own
pane is not in Ghostty's list yet, it says so and does nothing.

Hiding a pane, shrinking the grid, closing a pane yourself, or quitting Ghostty
does not stop an agent.

## Read the list

Rows stay in launch order. A status change never moves a row.

Use the wheel or Page Up and Page Down to read through coordinators and their
subagents. Paging moves one visible page and keeps the selected coordinator.
Home and End select the first or last coordinator and scroll to that end of
the list. The arrow keys and `j` / `k` move the selection by coordinator.

At the bottom, the sidebar follows incoming subagents. Scroll up and it keeps
the same agent and line at the top when rows above change. If that agent
disappears, the sidebar shows its nearest surviving neighbor.

| Mark | Meaning |
| --- | --- |
| `◆` | Waiting for you, with how long |
| spinner | In a turn, or running the tool named under it |
| `·` | Running, nothing to report |
| `▲` | Failed; the whole reason is under it |
| `○` | Saved and not running, or the agent exited |

The line under a name is the branch and what the agent is doing, on one line.
A failure's reason is the exception: it wraps, up to three lines, so it can be
read in full.

A row reads the same whether it is selected or not. Selecting one only chooses
what `↵`, `x` and the other keys act on, so moving through the list never
shifts a row. Only the width of the pane hides anything. Below 28 columns a
coordinator's agent and a subagent's role go, and the line of what a subagent
runs with gives up the agent before the model and effort.

The title line shows how many coordinators are waiting, and `u` jumps to the
next one. When a coordinator starts waiting, Graveyard asks Ghostty to post a
notification.

Waiting is reported by the agent itself. Claude Code, Codex, agy and Grok
report the start and the end of each turn, so they show `◆` and an age. All
but Claude Code are believed only once they have reported the end of a turn:
Codex asks you to approve each hook, Grok runs hooks only in a folder you told
it to trust, and an agy that was already running when you upgraded does not
have the hook yet. Until then they show a running tool or `·`, as OpenCode
always does. The sidebar does not guess.

## Hand a coordinator to another agent

`a` hands the selected coordinator to another agent: Claude Code, Codex, agy
or Grok. It asks first. `←` and `→` choose the agent, and only `y` confirms.
The question says whether that agent picks up a conversation it already has in
this session or starts from a note, whether the current agent is in the middle
of a turn, and how many subagents keep running.

On `y`:

- The current agent is stopped. Its conversation stays saved for this session.
- Its subagents are not touched. They belong to acpee, which keeps running,
  and the incoming agent connects to the same acpee.
- The other agent starts in the same pane, in the same directory. If it held
  this session before, it reopens that conversation. Otherwise it starts a new
  one.
- Its first prompt points it at a note Graveyard wrote for it. The note holds
  what you asked and what was answered while it was away, what git says
  changed, and what the subagents are doing. The incoming agent checks the open
  acpee board even when no worker is running. When the status read supplies a
  cursor, it can pick up completions and questions that arrived during the switch.
  The note lists up to 16 workers with their agent IDs, with waiting and running workers first.

The row shows `handing to codex` until the incoming agent reports its
conversation. An agent that is new to the folder may first ask you something
in its pane, such as whether to trust the folder. Graveyard waits fifteen
minutes for a running agent to report. If it never does, for example because
that agent is not installed or not signed in, the row fails with the reason,
and `r` resumes the agent and conversation the session had before. If the
incoming agent is still running in the pane, `r` asks you to exit it first.
Nothing is lost by a hand-over that fails.

To write that note, Graveyard records each prompt you give a coordinator of
one of those four agents and each final answer, in the coordinator's private
directory: `coordinators/<session>/thread.jsonl` in Graveyard's state
directory. Tool calls and intermediate output are not recorded. The file is
readable by your account only, never leaves the machine, and is deleted with
the directory when you close the coordinator. The notes are kept beside it in
`handoff/`.

OpenCode is not handed to or from. Its bridge reports which session you
selected, not what was said in it.

## Close a coordinator

`x` asks first, and only `y` confirms. When the coordinator has subagents, the
question says how many go with it, and then what acpee found in their
worktrees: how many hold work nobody committed, or `nothing uncommitted`. That
line appears a moment after the question, because acpee looks at every worktree
to answer it. If acpee cannot say, the line is left out.

Closing stops the agent and everything else started in that session, closes
its pane, and then asks acpee to tear down what it made. acpee stops the
subagents, removes their worktrees through git, and stops its daemon. A
subagent's uncommitted changes go with its worktree. What it committed stays on
its branch in the repository, and the message says how many branches were
kept. Removing large worktrees can take minutes; the footer says `closing`
until it is done. A process that ignores the hangup is ended after a few
seconds. The conversation is retired and will not be resumed.

Graveyard deletes the coordinator's private directory only after acpee reports
that nothing of its own is left in it. When acpee keeps a worktree, for example
one a subagent moved to another branch, the session still closes, the message
names what was kept and why, and the directory stays:
`coordinators/<session>` in Graveyard's state directory.

Teardown needs acpee 0.3.0 or newer. With an older one, the question says only
how many subagents go, the daemon is stopped by its recorded pid, and the
directory is deleted with the worktrees in it. That pid is signalled only when
it is an `acpee` process for that coordinator. A daemon that was started before
acpee was upgraded is stopped the same way and then torn down.

## After a crash or a reboot

Open Ghostty and run `graveyard`. Coordinators whose processes are gone are
resumed: each gets a new session with its saved conversation ID and the same
wiring. They come back hidden; `↵` or `m` puts them on screen.

A resume is complete when the agent reports the same conversation. Until then
the row shows a spinner and `resuming`. It turns `▲` with a reason when:

- the working directory is missing,
- the agent exits before confirming, or does not confirm in time,
- the agent reports a different conversation. The saved ID is kept.

Fix the cause and press `r`, or run `graveyard retry`. A retry does nothing
while an agent is still running in that session: exit it first. A shell left
behind by the failed attempt is stopped for you. Resuming reloads the
conversation. It does not restore a tool that was running, or resubmit a prompt
that was interrupted.

A resume always runs in the directory the coordinator was started in, wherever
the agent's tools moved to since.

A coordinator you closed, and an agent you exited yourself, are not resumed.
Once such a session is gone it leaves the list.

## When something is wrong

```sh
graveyard status     # each coordinator, its phase, and the reason if it failed
graveyard doctor     # the installation: setup, watcher, acpee, agents
```

Both exit 1 when something needs attention, and take `--json`. The sidebar
restarts a watcher that stopped. If it stays down, a line under the title says
so.

If macOS blocks automation of Ghostty, the footer says so and names the setting:
System Settings, Privacy & Security, Automation.

## Setup and removal

`graveyard setup` installs or refreshes the agent hooks and the watcher.
`graveyard setup --dry-run` prints what it would create, modify or delete.

Setup edits only:

- the hook configuration of Claude Code, Codex and agy, for the ones installed;
- OpenCode's TUI plugin list, if OpenCode is installed;
- `~/Library/LaunchAgents/dev.graveyard.agent.plist`;
- `~/.local/bin/graveyard`, for a source build.

It honours `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `GROK_HOME`,
`OPENCODE_CONFIG_DIR` and `XDG_CONFIG_HOME`. It follows a symlinked
configuration file and edits the file it points to. It does not edit shell
startup files or Ghostty's configuration; if an earlier version added blocks
there, setup removes them.

`graveyard uninstall` removes the hooks, the watcher and the executable copy.
It deletes a configuration file only if setup created it and nothing else is in
it. Saved sessions stay in `~/Library/Application Support/Graveyard`.

Install an agent after setup and the next `graveyard` adds its hook.

## Scope

macOS, Ghostty 1.4 or newer. Remote SSH sessions and Linux are not supported.
See [agent compatibility](agents.md) for what each agent supports.
