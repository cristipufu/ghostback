<p align="center">
  <img src="docs/assets/logo.svg" alt="" width="96" height="96" />
</p>

<h1 align="center">Graveyard</h1>

<p align="center">
  <b>Run a crew of coding agents from one Ghostty sidebar.</b>
</p>

<p align="center">
  <a href="https://github.com/cristipufu/graveyard/releases/latest"><img src="https://img.shields.io/github/v/release/cristipufu/graveyard?style=flat-square&label=release&labelColor=0d1322&color=6366f1" alt="Release" /></a>
  <a href="https://github.com/cristipufu/graveyard/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/cristipufu/graveyard/ci.yml?branch=main&style=flat-square&label=ci&labelColor=0d1322&color=10b981" alt="CI" /></a>
  <img src="https://img.shields.io/badge/macOS-Ghostty%201.4%2B-818cf8?style=flat-square&labelColor=0d1322" alt="macOS, Ghostty 1.4 or newer" />
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-94a3b8?style=flat-square&labelColor=0d1322" alt="MIT License" /></a>
</p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="#coordinators-and-their-builders">Use cases</a> ·
  <a href="#keys">Keys</a> ·
  <a href="docs/user-experience.md">Docs</a>
</p>

<p align="center">
  <img src="docs/assets/demo.gif" alt="A Ghostty window. On the left, the Graveyard sidebar lists seven coordinators with their builders and reviewers nested under them. On the right, four of them run in a 2×2 grid. One finishes and is marked as waiting, a hidden one is brought on screen, and a saved one is resumed." width="100%" />
</p>

<table>
  <tr>
    <td width="33%" valign="top">
      <h3>◆ Who needs you</h3>
      One list, one mark per agent. The one that is waiting turns yellow and counts up.
    </td>
    <td width="33%" valign="top">
      <h3>⠋ Panes are optional</h3>
      Hide a pane and its agent keeps working. Bring it back into any grid slot.
    </td>
    <td width="33%" valign="top">
      <h3>○ Nothing is lost</h3>
      After a crash or a reboot, each agent resumes its exact conversation.
    </td>
  </tr>
</table>

## Install

```sh
brew install cristipufu/tap/graveyard
```

Open Ghostty, run `graveyard`, press <kbd>n</kbd>.

`graveyard --demo` shows a sample fleet and changes nothing.

## Coordinators and their builders

<kbd>n</kbd> starts a **coordinator**: a normal `claude`, `codex`, `agy`, `opencode` or `grok` session with **[acpee](https://github.com/cristipufu/acpee)** wired in.

Through acpee, the coordinator starts headless **builders**, **reviewers** and **advisors** in any of those agents. You talk to one agent. The sidebar shows the whole crew.

### Build → review → merge

> Add rate limiting to the gateway. Have Codex build it in a worktree, review it yourself, then merge.

One builder. One reviewer on the same files. One merge when it is approved.

### Fan out

> Migrate billing to Stripe v4. Fan out three builders, one per module.

Each builder gets its own git worktree. One with a question shows `◆ waiting` under its coordinator.

### Second opinions

> Audit this repo for security holes. Ask Claude, Codex and Grok separately, then merge what they find.

Advisors read the same checkout in parallel and report back in one answer.

### Many repos

One coordinator per project, all in one list. <kbd>u</kbd> jumps to the next one that needs you.

## Keys

| Key | What it does |
| :-- | :-- |
| <kbd>n</kbd> | New coordinator |
| <kbd>↵</kbd> | Show it, or focus it |
| <kbd>1</kbd> – <kbd>9</kbd> | Put it in that grid slot |
| <kbd>h</kbd> | Hide its pane. It keeps running |
| <kbd>u</kbd> | Next one that needs you |
| <kbd>m</kbd> | Grid: `1×1` `1×2` `2×1` `2×2` `3×3` |
| <kbd>r</kbd> | Resume a saved or failed one |
| <kbd>x</kbd> | Close it and stop the agent |
| <kbd>/</kbd> <kbd>?</kbd> <kbd>q</kbd> | Filter · all keys · quit |

`◆` waiting for you · `⠋` working · `·` idle · `▲` failed · `○` saved

## Under the hood

- **[acpee](https://github.com/cristipufu/acpee)** runs the subagents. Graveyard offers to install it on your first <kbd>n</kbd>.
- Each coordinator lives in a small host process, not in its pane. That is why hiding and restarting are safe.
- Resume uses the conversation ID the agent itself reported. Never a guess.
- One native binary, about 3 MB. No tmux, no runtime.

```text
graveyard status      what is running, and what can be resumed
graveyard doctor      check the installation
graveyard uninstall   remove the hooks; saved sessions stay
```

<p align="center">
  <a href="docs/user-experience.md">Using Graveyard</a> ·
  <a href="docs/architecture.md">Architecture</a> ·
  <a href="docs/agents.md">Agents</a> ·
  <a href="docs/verification.md">Verification</a> ·
  <a href="LICENSE">MIT</a>
</p>
