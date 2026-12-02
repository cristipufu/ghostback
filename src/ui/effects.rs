//! Carrying out what the person asked for.
//!
//! Effects run on a worker thread, so the sidebar keeps painting while a pane is
//! created or a host starts. Each effect names its target by session key and
//! reaches the terminal only through [`Terminals`]. A step that fails is reported
//! in the outcome; nothing is skipped silently.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use uuid::Uuid;

use super::state::{Effect, GridLayout, LaunchRequest};
use crate::runtime::{self, Handed, Launch, Resumed, Shell, ViewportBinding};
use crate::sessions::{Agent, Store};
use crate::terminal::{Grid, GridCell, Surface, Terminals, match_surface};
use crate::{Result, acpee, activity, enroll, invalid, native, watch};

/// What the worker needs to act: the store, this executable, and the terminal.
pub struct Context {
    pub store: Store,
    pub exe: PathBuf,
    pub terminals: Arc<dyn Terminals>,
    /// The shell coordinators are started under.
    pub shell: Shell,
    /// Finds a compatible acpee. A field, so a test never depends on what is installed.
    pub find_acpee: fn() -> Option<PathBuf>,
    /// Installs acpee when the person agreed to.
    pub install_acpee: fn() -> Result<PathBuf>,
    /// Ends what acpee runs for a coordinator that is closed.
    pub retire_acpee: fn(&Path) -> acpee::Retired,
    /// Asks acpee what closing a coordinator would discard.
    pub preview_acpee: fn(&Path) -> Option<acpee::Teardown>,
    /// The controlling terminal of the sidebar process.
    pub tty: Option<String>,
    /// The last pane inventory, shared with the refresh thread.
    pub surfaces: Mutex<Vec<Surface>>,
    /// The pane the sidebar runs in, once the inventory has shown it.
    pub sidebar: Mutex<Option<Uuid>>,
    /// How many columns the sidebar's own pane has right now.
    pub width: fn() -> Option<u16>,
}

/// What an effect did, for the interface to show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub message: Option<String>,
    pub error: bool,
    /// Select this coordinator.
    pub select: Option<String>,
    /// The grid layout to go back to, after a change of layout that failed.
    pub layout: Option<GridLayout>,
    /// The launch needs acpee, which is not installed. Ask before installing.
    pub needs_acpee: Option<LaunchRequest>,
}

impl Outcome {
    fn say(message: impl Into<String>) -> Self {
        Self {
            message: Some(message.into()),
            ..Self::default()
        }
    }

    fn fail(error: impl std::fmt::Display) -> Self {
        Self {
            message: Some(error.to_string()),
            error: true,
            ..Self::default()
        }
    }
}

impl Context {
    pub fn new(
        store: Store,
        exe: PathBuf,
        terminals: Arc<dyn Terminals>,
        tty: Option<String>,
    ) -> Self {
        Self {
            store,
            exe,
            terminals,
            shell: Shell::login(),
            find_acpee: acpee::find,
            install_acpee: acpee::install,
            retire_acpee: acpee::retire,
            preview_acpee: acpee::preview,
            tty,
            surfaces: Mutex::new(Vec::new()),
            sidebar: Mutex::new(None),
            width: own_width,
        }
    }

    fn state_dir(&self) -> &Path {
        &self.store.directory
    }

    pub fn surfaces(&self) -> Vec<Surface> {
        self.surfaces
            .lock()
            .map(|surfaces| surfaces.clone())
            .unwrap_or_default()
    }

    /// Takes a fresh inventory and finds the sidebar's own pane in it.
    pub fn refresh_surfaces(&self) -> Result<Vec<Surface>> {
        let surfaces = self.terminals.inventory()?;
        if let Some(id) = self
            .tty
            .as_deref()
            .and_then(|tty| match_surface(&surfaces, tty).ok())
            && let Ok(mut sidebar) = self.sidebar.lock()
        {
            *sidebar = Some(id);
        }
        if let Ok(mut shared) = self.surfaces.lock() {
            shared.clone_from(&surfaces);
        }
        Ok(surfaces)
    }

