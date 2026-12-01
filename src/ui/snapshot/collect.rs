//! The only snapshot reader of the published catalog and process tree.
use std::collections::HashMap;

use crate::Result;
use crate::macos;
use crate::runtime;
use crate::sessions::Store;

use super::Activity;
use super::FleetItem;
use super::FleetSnapshot;
use super::build_snapshot_inner;

pub fn collect_snapshot(store: &Store, self_key: Option<&str>) -> Result<FleetSnapshot> {
    collect_snapshot_with_tty(store, self_key, None)
}

pub fn collect_snapshot_with_tty(
    store: &Store,
    self_key: Option<&str>,
    self_tty: Option<&str>,
) -> Result<FleetSnapshot> {
    let bindings = store
        .bindings()
        .unwrap_or_default()
        .into_iter()
        .filter(|binding| {
            crate::enroll::is_enrolled(&store.directory, &binding.session.terminal_key)
        })
        .collect();
    let health = store.health_status().unwrap_or_default();
    let tasks = runtime::list_tasks(store).unwrap_or_default();
    let live_ptys = runtime::list_live_ptys(&store.directory);
    let live_viewports = runtime::list_live_viewports(&store.directory);
    let published = crate::catalog::load(&store.directory);
    let (terminals, ghostty_online, ghostty_error, resolved_self) = match published {
        Some(terminals) => {
            let resolved_self = self_key.map(str::to_owned).or_else(|| {
                self_tty
                    .and_then(|tty| macos::match_terminal(&terminals, tty).ok())
                    .map(|uuid| uuid.to_string())
            });
            (terminals, true, None, resolved_self)
        }
        None => (
            Vec::new(),
            false,
            Some("waiting for catalog".into()),
            self_key.map(str::to_owned),
        ),
    };
    let children = if terminals.is_empty() && live_ptys.is_empty() {
        HashMap::new()
    } else {
        crate::catalog::load_processes(&store.directory)
    };
    let mut snap = build_snapshot_inner(
        terminals,
        bindings,
        &health,
        resolved_self.as_deref(),
        ghostty_online,
        ghostty_error,
        live_ptys,
        live_viewports,
        &children,
    );
    snap.tasks = tasks;
    let mut snap = present_owned(snap);
    let keys: Vec<String> = snap
        .items
        .iter()
        .filter(|item| !item.is_self_ui && item.agent.is_some())
        .map(|item| item.binding_key().to_owned())
        .collect();
    snap.workers = crate::acpee::load_workers(&store.directory, &keys);
    Ok(snap)
}

/// Enrolled agents stay. The fleet pane stays so docking and the grid can find
/// this window; the card list hides it and it does not change the counts.
fn present_owned(mut snap: FleetSnapshot) -> FleetSnapshot {
    snap.items
        .retain(|item| item.is_self_ui || item.agent.is_some());
    snap.working_count = count_owned(&snap.items, Activity::Working);
    snap.waiting_count = count_owned(&snap.items, Activity::Waiting);
    snap.attention_count = count_owned(&snap.items, Activity::Attention);
    snap.shell_count = count_owned(&snap.items, Activity::Shell);
    snap.saved_count = count_owned(&snap.items, Activity::Saved);
    snap.hidden_count = snap
        .items
        .iter()
        .filter(|item| !item.is_self_ui && item.is_hidden)
        .count();
    snap
}

fn count_owned(items: &[FleetItem], activity: Activity) -> usize {
    items
        .iter()
        .filter(|item| !item.is_self_ui && item.activity == activity)
        .count()
}
