# Changelog

Each section becomes the notes of that release.

## 0.2.7

- Coordinators use the work-item tools offered by acpee 0.4.5 to carry an assignment from builder through review and merge. Rolling pools use compact waits, and the coordinator can retrieve one full review when it needs the findings.
- Handing a session to another agent now directs it to open assignments even when all workers are idle or have exited. The handoff note includes the daemon’s wait cursor when available so the incoming coordinator can pick up changes during the switch. It lists up to 16 workers by name and agent ID, with unanswered questions and active turns first.
- Graveyard follows the capabilities of the connected daemon. Existing sessions on older acpee versions continue through the worker workflow. Start a fresh coordinator with an acpee 0.4.5 daemon to use the board alongside an older active session.

## 0.2.6

- The live sidebar now gives each acpee status command five seconds to answer. A busy coordinator can take longer than the previous 1.5-second limit, particularly when it has many workers.
- The sidebar polls up to four coordinators independently. A slow response can no longer hold up the whole sidebar refresh. After a failed read, the last known workers remain visible for 30 seconds. A successful response restores the current rows on the next refresh.
- Pair this release with acpee 0.4.4 so a health-check timeout from a busy daemon reaches the sidebar as a failed read. Reopening the sidebar picks up the Graveyard change. Running coordinators and workers can stay in their sessions.
- Fixed a race in the macOS handover test that blocked publication of 0.2.5. The test now follows the outgoing host’s lifetime and cannot miss a brief restart notification.

## 0.2.4

- Fixed a two-line bounce at the bottom of the sidebar during diagonal trackpad scrolling. Reversing direction at either edge now moves the list immediately.
- Scrolling to the bottom keeps the last subagent in view as workers arrive or leave, the pane resizes, or a footer message wraps. Scroll up to read and the sidebar keeps your place as rows change above you.
- Page Up and Page Down now scroll one visible page, including through a single coordinator’s subagents. Home and End reach the first and last lines. The arrow keys and `j` / `k` still select coordinators.
- Updated the locked `pin-project-lite` dependency to 0.2.19 after crates.io withdrew 0.2.17. The release audit caught the withdrawn dependency before 0.2.3 shipped.

## 0.2.2

- Graveyard now installs or upgrades acpee from the Ctrl Alt Ship Homebrew tap when you start a coordinator and approve the installation.

## 0.2.1

**New**

- A coordinator can be handed to agy and to Grok, and from them, as well as between Claude Code and Codex. <kbd>a</kbd> now asks which agent gets it: <kbd>←</kbd> and <kbd>→</kbd> choose, <kbd>y</kbd> hands it over.
- agy and Grok coordinators show `◆` when they are waiting for you, once they have reported the end of a turn.

**Changed**

- A hand-over waits up to fifteen minutes for the incoming agent while that agent is running. An agent that is new to a folder first asks whether you trust it, and reports nothing until you answer.
- Prompts and final answers are now also kept for agy and Grok coordinators, in the coordinator's private directory, for the hand-over note.
- Grok coordinators report through hooks in their own private Grok home. Your Grok configuration is not edited.

**Fixed**

- Grok also runs the hooks it finds in Claude Code's settings. Graveyard's Claude hook firing inside a Grok coordinator is no longer recorded as a skipped capture.

## 0.2.0

**New**

- <kbd>a</kbd> hands a coordinator from Claude Code to Codex, or back. It asks first. The subagents keep running through it, and the incoming agent takes them over.
- The incoming agent starts on a note: what you asked and what was answered while it was away, what git says changed, and what the subagents are doing. An agent that held the session before reopens its own conversation.
- The session stays in its pane while it changes hands.
- A hand-over that fails loses nothing. The row says why, and <kbd>r</kbd> resumes the agent and conversation it had.
- Codex coordinators show `◆` when they are waiting for you. Codex will ask you once to approve Graveyard's new hook; until it has run, Codex is shown as before.

**Changed**

- Graveyard now keeps each prompt you give a Claude Code or Codex coordinator, and each final answer, in that coordinator's private directory. They are what the note is written from. They stay on this machine, are readable by your account only, and are deleted when you close the coordinator.

## 0.1.8

**New**

