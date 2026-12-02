//! Writes the frames of the README animation as JSON on standard output.
//!
//! The sidebar in every frame is drawn by the real renderer from a scripted
//! fleet, and every key goes through the real state machine. The agent panes
//! beside it are a script: they stand in for sessions this program cannot run.
//! `scripts/demo/record.mjs` turns the frames into the picture.

use graveyard::acpee::Subagent;
use graveyard::activity;
use graveyard::sessions::Agent;
use graveyard::ui::canvas::Canvas;
use graveyard::ui::input::{Event, Key};
use graveyard::ui::model::{Coordinator, Snapshot, Status, Viewport};
use graveyard::ui::render;
use graveyard::ui::state::{AppState, Effect, GridLayout};
use serde_json::{Value, json};
use std::path::PathBuf;

const FPS: usize = 12;
const SECONDS: usize = 24;
const SIDEBAR_COLS: u16 = 33;
const SIDEBAR_ROWS: u16 = 31;
const PANE_COLS: usize = 46;
const PANE_ROWS: usize = 15;
/// The frame the social card shows, and how many rows of sidebar fit on it.
const CARD_FRAME: usize = 8 * FPS;
const CARD_ROWS: u16 = 20;
/// The sidebar advances its spinner this often.
const SPINNER_STEP: f64 = 0.12;
const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
/// How long an effect takes to land after its key, as the real worker thread does.
const EFFECT_DELAY: f64 = 0.35;
/// How long a resumed agent takes to report its conversation back.
const RESUME_SECONDS: f64 = 1.5;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Who {
    Api,
    Billing,
    Mobile,
    Infra,
    Docs,
    Search,
    Edge,
}

impl Who {
    const ALL: [Self; 7] = [
        Self::Api,
        Self::Billing,
        Self::Mobile,
        Self::Infra,
        Self::Docs,
        Self::Search,
        Self::Edge,
    ];

    const fn cast(self) -> (u8, Agent, &'static str, &'static str) {
        match self {
            Self::Api => (1, Agent::Claude, "api-gateway", "main"),
            Self::Billing => (2, Agent::Codex, "billing", "stripe-v4"),
            Self::Mobile => (3, Agent::Claude, "mobile-app", "release/2.4"),
            Self::Infra => (4, Agent::Grok, "infra-k8s", "staging"),
            Self::Docs => (5, Agent::Agy, "docs-site", "main"),
            Self::Search => (6, Agent::Codex, "search-index", "reindex"),
            Self::Edge => (7, Agent::Opencode, "edge-router", "fix/rate-limit"),
        }
    }

    fn key(self) -> String {
        format!("0195f2b0-7c10-7000-8000-0000000000{:02}", self.cast().0)
    }

    fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|who| who.key() == key)
    }

    /// What the agent is doing at `t` seconds: status, detail, and when that
    /// began. `resumed` is when the saved coordinator was asked to resume.
    fn doing(self, t: f64, resumed: Option<f64>) -> (Status, &'static str, Option<f64>) {
        match self {
            Self::Api if t < 14.0 => (Status::Working, "thinking", Some(-41.0)),
            Self::Api if t < 16.0 => (Status::Working, "running git", Some(-41.0)),
            Self::Api => (Status::Waiting, "your turn", Some(16.0)),
            Self::Billing => (Status::Working, "running cargo", None),
            Self::Mobile if t < 7.0 => (Status::Working, "thinking", Some(-18.0)),
            Self::Mobile if t < 12.0 => (Status::Waiting, "your turn", Some(7.0)),
            Self::Mobile if t < 13.5 => (Status::Working, "thinking", Some(12.0)),
            Self::Mobile => (Status::Working, "running fastlane", Some(12.0)),
            Self::Infra => (Status::Idle, "", None),
            Self::Docs => (Status::Working, "running npm", None),
            Self::Search => (Status::Working, "running pytest", None),
            // Saved across a restart, then resumed with its exact conversation.
            Self::Edge => match resumed {
                None => (Status::Saved, "saved", None),
                Some(at) if t < at + RESUME_SECONDS => (Status::Starting, "resuming", None),
                Some(_) => (Status::Idle, "", None),
            },
        }
    }

    /// The subagents it has at `t`: name, role, current tool, and whether one
    /// is asking.
    fn subagents(self, t: f64) -> Vec<(&'static str, &'static str, &'static str, bool)> {
        const BUILDER: &str = "builder";
        const REVIEWER: &str = "reviewer";
        match self {
            Self::Api if t < 3.0 => {
                vec![("rate-limit", BUILDER, "Edit src/rate_limit.rs", false)]
            }
            Self::Api if t < 6.0 => vec![("rate-limit", BUILDER, "Bash cargo test", false)],
            Self::Api if (6.6..10.0).contains(&t) => {
                vec![("rate-limit", REVIEWER, "Read src/rate_limit.rs", false)]
            }
            Self::Api if (10.0..13.6).contains(&t) => {
                vec![("rate-limit", REVIEWER, "Bash cargo test", false)]
            }
            Self::Billing => {
                let mut team = vec![if t < 10.0 {
                    ("stripe", BUILDER, "Edit client.rs", false)
                } else {
                    ("stripe", BUILDER, "Bash cargo test", false)
                }];
                if t < 18.0 {
                    team.push(("invoices", BUILDER, "Bash cargo test", false));
                }
                team.push(if t < 4.0 {
                    ("tax", BUILDER, "Read src/tax/vat.rs", false)
                } else if t < 9.5 {
                    ("tax", BUILDER, "", true)
                } else {
                    ("tax", BUILDER, "Edit src/tax/vat.rs", false)
                });
                team
            }
            _ => Vec::new(),
        }
    }

    /// The lines of its terminal, each with the second it appears.
    fn transcript(self) -> Vec<(f64, String)> {
        let start = -1.0;
        match self {
            Self::Api => vec![
                (start, prompt("add rate limiting to the gateway. codex")),
                (start, bold("  builds in a worktree, you review, merge.")),
                (start, String::new()),
                (
                    start,
                    call('●', "spawn_agents", "builder · codex gpt-5.4 high"),
                ),
                (start, call('●', "dispatch_prompts", "builder")),
                (start, call('●', "await_events", "")),
                (start, result("builder  Edit src/rate_limit.rs")),
                (3.0, result("builder  Bash cargo test rate_limit")),
                (6.0, result("builder  done · 3 files · 12 tests pass")),
                (
                    6.3,
                    call('●', "spawn_agents", "reviewer · claude Opus 5.5 max"),
                ),
                (6.6, call('●', "await_events", "")),
                (7.0, result("reviewer  Read src/rate_limit.rs")),
                (10.0, result("reviewer  Bash cargo test rate_limit")),
                (
                    13.6,
                    format!("  {} reviewer  {}", dim("└"), color(2, "approved")),
                ),
                (14.0, call('●', "merge_worktree", "builder → main")),
                (15.5, result("merged")),
                (16.0, String::new()),
                (16.0, "Rate limiting is merged. 12 tests pass.".into()),
            ],
            Self::Billing => vec![
                (start, prompt("migrate billing to stripe v4. fan out.")),
                (start, String::new()),
                (
                    start,
                    call('•', "spawn_agents", "3 builders · codex gpt-5.4"),
                ),
                (start, call('•', "await_events", "")),
                (start, result("stripe    Edit src/stripe/client.rs")),
                (start, result("invoices  Bash cargo test invoices")),
                (start, result("tax       Read src/tax/vat.rs")),
                (4.0, color(3, "  └ tax asks: keep the legacy VAT table?")),
                (9.5, call('•', "resolve_interrupt", "tax: drop it")),
                (9.8, result("tax       Edit src/tax/vat.rs")),
                (10.0, result("stripe    Bash cargo test stripe")),
                (18.0, result("invoices  done · 9 tests pass")),
            ],
            Self::Mobile => vec![
                (
                    start,
                    prompt("draft the 2.4 release notes from merged PRs."),
                ),
                (start, String::new()),
                (start, call('●', "Bash", "gh pr list --state merged")),
                (start, result("14 pull requests")),
                (start, call('●', "Write", "docs/releases/2.4.md")),
                (2.0, result("62 lines")),
                (7.0, String::new()),
                (7.0, "The 2.4 notes are in docs/releases/2.4.md.".into()),
                (12.0, String::new()),
                (12.0, prompt(REPLY)),
                (13.5, call('●', "Bash", "fastlane beta")),
            ],
            Self::Infra => vec![
                (start, prompt("scale the staging web deploy to 3 replicas.")),
                (start, String::new()),
                (
                    start,
                    call('●', "Bash", "kubectl -n staging scale deploy/web"),
                ),
                (start, result("deployment.apps/web scaled")),
                (start, String::new()),
                (start, "Staging web is at 3 replicas.".into()),
            ],
            Self::Docs => vec![
                (start, prompt("rebuild the docs and fix the broken links.")),
                (start, String::new()),
                (start, call('●', "Bash", "npm run docs:build")),
                (start, result("3 broken links")),
                (start, call('●', "Edit", "docs/guide/install.md")),
                (18.5, call('●', "Edit", "docs/guide/keys.md")),
                (20.0, call('●', "Bash", "npm run docs:build")),
            ],
            // These two stay off screen for the whole clip.
            Self::Search | Self::Edge => Vec::new(),
        }
    }
}

