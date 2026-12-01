<p align="center">
  <img src="docs/assets/hero.svg" alt="Graveyard: a Ghostty sidebar for the coding agents you coordinate." width="100%" />
</p>

<p align="center">
  <a href="https://github.com/cristipufu/graveyard/releases/latest"><img src="https://img.shields.io/github/v/release/cristipufu/graveyard?style=flat-square&label=release" alt="Release" /></a>
  <a href="https://github.com/cristipufu/graveyard/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/cristipufu/graveyard/ci.yml?branch=main&style=flat-square&label=ci" alt="CI" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-lightgrey?style=flat-square" alt="MIT License" /></a>
</p>

Graveyard is a sidebar for [Ghostty](https://ghostty.org) that runs your coding
agents as coordinators. It shows which one is waiting on you, keeps every agent
running when you hide its pane, and resumes the exact conversation after a
crash or a reboot. It is one native binary of about 3 MB, for macOS.

```text
 graveyard 2×2          1 waiting

▌◆ api-gateway        claude 4m 1
▌  main · your turn
 ⠋ billing                codex 2
   stripe-v4 · running cargo
   ├ auth-builder Edit src/auth.rs
   └ reviewer ◆ waiting
 ⠋ mobile-app          claude 18s
   release/2.4 · thinking
 · infra-k8s                 grok
   staging
 ▲ edge-router           opencode
   fix/rate-limit · Working dire…

 n new  ↵ show  x close  ? keys
```

## Quickstart

```sh
cargo build --release --locked
./target/release/graveyard
```

Run `graveyard` in a Ghostty tab. That pane becomes the sidebar. The first run
shows the files it will touch and asks before changing them.

Press `n` to start a coordinator in the directory you launched from. It opens
in a pane to the right of the sidebar. A coordinator is an ordinary
`claude`, `codex`, `agy`, `opencode` or `grok` session with the acpee MCP
wired into that session only, so it can start its own headless subagents.
Coordinators need acpee 0.1.1 or newer (`brew install cristipufu/tap/acpee`).
If it is missing, Graveyard asks before installing it with Homebrew.

`graveyard --demo` shows a sample sidebar and changes nothing.

## Keys

| Key | What it does |
| :-- | :-- |
| `j` `k` `↑` `↓` | Move. `g` and `G` jump to the ends. |
| `↵` | Show the coordinator in the grid, or focus it if it is already there. |
| `1`–`9` | Put it in that grid slot. Whatever was there keeps running. |
| `h` | Hide its pane. The agent keeps running. |
| `x` | Close it and stop the agent. Asks first; only `y` confirms. |
| `n` | New coordinator. `←` `→` pick the agent, `e` edits the directory. |
| `m` | Grid size: `1×1`, `1×2`, `2×1`, `2×2`, `3×3`. |
| `u` | Jump to the next coordinator that needs you. |
| `r` | Resume a saved or failed coordinator. |
| `/` | Filter by project, agent, branch or conversation ID. |
| `?` `q` | Keys. Quit. |

A click selects a row and a second click shows it. The wheel scrolls. Pasted
text is never run as keys.

## What the marks mean

| Mark | Meaning |
| :-- | :-- |
| `◆` | Waiting for you. The time is how long it has waited. |
| spinner | In a turn, or running a tool. |
| `·` | Running, with nothing to report. |
| `▲` | Something failed. Select the row to read why. `r` retries. |
| `○` | Saved and not running, or the agent exited. |

`◆` comes from the agent's own lifecycle hooks, so "thinking" is never shown as
waiting. Claude Code reports both ends of a turn, so it gets `◆` and the age.
The other agents do not report when a turn ends; for them Graveyard shows a
running tool or `·`, and never claims they are waiting. When a coordinator
starts waiting, Graveyard asks Ghostty to post a notification.

## Sessions outlive their panes

Each coordinator runs under a small host process that owns its pty. A pane only
shows it. Hiding a pane, changing the grid, or quitting Ghostty leaves the
agent running, and the sidebar lists it again the next time you open it.

Graveyard saves the exact conversation ID each agent reports. If the host does
not survive (a crash, a reboot), the next `graveyard` starts a new host under
the same key and resumes that conversation with the same acpee wiring. The
resume counts only when the agent reports the same ID back. If it reports
another one, or exits first, the row turns `▲` with the reason and the saved ID
is kept. Nothing is ever chosen by directory, title or recency.

## Commands

```text
graveyard              the sidebar
graveyard --demo       a sample sidebar; changes nothing
graveyard setup        install or refresh the agent hooks and the watcher
graveyard uninstall    remove what setup installed; saved sessions stay
graveyard status       coordinators and whether each can be resumed
graveyard retry [KEY]  resume failed coordinators
graveyard doctor       check the installation
```

`status` and `doctor` take `--json`, and exit 1 when something needs attention.
`setup --dry-run` prints what would change.

## What setup touches

- The hook configuration of the agents you have installed: Claude Code, Codex
  and agy. Each edit keeps the file's formatting and your own hooks.
- One entry in OpenCode's TUI plugin list, if OpenCode is installed.
- A LaunchAgent that runs the capture watcher.
- A copy of the executable in `~/.local/bin` for source builds. Homebrew
  installs use the stable `opt` path instead.

It does not edit shell startup files or Ghostty's configuration. The hooks run
for every session of those agents, and return immediately for any session
Graveyard did not launch. State lives in
`~/Library/Application Support/Graveyard`.

## Update or uninstall

```sh
brew upgrade graveyard        # the next `graveyard` refreshes its setup

graveyard uninstall
brew uninstall graveyard
```

See [Using Graveyard](docs/user-experience.md),
[Architecture](docs/architecture.md), [Agent compatibility](docs/agents.md) and
[Verification](docs/verification.md).

## License

[MIT](LICENSE).
