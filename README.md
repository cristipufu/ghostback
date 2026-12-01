<p align="center">
  <img src="docs/assets/hero.svg" alt="Graveyard — the coding agents coordinator for Ghostty." width="100%" />
</p>

<p align="center">
  <a href="https://github.com/cristipufu/graveyard/releases/latest"><img src="https://img.shields.io/github/v/release/cristipufu/graveyard?style=flat-square&label=release&labelColor=0d1322&color=6366f1" alt="Release" /></a>
  <a href="https://github.com/cristipufu/graveyard/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/cristipufu/graveyard/ci.yml?branch=main&style=flat-square&label=ci&labelColor=0d1322&color=10b981" alt="CI" /></a>
  <img src="https://img.shields.io/badge/rust-2024-38bdf8?style=flat-square&labelColor=0d1322" alt="Rust 2024" />
  <img src="https://img.shields.io/badge/ghostty-1.4%2B%20macOS-818cf8?style=flat-square&labelColor=0d1322" alt="Ghostty 1.4+ macOS" />
  <img src="https://img.shields.io/badge/mcp-stdio%20server-34d399?style=flat-square&labelColor=0d1322" alt="MCP Server" />
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-94a3b8?style=flat-square&labelColor=0d1322" alt="MIT License" /></a>
</p>

<p align="center">
  <a href="#quickstart">Quickstart</a> ·
  <a href="#what-it-solves">What It Solves</a> ·
  <a href="#workflows">Workflows</a> ·
  <a href="#cross-harness-mcp-orchestration">Parent ⇄ Child MCP</a> ·
  <a href="#cli--keybindings">CLI &amp; Keys</a> ·
  <a href="docs/architecture.md">Architecture</a>
</p>

<p align="center">
  <img src="docs/assets/graveyard-demo.gif" alt="Graveyard demo — sidebar of coordinators, their acpee subagents, and the coordinator grid." width="100%" />
</p>

---

## What It Solves

Graveyard is the coding agents coordinator. Running 6–12 coding agents across Ghostty tabs and git worktrees breaks down in three places. **Graveyard** fixes all three in a single native binary—without `tmux`, Python/Node runtimes, or keystroke injection:

| Problem | How Graveyard Solves It |
| :--- | :--- |
| **1. Restarting Ghostty kills active agent sessions** | Joins each Ghostty `SurfaceView` UUID to the owning agent's TTY + OS process birth time. When Ghostty reopens, each restored shell claims and resumes its **exact conversation ID** (`claude`, `codex`, `agy`, `opencode`, `grok`). |
| **2. Hunting through 10 tabs to find which agent is waiting** | `graveyard` opens a sidebar of the coordinators it launched. Each coordinator's acpee subagents are nested under it, with profile, role, status, current tool, and a waiting badge. |
| **3. A coordinator should not open a terminal per subagent** | `n` starts one native harness pane and injects the **acpee** MCP into that session only. The coordinator spawns headless ACP workers. Graveyard shows them. It does not give them a screen. |

---

## Quickstart

### Build

```sh
brew install cristipufu/tap/acpee
cargo build --release --locked
./target/release/graveyard
./target/release/graveyard --dock
```

Coordinators need acpee 0.1.1 or newer. Graveyard installs or upgrades it on launch when the installed copy is missing or too old. The published acpee bottle is Apple Silicon on macOS 26. Homebrew builds acpee from source on other supported Macs and Linux.

### Build from Source

```sh
cargo build --release --locked
./target/release/graveyard
./target/release/graveyard --dock
```

`graveyard` installs capture the first time, then opens the sidebar. The sidebar lists only sessions Graveyard started. It starts Ghostty in the background when Ghostty is not already running, so saved sessions can come back. `graveyard setup` remains available to refresh that installation. Open a new Ghostty tab after the first setup.

---

## Workflows

### 1. Open the sidebar

```sh
graveyard                 # Sidebar of coordinators and their acpee subagents
graveyard --dock          # Dock that sidebar on the left (260px) of the active Ghostty tab
graveyard --demo          # Preview a sample sidebar without changing Ghostty
```