    /// The sidebar's pane. Without it nothing is arranged: guessing a pane could
    /// close or split one that is not Graveyard's.
    fn sidebar(&self) -> Result<Uuid> {
        self.sidebar.lock().ok().and_then(|id| *id).ok_or_else(|| {
            invalid("this pane is not in the terminal's list yet. Wait a moment, then try again.")
        })
    }

    fn label(&self, key: &str) -> String {
        runtime::live_pty(self.state_dir(), key)
            .map(|meta| meta.label)
            .filter(|label| !label.is_empty())
            .or_else(|| Launch::load(self.state_dir(), key).map(|launch| launch.label()))
            .unwrap_or_else(|| "session".into())
    }
}

/// The columns of this process's own terminal.
fn own_width() -> Option<u16> {
    let mut size = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCGWINSZ writes only into the stack-allocated winsize.
    let ok = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut size) } == 0;
    (ok && size.ws_col > 0).then_some(size.ws_col)
}

/// The width the sidebar is drawn for.
const SIDEBAR_COLUMNS: u16 = 34;

/// Brings the sidebar back to its own width after the grid was rebuilt.
///
/// The terminal sizes new splits by its own rules, and the result differs from
/// one layout to the next. So the width is measured and corrected, and each
/// correction teaches how far one column is. A few rounds at most; a terminal
/// that does not move the edge is left as it is.
fn fit_sidebar(ctx: &Context, sidebar: Uuid) {
    // Points per column: a first guess for a 14 point monospace font.
    let mut per_column = 8.4_f64;
    for _ in 0..4 {
        let Some(now) = (ctx.width)() else {
            return;
        };
        let extra = i32::from(now) - i32::from(SIDEBAR_COLUMNS);
        if extra.abs() <= 1 {
            return;
        }
        let points = (f64::from(extra) * per_column).round() as i32;
        if points == 0 || ctx.terminals.resize(sidebar, -points).is_err() {
            return;
        }
        std::thread::sleep(Duration::from_millis(140));
        let Some(after) = (ctx.width)() else {
            return;
        };
        let moved = i32::from(now) - i32::from(after);
        if moved == 0 || moved.signum() != extra.signum() {
            return;
        }
        per_column = (f64::from(points) / f64::from(moved)).clamp(3.0, 40.0);
    }
}

/// The pane a viewport client runs in, matched by its controlling terminal.
fn pane_of(viewport: &ViewportBinding, surfaces: &[Surface]) -> Option<Uuid> {
    let tty = Path::new(&viewport.viewport_tty).file_name()?;
    let mut matches = surfaces
        .iter()
        .filter(|surface| Path::new(&surface.tty).file_name() == Some(tty));
    match (matches.next(), matches.next()) {
        (Some(surface), None) => Some(surface.id),
        _ => None,
    }
}

fn viewport_of(viewports: &[ViewportBinding], key: &str) -> Option<ViewportBinding> {
    viewports
        .iter()
        .find(|viewport| viewport.pty_id.eq_ignore_ascii_case(key))
        .cloned()
}