/// What the person types into `mobile-app` once it is their turn.
const REPLY: &str = "looks good. tag it and push to testflight.";
const REPLY_TYPED: (f64, f64) = (10.0, 12.0);

/// The agent, model and effort each subagent was started with.
fn runs(name: &str, role: &str) -> (&'static str, &'static str, &'static str) {
    match (name, role) {
        (_, "reviewer") => ("claude", "Opus 5.5", "max"),
        ("rate-limit" | "stripe", _) => ("codex", "gpt-5.4", "high"),
        _ => ("codex", "gpt-5.4", "medium"),
    }
}

fn bold(text: &str) -> String {
    format!("\x1b[1m{text}\x1b[0m")
}

fn dim(text: &str) -> String {
    format!("\x1b[2m{text}\x1b[0m")
}

fn color(index: u8, text: &str) -> String {
    format!("\x1b[3{index}m{text}\x1b[0m")
}

fn prompt(text: &str) -> String {
    bold(&format!("> {text}"))
}

fn call(bullet: char, tool: &str, arguments: &str) -> String {
    format!(
        "{} {}  {arguments}",
        color(2, &bullet.to_string()),
        bold(tool)
    )
}

fn result(text: &str) -> String {
    format!("  {}", dim(&format!("└ {text}")))
}

fn fleet(t: f64, slots: &[Who], resumed: Option<f64>) -> Snapshot {
    let now = activity::now();
    let coordinators = Who::ALL
        .into_iter()
        .map(|who| {
            let (index, agent, project, branch) = who.cast();
            let (status, detail, since) = who.doing(t, resumed);
            let key = who.key();
            let cwd = format!("/Users/you/code/{project}");
            let workers = who
                .subagents(t)
                .into_iter()
                .map(|(name, role, tool, waiting)| {
                    let (profile, model, effort) = runs(name, role);
                    Subagent {
                        id: format!("{key}-{name}-{role}"),
                        coordinator_key: key.clone(),
                        name: name.into(),
                        profile_id: profile.into(),
                        role: role.into(),
                        status: "running_turn".into(),
                        cwd: cwd.clone(),
                        current_tool: (!tool.is_empty()).then(|| tool.to_owned()),
                        last_line: None,
                        waiting,
                        model: Some(model.into()),
                        effort: Some(effort.into()),
                    }
                })
                .collect();
            Coordinator {
                key,
                agent,
                project: project.into(),
                cwd: PathBuf::from(&cwd),
                branch: Some(branch.into()),
                status,
                detail: detail.into(),
                since: since.map(|start| now - (t - start).max(0.0) as i64),
                session_id: None,
                viewport: slots
                    .iter()
                    .position(|shown| *shown == who)
                    .map(|slot| Viewport {
                        slot: format!("g0-{slot:02}"),
                        terminal: None,
                    }),
                running: status != Status::Saved,
                created_at: i64::from(index),
                workers,
                held_by: Vec::new(),
            }
        })
        .collect();
    Snapshot {
        coordinators,
        notices: Vec::new(),
    }
}