- **Click selects.** A click does not open a split and does not move the session.
- **Right-click a coordinator.** The menu lists screen 1 through N for the open grid (`1×1` has 1, `1×2` and `2×1` have 2, `2×2` has 4, `3×3` has 9), plus Hide and Close. It stays open until you choose an action, press Esc, or click outside it. A subagent has no screen, so a right-click only says to answer it in the coordinator terminal.
- **Drag swaps coordinators.** Both keep running. Shrinking the grid hides viewports. It does not stop the coordinators.
- **Scroll the list.** The touchpad and mouse wheel move the list. `j` and `k` move the selection.
- **New coordinator (`n`):** Starts one native harness pane in the directory where you launched `graveyard`. `e` edits that folder. Graveyard injects the acpee MCP for that coordinator only.

### 2. Subagents through acpee

The coordinator uses acpee, not another Graveyard pane:

```text
list_profiles, spawn_agents, dispatch_prompts, await_events,
resolve_interrupt, steer_or_cancel, inspect_agent, merge_worktree
```

Each coordinator has its own acpee state directory under Graveyard's state, `coordinators/<uuid>/`. Workers stay headless. The sidebar shows profile, role, status, current tool, last line, and a waiting badge. Permission prompts stay in the coordinator's terminal.

`graveyard delegate` still launches an enrolled terminal child with the older `graveyard mcp` tools. That is separate from `n`.

```sh
graveyard delegate --to codex --role reviewer --wait "@gpt-5.4 xhigh Review my current git diff"
graveyard ask --task t-9a4e12b0 --wait "Fixed the edge case in src/macos.rs, please re-check"
graveyard tasks
```

### 3. Automatic Crash & Reboot Recovery

Run coordinators from Graveyard (`claude`, `codex`, `agy`, `grok`, `opencode`). When Ghostty restarts:

```text
Ghostty restores window/tab/split UUIDs
  ──► Shell prompt hook (`precmd` / `PROMPT_COMMAND`) fires in each pane
  ──► Acquires exclusive SQLite claim for that native terminal UUID
  ──► Launches exact resume command (`claude --resume <id>`, `codex resume <id>`, and the other harness forms)
  ──► Verifies fresh process/hook observation before marking `active`
```

If an attempt is interrupted or fails authentication, Graveyard **never** loops or guesses a conversation by directory—it marks the binding `▲ ATTENTION` and preserves the saved ID until you run `graveyard retry` (or press `r` in the UI).

---

## Cross-Harness MCP Orchestration

### Auto-Injected MCP Tools (`graveyard mcp`)

| MCP Tool | Role | Description |
| :--- | :--- | :--- |
| `graveyard_delegate` | Parent | Spawn a terminal child `reviewer`, `worker`, or `advisor` (`claude`, `codex`, `agy`, `opencode`, `grok`). This is the older path, not the sidebar coordinator. |
| `graveyard_ask` | Parent | Send a follow-up message to an existing child task (advances round `R1 → R2 → …`) and wait for the child's reply. |
| `graveyard_reply` | Child | Report findings back to the parent with `status` (`approved`, `changes_requested`, `comment`, `done`). |
| `graveyard_wait` | Either | Block until the other side posts a new message on the task. |
| `graveyard_tasks` | Either | List all Parent ⇄ Child tasks and latest round verdicts in the state store. |

### Model & Reasoning Effort Translation

Pass `--model` / `--effort` on the CLI, MCP arguments, or inline at the start of any prompt (`@<model> [effort] <goal>`):

| Harness | Model Flag | Reasoning Effort Flag |
| :--- | :--- | :--- |
| **Codex** (`codex`) | `-m <model>` | `-c model_reasoning_effort="<low\|medium\|high\|xhigh>"` |
| **Claude Code** (`claude`) | `--model <model>` | `--effort <low\|medium\|high\|max>` (`xhigh` maps to `max`) |
| **Antigravity** (`agy`) | `--model <model>` | `--effort <level>` |
| **Grok Build** (`grok`) | `--model <model>` | `--reasoning-effort <level>` |
| **OpenCode** (`opencode`) | inside `OPENCODE_CONFIG_CONTENT` | — |