/// Rebuilds the grid so it shows `keys`, in that order, and nothing else.
fn arrange(ctx: &Context, layout: GridLayout, keys: &[String]) -> Result<()> {
    let state_dir = ctx.state_dir();
    let surfaces = ctx.refresh_surfaces()?;
    let sidebar = ctx.sidebar()?;
    let (rows, cols) = layout.dimensions();
    let shown: Vec<&String> = keys
        .iter()
        .filter(|key| runtime::live_pty(state_dir, key).is_some())
        .take(layout.cells())
        .collect();
    let previous = runtime::list_live_viewports(state_dir);
    let stale: Vec<Uuid> = previous
        .iter()
        .filter_map(|viewport| pane_of(viewport, &surfaces))
        .filter(|pane| *pane != sidebar)
        .collect();
    // Slot ids sort in row-major order, and a newer grid sorts after an older one.
    let generation = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    let mut slots = Vec::with_capacity(shown.len());
    let mut cells = Vec::with_capacity(shown.len());
    for (index, key) in shown.iter().enumerate() {
        let slot = format!("g{generation:013x}-{index:02}");
        let meta = runtime::live_pty(state_dir, key)
            .ok_or_else(|| invalid("a session ended while the grid was being built"))?;
        cells.push(GridCell {
            cwd: meta.cwd,
            title: meta.label,
            command: runtime::attach_command(&ctx.exe, state_dir, key, &slot),
        });
        slots.push((slot, *key));
    }
    let grid = Grid {
        sidebar,
        rows,
        cols,
        cells,
        stale,
    };
    // Nothing is closed until the new grid is known to be one the terminal can build.
    if !grid.cells.is_empty() {
        crate::terminal::validate_grid(&grid)?;
    }
    if runtime::close_all_viewports(state_dir)? > 0 {
        // Give the old viewport clients a moment to leave their panes.
        std::thread::sleep(Duration::from_millis(80));
    }
    if grid.cells.is_empty() {
        for pane in grid.stale {
            ctx.terminals.close(pane)?;
        }
        return Ok(());
    }
    for (slot, key) in &slots {
        runtime::reserve_viewport(state_dir, slot, key)?;
    }
    if let Err(error) = ctx.terminals.apply_grid(&grid) {
        // The reservations name panes that were never made.
        for (slot, _) in &slots {
            runtime::pty::remove_viewport(state_dir, slot);
        }
        return Err(invalid(format!(
            "the grid could not be rebuilt, so no pane is shown. Every session is still running; press m to try again. ({error})"
        )));
    }
    fit_sidebar(ctx, grid.sidebar);
    let _ = ctx.refresh_surfaces();
    Ok(())
}

/// Session keys on screen, in slot order.
fn shown_keys(ctx: &Context) -> Vec<String> {
    runtime::list_live_viewports(ctx.state_dir())
        .into_iter()
        .map(|viewport| viewport.pty_id)
        .filter(|key| runtime::live_pty(ctx.state_dir(), key).is_some())
        .collect()
}

fn pane_for_key(ctx: &Context, key: &str) -> Result<Option<Uuid>> {
    let Some(viewport) = viewport_of(&runtime::list_live_viewports(ctx.state_dir()), key) else {
        return Ok(None);
    };
    if let Some(pane) = pane_of(&viewport, &ctx.surfaces()) {
        return Ok(Some(pane));
    }
    Ok(pane_of(&viewport, &ctx.refresh_surfaces()?))
}

/// Retitles the pane of a slot after its content changed. The title is cosmetic,
/// so a failure is returned as a note rather than failing the move.
fn retitle(ctx: &Context, slot: &ViewportBinding, key: &str) -> Option<String> {
    let pane = pane_of(slot, &ctx.surfaces())?;
    ctx.terminals
        .set_title(pane, &ctx.label(key))
        .err()
        .map(|error| format!("the pane title was not updated: {error}"))
}

fn show(ctx: &Context, layout: GridLayout, key: &str) -> Result<Outcome> {
    let state_dir = ctx.state_dir();
    if runtime::live_pty(state_dir, key).is_none() {
        return Err(invalid("it is not running. r resumes it."));
    }
    if let Some(pane) = pane_for_key(ctx, key)? {
        ctx.terminals.focus(pane)?;
        return Ok(Outcome::default());
    }
    let viewports = runtime::list_live_viewports(state_dir);
    if viewport_of(&viewports, key).is_some() {
        return Err(invalid(
            "its pane has not appeared yet. Try again in a moment.",
        ));
    }
    if viewports.len() < layout.cells() {
        let mut keys = shown_keys(ctx);
        keys.push(key.to_owned());
        arrange(ctx, layout, &keys)?;
        return Ok(Outcome::default());
    }
    // The grid is full: the last slot shows this one instead. What it showed keeps running.
    let Some(target) = viewports.last() else {
        return Err(invalid("the grid has no slot to show it in"));
    };
    let displaced = ctx.label(&target.pty_id);
    runtime::reassign_viewport(state_dir, &target.slot_id, key)?;
    let note = retitle(ctx, target, key);
    Ok(Outcome {
        message: Some(note.unwrap_or_else(|| format!("{displaced} is hidden and still running"))),
        ..Outcome::default()
    })
}

