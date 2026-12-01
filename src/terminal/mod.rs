//! The terminal application, as far as Graveyard needs one.
//!
//! The sidebar asks a terminal for a small set of things: list its panes, focus
//! or close one, title one, and build a grid of panes beside the sidebar. That
//! is the whole [`Terminals`] trait. Ghostty is the only implementation; tests
//! use a fake. Nothing outside this module names a terminal application.

mod applescript;
pub mod ghostty;

use crate::{Result, invalid};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// One pane as its terminal application reports it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Surface {
    #[serde(rename = "terminal_key")]
    pub id: Uuid,
    pub window_id: String,
    pub tab_id: String,
    pub tab_index: u32,
    pub cwd: PathBuf,
    pub tty: String,
    pub pid: u32,
    #[serde(default)]
    pub window_title: String,
    #[serde(default)]
    pub tab_title: String,
    #[serde(default)]
    pub tab_selected: bool,
    #[serde(default, rename = "terminal_title")]
    pub title: String,
    #[serde(default)]
    pub focused: bool,
}

/// One cell of the grid beside the sidebar: where it starts and what it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GridCell {
    pub cwd: PathBuf,
    pub title: String,
    pub command: String,
}

/// A request to rebuild the grid of panes to the right of the sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grid {
    /// The sidebar pane. The grid is built in its tab and nowhere else.
    pub sidebar: Uuid,
    pub rows: u8,
    pub cols: u8,
    /// At most `rows * cols` cells, in row-major order.
    pub cells: Vec<GridCell>,
    /// Panes Graveyard created earlier that this rebuild replaces. Nothing else is closed.
    pub stale: Vec<Uuid>,
}

pub trait Terminals: Send + Sync {
    /// Every open pane.
    fn inventory(&self) -> Result<Vec<Surface>>;
    fn focus(&self, id: Uuid) -> Result<()>;
    /// Closes one pane. A pane that is already gone is not an error.
    fn close(&self, id: Uuid) -> Result<()>;
    fn set_title(&self, id: Uuid, title: &str) -> Result<()>;
    /// Builds the grid and returns the new panes in row-major order.
    fn apply_grid(&self, grid: &Grid) -> Result<Vec<Uuid>>;
    /// Moves the right edge of a pane by `points`. A positive distance widens it.
    fn resize(&self, id: Uuid, points: i32) -> Result<()>;
}

/// The terminal application this process is running in.
pub fn host() -> Result<Box<dyn Terminals>> {
    if std::env::var_os("GHOSTTY_SURFACE_ID").is_some_and(|value| !value.is_empty()) {
        return Ok(Box::new(ghostty::Ghostty::new()));
    }
    Err(invalid(
        "graveyard runs inside Ghostty. Open a Ghostty tab and run it there.",
    ))
}

/// Parses an inventory listing and rejects one that cannot be trusted.
pub fn parse_inventory(input: &str) -> Result<Vec<Surface>> {
    let mut rows: Vec<Surface> = serde_json::from_str(input)?;
    let mut seen = HashSet::new();
    for row in &mut rows {
        if !seen.insert(row.id) {
            return Err(invalid("duplicate native terminal UUID in inventory"));
        }
        if row.tty.chars().any(char::is_control)
            || (!row.tty.is_empty() && !row.tty.starts_with("/dev/"))
        {
            return Err(invalid("invalid terminal TTY"));
        }
        row.window_title.retain(|c| !c.is_control());
        row.tab_title.retain(|c| !c.is_control());
        row.title.retain(|c| !c.is_control());
    }
    Ok(rows)
}

/// The pane whose controlling terminal is `tty`. Two panes claiming one tty match nothing.
pub fn match_surface(rows: &[Surface], tty: &str) -> Result<Uuid> {
    if tty.is_empty() || matches!(tty, "?" | "??") {
        return Err(invalid("this process has no controlling terminal"));
    }
    let name = Path::new(tty)
        .file_name()
        .ok_or_else(|| invalid("invalid controlling terminal"))?;
    let matches: Vec<_> = rows
        .iter()
        .filter(|row| !row.tty.is_empty() && Path::new(&row.tty).file_name() == Some(name))
        .collect();
    match matches.as_slice() {
        [row] => Ok(row.id),
        _ => Err(invalid(
            "could not match exactly one native terminal by TTY",
        )),
    }
}

pub(crate) fn validate_grid(grid: &Grid) -> Result<()> {
    if !(1..=4).contains(&grid.rows) || !(1..=4).contains(&grid.cols) {
        return Err(invalid("grid dimensions must be between 1x1 and 4x4"));
    }
    let capacity = usize::from(grid.rows) * usize::from(grid.cols);
    if grid.cells.is_empty() || grid.cells.len() > capacity {
        return Err(invalid(format!(
            "a {}x{} grid takes 1 to {capacity} panes, got {}",
            grid.rows,
            grid.cols,
            grid.cells.len()
        )));
    }
    for cell in &grid.cells {
        let cwd = cell
            .cwd
            .to_str()
            .ok_or_else(|| invalid("working directory is not valid UTF-8"))?;
        if !cell.cwd.is_absolute() || cwd.chars().any(char::is_control) {
            return Err(invalid(
                "working directory must be an absolute path without control characters",
            ));
        }
        if cell.command.trim().is_empty()
            || cell.command.len() > 32_768
            || cell.command.chars().any(char::is_control)
        {
            return Err(invalid(
                "pane command is empty or contains control characters",
            ));
        }
        validate_title(&cell.title)?;
    }
    if grid.stale.contains(&grid.sidebar) {
        return Err(invalid("the sidebar cannot be one of the panes to replace"));
    }
    Ok(())
}

pub(crate) fn validate_title(title: &str) -> Result<()> {
    if title.len() > 256 || title.chars().any(char::is_control) {
        return Err(invalid(
            "a pane title is at most 256 characters without control characters",
        ));
    }
    Ok(())
}
