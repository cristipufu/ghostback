//! Coordinator sessions: launch commands, detachable pty hosting, and resume.

pub mod handover;
pub mod launch;
pub mod pty;
pub mod resume;

pub use handover::{Handed, hand_over};
pub use launch::{Launch, ResumeTarget, Shell, coordinator_dir};
pub use pty::{
    PtyMeta, Stopped, ViewportBinding, attach_command, close_all_viewports, close_viewport,
    detach_pty, is_shown, kill_pty, list_live_ptys, list_live_viewports, live_pty,
    reassign_viewport, reserve_viewport, restart_settled, run_attach, run_host, spawn_host,
    stop_for_replacement, swap_viewports, sweep_sockets,
};
pub use resume::{Resumed, resumable, resume, retry};

use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static SEQUENCE: AtomicU64 = AtomicU64::new(1);

/// Sixteen bytes from the operating system. The fallback mixes time, pid and a
/// counter; it is only reached if `/dev/urandom` cannot be read.
fn random_bytes() -> [u8; 16] {
    let mut bytes = [0u8; 16];
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut bytes))
        .is_ok()
    {
        return bytes;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or(0);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let high = nanos
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(u64::from(std::process::id()).rotate_left(21));
    let low = nanos
        .rotate_left(31)
        .wrapping_mul(0xBF58_476D_1CE4_E5B9)
        .wrapping_add(sequence);
    bytes[..8].copy_from_slice(&high.to_be_bytes());
    bytes[8..].copy_from_slice(&low.to_be_bytes());
    bytes
}

/// A new session key: a random version 4 UUID. It names the pty host, the
/// saved binding, and the coordinator's private directory.
pub fn new_session_key() -> String {
    let mut bytes = random_bytes();
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    uuid::Uuid::from_bytes(bytes).to_string()
}

/// A new viewport slot id.
pub fn new_slot_id() -> String {
    let bytes = random_bytes();
    let mut id = String::from("vp-");
    for byte in &bytes[..6] {
        id.push_str(&format!("{byte:02x}"));
    }
    id
}