fn place(ctx: &Context, layout: GridLayout, key: &str, slot: usize) -> Result<Outcome> {
    let state_dir = ctx.state_dir();
    if runtime::live_pty(state_dir, key).is_none() {
        return Err(invalid("it is not running. r resumes it."));
    }
    let viewports = runtime::list_live_viewports(state_dir);
    let Some(target) = viewports.get(slot) else {
        // The slot exists in the layout but has no pane yet.
        return show(ctx, layout, key);
    };
    if target.pty_id.eq_ignore_ascii_case(key) {
        return Ok(Outcome::say(format!("already in slot {}", slot + 1)));
    }
    let note = match viewport_of(&viewports, key) {
        Some(own) => {
            runtime::swap_viewports(state_dir, &own.slot_id, &target.slot_id)?;
            retitle(ctx, target, key).or_else(|| retitle(ctx, &own, &target.pty_id))
        }
        None => {
            runtime::reassign_viewport(state_dir, &target.slot_id, key)?;
            retitle(ctx, target, key)
        }
    };
    Ok(Outcome {
        message: note,
        ..Outcome::default()
    })
}

fn hide(ctx: &Context, key: &str) -> Result<Outcome> {
    let pane = pane_for_key(ctx, key)?;
    if runtime::detach_pty(ctx.state_dir(), key)? == 0 {
        return Ok(Outcome::say("already hidden"));
    }
    if let Some(pane) = pane {
        std::thread::sleep(Duration::from_millis(60));
        ctx.terminals.close(pane)?;
    }
    Ok(Outcome::say(format!(
        "{} is hidden and still running",
        ctx.label(key)
    )))
}

fn close(ctx: &Context, key: &str) -> Result<Outcome> {
    let state_dir = ctx.state_dir();
    let label = ctx.label(key);
    let pane = pane_for_key(ctx, key).ok().flatten();
    // Retire first: once the processes are gone the row must not look resumable.
    ctx.store.close(key, "Closed from the sidebar.")?;
    // The agent goes before its subagents. While it runs it can call acpee
    // again, and a daemon it restarted would be left in a deleted directory.
    let stopped = runtime::kill_pty(state_dir, key);
    let pane_error = pane.and_then(|pane| ctx.terminals.close(pane).err());
    // acpee made the subagents and their worktrees, so acpee removes them.
    let acpee = match runtime::coordinator_dir(state_dir, key) {
        Ok(dir) => (ctx.retire_acpee)(&dir),
        Err(error) => acpee::Retired {
            problem: Some(error.to_string()),
            ..acpee::Retired::default()
        },
    };
    let stopped = match stopped {
        Ok(stopped) => stopped,
        Err(error) => {
            return Ok(Outcome::fail(format!(
                "{label} could not be stopped: {error}. It is retired and will not be resumed."
            )));
        }
    };
    let gone = stopped.exited || !stopped.was_running;
    if gone {
        enroll::forget(state_dir, key);
        activity::forget(state_dir, key);
        runtime::resume::clear_exit(state_dir, key);
        // The directory goes only when acpee says nothing of its own is left
        // in it. A worktree acpee kept is someone's work.
        if acpee.removable {
            runtime::launch::remove(state_dir, key);
        }
    }
    if !gone {
        return Ok(Outcome::fail(format!(
            "{label}: its session host did not exit. It is retired and will not be resumed."
        )));
    }
    if let Some(problem) = acpee.problem {
        // Whatever is still on disk stays in the coordinator's directory.
        return Ok(Outcome::fail(format!("closed {label}. {problem}")));
    }
    if let Some(error) = pane_error {
        return Ok(Outcome::fail(format!(
            "closed {label}. Its pane could not be closed: {error}"
        )));
    }
    Ok(Outcome::say(match acpee.kept_branches.len() {
        0 => format!("closed {label}"),
        1 => format!("closed {label}. 1 branch kept"),
        kept => format!("closed {label}. {kept} branches kept"),
    }))
}

/// What closing this coordinator would discard, as far as acpee can say.
/// Nothing is changed. It is slow on a busy machine, so it never runs on the
/// worker that carries out effects.
pub fn preview(ctx: &Context, key: &str) -> Option<acpee::Teardown> {
    let dir = runtime::coordinator_dir(ctx.state_dir(), key).ok()?;
    (ctx.preview_acpee)(&dir)
}