- Each subagent shows its role at the right of its name: `builder`, `reviewer` or `advisor`. A builder and its reviewer on the same task no longer look like one subagent listed twice.
- Each subagent has a status mark, the same ones a coordinator has: a spinner in a turn, `·` between turns, `◆` when it needs an answer. One look tells you whether anyone is working.

**Changed**

- A row reads the same whether it is selected or not. Every subagent shows the agent, model and effort it runs with, not only those of the selected coordinator. Moving through the list no longer shifts the rows.
- A failed coordinator shows its whole reason without being selected. Other status text keeps to one line.
- The tree lines beside subagents are gone. The marks take their place.

## 0.1.7

**Fixed**

- A coordinator started before an upgrade keeps working after it. Homebrew deletes the old version's files, and Graveyard could then no longer inspect processes still running from them. The coordinator's hooks were ignored, and closing it would have left its acpee daemon and subagents running.
- Subagents no longer vanish when acpee misses one answer, for example while acpee itself is being upgraded. They stay for up to 30 seconds. After that they go, and a notice says acpee is not answering.
- A long run keeps its subagents when `acpee status` grows past 1 MiB.

## 0.1.6

**New**

- The close question says what would be lost: how many subagents have uncommitted work, or `nothing uncommitted`. Needs acpee 0.3.0.

**Changed**

- Closing a coordinator lets acpee clean up after itself. It stops the subagents and removes their worktrees through git, so the repository keeps no stale worktrees. Branches with commits stay, and the message says how many.
- If acpee keeps a worktree, the coordinator's directory is kept too, and the message says why.

**Under the hood**

- Run against the real acpee 0.3.0 with real subagents, including a coordinator whose daemon was started by an older acpee.

## 0.1.5

**Fixed**

- Each subagent says what it is doing, on its own line under its name: the command it is running, or its last thought. It used to say only "running".
- Subagent names are no longer cut short. The name has the whole line.
- A coordinator no longer reads "running caffeinate". That is Claude Code keeping the Mac awake, not a tool.

**Changed**

- Closing a coordinator that has subagents says how many go with it. Their worktrees are deleted; what they committed stays on its branch.

## 0.1.4

**New**

- `↵` on a coordinator opens a small map of the grid. Pick the pane with the arrows and press `↵` again.
- The line under the map says what will happen: focus it, trade places, replace what is there, or take a free pane.

**Faster**

- Starting a coordinator takes about 1.5 s, down from 2.6 s.
- Changing the grid takes 1 to 1.6 s, down from 2 to 4 s.

## 0.1.3

**Fixed**

- Panes now open. Building the grid failed with "Can't set terminal id" because pane IDs reached Ghostty in the wrong letter case.
- The sidebar keeps its width. It came out at 57 columns in most layouts and 27 in others; it is now measured and set to 34.
- Pressing `m` twice quickly moves two sizes on, instead of asking for the same size again.
- No more false "watcher is not running" line right after start. The sidebar restarts the watcher by itself and only says so if it stays down.

**New**

- Grids up to `4×4`.
- A clearer empty sidebar: the key that starts a coordinator, where it will start and as which agent, and the keys that matter next.
- Setup runs by itself on the first launch. It asks nothing.

**Under the hood**

- The Ghostty automation was run against Ghostty 1.4 for real this time: every script, and the whole flow from launch to close.

## 0.1.2

**New**

- Every subagent row ends with the agent it runs in.
- The selected coordinator shows the model and effort of each subagent. Needs acpee 0.2.1 or newer.

## 0.1.1

**New**

- Coordinators run in sessions that outlive their panes. Hide a pane, quit Ghostty, or reboot: the exact conversation comes back.
- A new sidebar: one list, one mark per agent, and how long each has been waiting.
- Waiting is reported by the agent's own hooks, so thinking is never shown as waiting.

**Changed**

- The commands are `setup`, `uninstall`, `status`, `retry` and `doctor`. The older delegate and MCP commands are gone.
- Setup edits only agent hook files and the watcher. It no longer touches shell startup files or Ghostty's configuration.

**Fixed**

- A one-shot run or an agent started inside a coordinator can no longer replace its saved conversation.
- Agents whose process is named after their version are recognised.
