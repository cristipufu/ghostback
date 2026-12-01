//! Opt-in check that the watcher starts under launchd, using a uniquely named, temporary job.
//!
//! The job is removed when this program returns. If you interrupt it, remove the
//! job yourself: `launchctl bootout gui/$(id -u)/dev.graveyard.test.<number>`.
use graveyard::sessions::Store;
use graveyard::{Result, files, install, invalid, process};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct Job(String);
impl Drop for Job {
    fn drop(&mut self) {
        let _ = process::output(
            "/bin/launchctl",
            &["bootout", &self.0],
            Duration::from_secs(5),
        );
    }
}
fn run() -> Result<()> {
    if !cfg!(target_os = "macos") {
        return Err(invalid("launchd fixture requires macOS"));
    }
    let binary = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or_else(|| invalid("usage: launch_agent_e2e <graveyard executable>"))?
        .canonicalize()?;
    let root = tempfile::Builder::new()
        .prefix("graveyard-launchd-e2e-")
        .tempdir()?;
    let home = root.path().join("home");
    let state = root.path().join("state");
    std::fs::create_dir(&home)?;
    let label = format!(
        "dev.graveyard.test.{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    let path = std::env::var("PATH")?;
    let plist =
        install::launch_agent(&binary, &state, &home, &path).replace("dev.graveyard.agent", &label);
    let plist_path = root.path().join("helper.plist");
    files::atomic_write(&plist_path, plist.as_bytes())?;
    // SAFETY: geteuid has no arguments or side effects.
    #[cfg(unix)]
    let uid = unsafe { libc::geteuid() };
    #[cfg(not(unix))]
    let uid = 0;
    let domain = format!("gui/{uid}");
    process::output(
        "/bin/launchctl",
        &["bootstrap", &domain, &plist_path.to_string_lossy()],
        Duration::from_secs(10),
    )?;
    let _job = Job(format!("{domain}/{label}"));
    let store = Store::new(state)?;
    let started = Instant::now();
    loop {
        let health = store.health_status().unwrap_or_default();
        if health
            .get("watcher.process")
            .is_some_and(|key| graveyard::native::alive(key))
        {
            println!("PASS: the watcher started under a temporary launchd job.");
            return Ok(());
        }
        if started.elapsed() > Duration::from_secs(25) {
            return Err(invalid(format!(
                "the watcher did not start under launchd: {health:?}"
            )));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
fn main() {
    if let Err(error) = run() {
        eprintln!("launch-agent-e2e: {error}");
        std::process::exit(1);
    }
}