/// Coordinators with a running host, in launch order.
fn running_keys(ctx: &Context) -> Vec<String> {
    runtime::list_live_ptys(ctx.state_dir())
        .into_iter()
        .map(|meta| meta.pty_id)
        .filter(|key| enroll::is_enrolled(ctx.state_dir(), key))
        .collect()
}

fn grid(ctx: &Context, layout: GridLayout) -> Result<Outcome> {
    // What is on screen keeps its place; the rest fill the remaining slots.
    let mut keys = shown_keys(ctx);
    for key in running_keys(ctx) {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    let running = keys.len();
    if running > 0 {
        arrange(ctx, layout, &keys)?;
    }
    let hidden = running.saturating_sub(layout.cells());
    Ok(Outcome {
        message: Some(if hidden == 0 {
            format!("grid {}", layout.label())
        } else {
            format!(
                "grid {} · {hidden} hidden and still running",
                layout.label()
            )
        }),
        ..Outcome::default()
    })
}

fn launch(
    ctx: &Context,
    layout: GridLayout,
    request: &LaunchRequest,
    acpee: &Path,
) -> Result<Outcome> {
    let state_dir = ctx.state_dir();
    let key = runtime::new_session_key();
    let launch = Launch::new(key.clone(), request.agent, request.cwd.clone());
    let started = launch
        .prepare(state_dir, acpee)
        .and_then(|()| enroll::enroll(state_dir, &key))
        .and_then(|()| launch.command(state_dir, acpee, None, None, &ctx.shell))
        .and_then(|command| {
            runtime::spawn_host(
                &ctx.exe,
                state_dir,
                &key,
                &launch.cwd,
                &launch.label(),
                Some(&command),
            )
        });
    if let Err(error) = started {
        // Nothing is running, so leave nothing behind that looks like a session.
        enroll::forget(state_dir, &key);
        runtime::launch::remove(state_dir, &key);
        return Err(error);
    }
    watch::request_scan(state_dir);
    // The session is running either way; a pane that could not be made is reported.
    let unshown = show(ctx, layout, &key).err().map(|error| {
        format!(
            "{} started, but could not be shown: {error}",
            request.agent.name()
        )
    });
    Ok(Outcome {
        error: unshown.is_some(),
        message: unshown,
        select: Some(key),
        ..Outcome::default()
    })
}

fn retry(ctx: &Context, key: &str) -> Result<Outcome> {
    let acpee = (ctx.find_acpee)().ok_or_else(|| {
        invalid("acpee 0.1.1 or newer is required to resume. Press n once to install it.")
    })?;
    let binding = ctx
        .store
        .binding(key)?
        .ok_or_else(|| invalid("there is no saved conversation for it"))?;
    Ok(
        match runtime::retry(&ctx.store, &ctx.exe, &acpee, &ctx.shell, &binding)? {
            Resumed::Launched(_) => {
                watch::request_scan(ctx.state_dir());
                Outcome {
                    message: Some(format!("resuming {}", ctx.label(key))),
                    select: Some(key.to_owned()),
                    ..Outcome::default()
                }
            }
            Resumed::Skipped(reason) => Outcome::fail(reason),
        },
    )
}

/// Drops the records of this session's viewports. They are called for when
/// their clients are gone: a record left behind would pass for a pane that
/// still shows the session, and the session would not be shown again.
fn forget_viewports(ctx: &Context, key: &str) {
    for viewport in runtime::list_live_viewports(ctx.state_dir()) {
        if viewport.pty_id.eq_ignore_ascii_case(key) {
            runtime::pty::remove_viewport(ctx.state_dir(), &viewport.slot_id);
        }
    }
}

/// Hands a coordinator to another agent. The runtime does the hand-over; what
/// is done here is to keep the session in its pane.
fn hand_over(ctx: &Context, layout: GridLayout, key: &str, to: Agent) -> Result<Outcome> {
    let acpee = (ctx.find_acpee)().ok_or_else(|| {
        invalid(
            "acpee 0.1.1 or newer is required to hand a session over. Press n once to install it.",
        )
    })?;
    let label = ctx.label(key);
    let pane = pane_for_key(ctx, key)?;
    let handed = runtime::hand_over(&ctx.store, &ctx.exe, &acpee, &ctx.shell, key, to)?;
    // A viewport of this build waits in its pane for the new host. One that an
    // older build started left when the old host ended, and so did every
    // viewport when no new host came. Its pane shows nothing any more.
    let orphaned = pane.filter(|_| !runtime::is_shown(ctx.state_dir(), key));
    if let Some(pane) = orphaned {
        forget_viewports(ctx, key);
        let _ = ctx.terminals.close(pane);
    }
    match handed {
        Handed::Refused(reason) => Ok(Outcome::fail(format!("{label}: {reason}"))),
        Handed::Started(_) => {
            watch::request_scan(ctx.state_dir());
            let unshown = orphaned
                .and_then(|_| show(ctx, layout, key).err())
                .map(|error| format!("{to} took over {label}, but it could not be shown: {error}"));
            Ok(Outcome {
                error: unshown.is_some(),
                message: Some(unshown.unwrap_or_else(|| format!("handing {label} to {to}"))),
                select: Some(key.to_owned()),
                ..Outcome::default()
            })
        }
    }
}

/// Carries out one effect and reports what happened.
pub fn execute(ctx: &Context, layout: GridLayout, effect: &Effect) -> Outcome {
    let result = match effect {
        Effect::Launch(request) => match (ctx.find_acpee)() {
            Some(acpee) => launch(ctx, layout, request, &acpee),
            None => Ok(Outcome {
                needs_acpee: Some(request.clone()),
                ..Outcome::default()
            }),
        },
        Effect::InstallThenLaunch(request) => {
            (ctx.install_acpee)().and_then(|acpee| launch(ctx, layout, request, &acpee))
        }
        Effect::Show(key) => show(ctx, layout, key),
        Effect::Place { key, slot } => place(ctx, layout, key, *slot),
        Effect::Hide(key) => hide(ctx, key),
        Effect::Close(key) => close(ctx, key),
        // The interface already shows the new size. If the panes could not be
        // rebuilt for it, it goes back to the size they still have.
        Effect::Grid(wanted) => {
            return grid(ctx, *wanted).unwrap_or_else(|error| Outcome {
                layout: Some(layout),
                ..Outcome::fail(error)
            });
        }
        Effect::Retry(key) => retry(ctx, key),
        Effect::HandOver { key, to } => hand_over(ctx, layout, key, *to),
    };
    result.unwrap_or_else(Outcome::fail)
}

/// What the sidebar does once when it opens: find its own pane, make sure the
/// watcher runs, and bring back coordinators that did not survive a restart.
pub fn startup(ctx: &Context) -> Outcome {
    let state_dir = ctx.state_dir();
    let mut problems = Vec::new();
    if let Err(error) = ctx.refresh_surfaces() {
        problems.push(error.to_string());
    }
    let watcher_alive = ctx
        .store
        .health_status()
        .ok()
        .and_then(|health| health.get("watcher.process").cloned())
        .is_some_and(|key| native::alive(&key));
    if let Ok(home) = crate::runtime_env::home()
        && let Err(error) = crate::install::ensure_watcher(&home, state_dir, watcher_alive)
    {
        problems.push(format!("the watcher could not be started: {error}"));
    }
    let saved = runtime::resumable(&ctx.store).unwrap_or_default();
    let mut resumed = 0;
    if !saved.is_empty() {
        match (ctx.find_acpee)() {
            Some(acpee) => {
                for binding in &saved {
                    match runtime::resume(&ctx.store, &ctx.exe, &acpee, &ctx.shell, binding) {
                        Ok(Resumed::Launched(_)) => resumed += 1,
                        Ok(Resumed::Skipped(_)) => {}
                        Err(error) => problems.push(error.to_string()),
                    }
                }
            }
            None => problems.push(format!(
                "{} saved coordinator(s) need acpee 0.1.1 or newer to resume",
                saved.len()
            )),
        }
    }
    if resumed > 0 {
        watch::request_scan(state_dir);
    }
    match (problems.is_empty(), resumed) {
        (true, 0) => Outcome::default(),
        (true, count) => Outcome::say(format!("resuming {count} coordinator(s)")),
        (false, _) => Outcome::fail(problems.join(" · ")),
    }
}