/// One agent's terminal at `t`: its lines, and where the cursor is.
fn pane(who: Who, t: f64, tick: usize, resumed: Option<f64>) -> Value {
    let mut lines: Vec<String> = who
        .transcript()
        .into_iter()
        .filter(|(at, _)| *at <= t)
        .map(|(_, line)| line)
        .collect();
    lines.push(String::new());
    if who.doing(t, resumed).0 == Status::Working {
        lines.push(format!(
            "{} {}",
            color(3, &SPINNER[tick % SPINNER.len()].to_string()),
            dim("Working…")
        ));
        lines.push(String::new());
    }
    let typed: String = if who == Who::Mobile && (REPLY_TYPED.0..REPLY_TYPED.1).contains(&t) {
        let share = (t - REPLY_TYPED.0) / (REPLY_TYPED.1 - REPLY_TYPED.0 - 0.4);
        let count = (share.min(1.0) * REPLY.chars().count() as f64) as usize;
        REPLY.chars().take(count).collect()
    } else {
        String::new()
    };
    let inner = PANE_COLS - 2;
    let pad = inner.saturating_sub(3 + typed.chars().count());
    lines.push(dim(&format!("╭{}╮", "─".repeat(inner))));
    let input = lines.len();
    lines.push(format!(
        "{} {} {typed}{}{}",
        dim("│"),
        bold(">"),
        " ".repeat(pad),
        dim("│")
    ));
    lines.push(dim(&format!("╰{}╯", "─".repeat(inner))));
    // A terminal shows the end of what was written.
    let hidden = lines.len().saturating_sub(PANE_ROWS);
    json!({
        "lines": lines[hidden..],
        "cursor": [input - hidden, 4 + typed.chars().count()],
    })
}