---

## CLI & Keybindings

### Everyday CLI Commands

| Command | Description |
| :--- | :--- |
| `graveyard` | Open the sidebar. The first launch also installs capture |
| `graveyard --dock` | Dock the sidebar on the left in Ghostty |
| `graveyard --demo` | Preview a sample sidebar without changing Ghostty |
| `graveyard delegate --to <agent> "<goal>"` | Spawn a paired child reviewer/worker/advisor in a Ghostty split |
| `graveyard ask "<msg>" --wait` | Send a follow-up message to a child task and wait for its next turn |
| `graveyard reply --status <v> "<msg>"` | Send a child status (`approved`, `changes_requested`, `comment`, `done`) |
| `graveyard tasks [--json]` | List cross-harness Parent ⇄ Child tasks and message rounds |
| `graveyard status [--json]` | Inspect captured sessions, watcher health, and recovery outcomes |
| `graveyard retry [--terminal <uuid>]` | Arm interrupted/failed sessions for retry on the next shell prompt |
| `graveyard plan --json` | Inspect exact resume commands without executing them |
| `graveyard doctor` | Verify local binaries, hooks, and Ghostty integration |
| `graveyard setup` / `graveyard uninstall` | Install or cleanly remove shell/agent hooks (retains saved state) |

### Keyboard & Mouse Controls

| Key / Action | Effect |
| :--- | :--- |
| Click a coordinator | Select it. This does not open a split |
| Right-click a coordinator | Add it to screen 1..N, hide it, or close it. The menu stays until dismissed |
| Right-click a subagent | No screen. Answer it in the coordinator terminal |
| `1×1` `1×2` `2×1` `2×2` `3×3` or `m` | Change the coordinator grid. Hidden coordinators keep working |
| Drag a coordinator onto another | Swap those panes. Both keep running |
| Mouse wheel | Scroll the list |
| `j` / `k` / `↑` / `↓` | Move the selection |
| `u` / `Space` | Jump to and focus next `◆ WAITING` or `▲ ATTENTION` coordinator |
| `n` | New coordinator in the launch directory (`e` edits the folder) |
| `t` | Set or clear native Ghostty terminal/tab title override |
| `r` / `R` | Arm retry for selected (`r`) or all (`R`) attention sessions |
| `c` | Copy exact shell-quoted resume command to macOS clipboard |
| `/` | Live fuzzy filter by project, git branch, agent, or conversation ID |
| `a` / `s` / `g` / `w` | Toggle Agents-only (`a`), Saved sessions (`s`), Sidebar grouping (`g`), Scan (`w`) |
| `?` / `q` | Help overlay (`?`), Close modal or quit (`q` / `Esc`) |

---

## Architecture & Guarantees

- **Identity is never guessed:** Ghostty's `GHOSTTY_SURFACE_ID` environment variable is a transient hex `u64`, whereas its persistent window-restoration key is the AppleScript `SurfaceView` UUID. Graveyard bridges the two via the owning agent's controlling TTY and `(pid, birth_time)` pair.
- **Transactional SQLite WAL state:** Stored locally in `sessions.sqlite3` inside `~/Library/Application Support/Graveyard`. Chat transcripts are never copied into the database.
- **Zero-subprocess Git inspection:** The UI resolves `.git/HEAD` branches and linked git worktrees directly with bounded 4 KiB file reads so rendering stays instantaneous.
- **Standalone ~3.0 MB Rust binary:** Enforced `< 10 MiB` release size budget in CI across Apple Silicon (`macos-26`), Intel (`macos-15-intel`), and Linux (`ubuntu-latest`).

See [Architecture](docs/architecture.md), [User Experience](docs/user-experience.md), [Agent Compatibility](docs/agents.md), and [Verification](docs/verification.md) for deep technical details.

---

## Update or Uninstall

```sh
brew update && brew upgrade graveyard && graveyard setup

# Remove hooks and keep saved session history
graveyard uninstall
brew uninstall graveyard
```

## License

[MIT](LICENSE).