/// Splits one full frame from the renderer into its rows, keeping their styles.
fn rows(frame: &str, count: u16) -> Vec<String> {
    (1..=count)
        .map(|row| {
            let marker = format!("\x1b[{row};1H\x1b[K");
            let Some(start) = frame.find(&marker) else {
                return String::new();
            };
            let rest = &frame[start + marker.len()..];
            let end = rest
                .find(&format!("\x1b[{};1H", row + 1))
                .or_else(|| rest.find("\x1b[?2026l"))
                .unwrap_or(rest.len());
            rest[..end].to_owned()
        })
        .collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // (second, key, how it is shown). Keys are pressed in the sidebar.
    let keys = [
        (2.4, Key::Char('j'), "j"),
        (8.5, Key::Char('u'), "u"),
        (15.0, Key::Char('j'), "j"),
        (15.6, Key::Char('j'), "j"),
        // Enter opens the map of the grid; a second Enter puts it in that pane.
        (16.4, Key::Enter, "↵"),
        (17.5, Key::Enter, "↵"),
        (19.0, Key::Char('u'), "u"),
        (21.0, Key::Char('G'), "G"),
        (21.7, Key::Char('r'), "r"),
    ];
    // The person moves back to the sidebar before each run of keys.
    let back_to_sidebar = [14.4, 18.4, 20.5];

    let mut state = AppState::new(
        PathBuf::from("/Users/you/code"),
        GridLayout::Grid2x2,
        Agent::Claude,
    );
    let mut slots = vec![Who::Api, Who::Billing, Who::Mobile, Who::Infra];
    // Pane 0 is the sidebar; 1 to 4 are the grid.
    let mut focus = 0;
    let mut resumed = None;
    let mut landing: Option<(f64, Effect)> = None;
    let mut pressed: Option<(f64, &str)> = None;
    let mut frames = Vec::new();
    let mut card = Vec::new();
    let step = 1.0 / FPS as f64;
    for frame in 0..FPS * SECONDS {
        let t = frame as f64 * step;
        // Whole frames, so a time on a frame boundary is due exactly once.
        let due = |at: f64| (at * FPS as f64).ceil() as usize == frame;
        state.tick = (t / SPINNER_STEP) as usize;
        state.apply_snapshot(fleet(t, &slots, resumed));
        if back_to_sidebar.into_iter().any(due) {
            focus = 0;
        }
        for (at, key, label) in &keys {
            let (at, label) = (*at, *label);
            if !due(at) {
                continue;
            }
            pressed = Some((at, label));
            if let Some(effect) = state.handle(Event::Key(key.clone()), |_| None) {
                state.busy = Some(effect.label());
                landing = Some((at + EFFECT_DELAY, effect));
            }
        }
        if let Some((_, effect)) = landing.take_if(|(at, _)| *at <= t) {
            state.busy = None;
            match effect {
                Effect::Show(key) => {
                    if let Some(who) = Who::from_key(&key) {
                        // As the real effect does: focus it if it is on screen,
                        // take a free slot, or replace the last one. The
                        // replaced one keeps running.
                        let slot = match slots.iter().position(|shown| *shown == who) {
                            Some(slot) => slot,
                            None if slots.len() < 4 => {
                                slots.push(who);
                                slots.len() - 1
                            }
                            None => {
                                let last = slots.len() - 1;
                                slots[last] = who;
                                last
                            }
                        };
                        focus = slot + 1;
                    }
                }
                Effect::Place { key, slot } => {
                    if let Some(who) = Who::from_key(&key) {
                        match slots.iter().position(|shown| *shown == who) {
                            Some(own) => {
                                let other = slot.min(slots.len() - 1);
                                slots.swap(own, other);
                            }
                            None if slot < slots.len() => slots[slot] = who,
                            None => slots.push(who),
                        }
                    }
                }
                Effect::Retry(_) => resumed = Some(t),
                _ => {}
            }
            state.apply_snapshot(fleet(t, &slots, resumed));
        }
        if frame == CARD_FRAME {
            // The still for the social card: the same moment in a shorter pane.
            // Drawing it must not move the list for the frames that follow.
            let scroll = state.scroll;
            let mut short = Canvas::new(SIDEBAR_COLS, CARD_ROWS);
            render::render(&mut state, &mut short);
            card = rows(&short.render_diff(None), CARD_ROWS);
            state.scroll = scroll;
        }
        let mut canvas = Canvas::new(SIDEBAR_COLS, SIDEBAR_ROWS);
        render::render(&mut state, &mut canvas);
        let panes: Vec<Value> = slots
            .iter()
            .map(|who| pane(*who, t, state.tick, resumed))
            .collect();
        frames.push(json!({
            "sidebar": rows(&canvas.render_diff(None), SIDEBAR_ROWS),
            "panes": panes,
            "focus": focus,
            "key": pressed
                .filter(|(at, _)| t - at < 0.9)
                .map(|(at, label)| json!({ "label": label, "age": t - at })),
        }));
    }
    serde_json::to_writer(
        std::io::stdout().lock(),
        &json!({
            "fps": FPS,
            "sidebar": [SIDEBAR_COLS, SIDEBAR_ROWS],
            "pane": [PANE_COLS, PANE_ROWS],
            "card": card,
            "frames": frames,
        }),
    )?;
    Ok(())
}
