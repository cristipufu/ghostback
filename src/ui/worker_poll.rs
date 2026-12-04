//! Independent, bounded acpee status reads for the live sidebar.

use super::model::Snapshot;
use crate::acpee::Subagent;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const POLL_INTERVAL: Duration = Duration::from_secs(3);
const MAX_CONCURRENT_READS: usize = 4;
const WORKERS_GRACE: Duration = Duration::from_secs(30);

type StatusRead = Option<Vec<Subagent>>;

#[derive(Default)]
struct WorkerStatus {
    rows: Vec<Subagent>,
    failing_since: Option<Instant>,
}

impl WorkerStatus {
    fn observe(&mut self, answer: StatusRead, now: Instant) {
        if let Some(rows) = answer {
            self.rows = rows;
            self.failing_since = None;
        } else {
            self.failing_since.get_or_insert(now);
        }
    }

    fn visible(&self, now: Instant) -> Option<&[Subagent]> {
        if self
            .failing_since
            .is_some_and(|since| now.duration_since(since) >= WORKERS_GRACE)
        {
            None
        } else {
            Some(&self.rows)
        }
    }
}

#[derive(Default)]
struct CoordinatorPoll {
    status: WorkerStatus,
    last_started: Option<Instant>,
    pending: Option<JoinHandle<StatusRead>>,
}

pub(super) struct WorkerPoller<F> {
    read: Arc<F>,
    stopping: Arc<AtomicBool>,
    coordinators: BTreeMap<String, CoordinatorPoll>,
    retired: BTreeMap<String, JoinHandle<StatusRead>>,
}

impl<F: Fn(&str, &AtomicBool) -> StatusRead + Send + Sync + 'static> WorkerPoller<F> {
    pub(super) fn new(read: F) -> Self {
        Self {
            read: Arc::new(read),
            stopping: Arc::default(),
            coordinators: BTreeMap::new(),
            retired: BTreeMap::new(),
        }
    }

    pub(super) fn refresh(&mut self, snapshot: &mut Snapshot, now: Instant) {
        self.coordinators.retain(|key, poll| {
            let running = snapshot.find(key).is_some_and(|row| row.running);
            if !running && let Some(job) = poll.pending.take() {
                self.retired.insert(key.clone(), job);
            }
            running
        });
        // A coordinator can disappear and return while an old read is in flight.
        // Keep ownership of that job but discard its result.
        for (_, job) in self.retired.extract_if(.., |_, job| job.is_finished()) {
            let _ = job.join();
        }

        for row in snapshot.coordinators.iter_mut().filter(|row| row.running) {
            let poll = self.coordinators.entry(row.key.clone()).or_default();
            if poll.pending.as_ref().is_some_and(|job| job.is_finished())
                && let Some(job) = poll.pending.take()
            {
                poll.status.observe(job.join().unwrap_or_default(), now);
            }
            match poll.status.visible(now) {
                Some(workers) => row.workers = workers.to_vec(),
                None => snapshot
                    .notices
                    .push(format!("{}: no answer from acpee", row.project)),
            }
        }
        self.start_due_reads(now);
    }

    fn start_due_reads(&mut self, now: Instant) {
        let pending = self
            .coordinators
            .values()
            .filter(|poll| poll.pending.is_some())
            .count()
            + self.retired.len();
        let mut due: Vec<_> = self
            .coordinators
            .iter_mut()
            .filter(|(key, poll)| {
                !self.retired.contains_key(*key)
                    && poll.pending.is_none()
                    && poll
                        .last_started
                        .is_none_or(|at| now.duration_since(at) >= POLL_INTERVAL)
            })
            .collect();
        // Oldest attempt first, including coordinators that have never had a turn.
        due.sort_by_key(|(_, poll)| poll.last_started);
        for (key, poll) in due
            .into_iter()
            .take(MAX_CONCURRENT_READS.saturating_sub(pending))
        {
            let read = Arc::clone(&self.read);
            let stopping = Arc::clone(&self.stopping);
            let key = key.clone();
            poll.last_started = Some(now);
            match thread::Builder::new()
                .name("acpee-status".into())
                .spawn(move || read(&key, &stopping))
            {
                Ok(job) => poll.pending = Some(job),
                Err(_) => poll.status.observe(None, now),
            }
        }
    }
}

impl<F> Drop for WorkerPoller<F> {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        for job in self
            .coordinators
            .values_mut()
            .filter_map(|poll| poll.pending.take())
            .chain(std::mem::take(&mut self.retired).into_values())
        {
            let _ = job.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::demo;
    use std::sync::{Mutex, mpsc};

    #[test]
    fn keeps_last_answer_through_grace_and_accepts_recovery_and_confirmed_empty() {
        let rows = demo::snapshot().coordinators.remove(1).workers;
        assert!(!rows.is_empty());
        let start = Instant::now();
        let mut status = WorkerStatus::default();
        status.observe(Some(rows.clone()), start);
        status.observe(None, start);
        let almost = start + WORKERS_GRACE - Duration::from_millis(1);
        status.observe(None, almost);
        assert_eq!(status.visible(almost), Some(rows.as_slice()));
        let expired = start + WORKERS_GRACE;
        assert_eq!(status.visible(expired), None);
        status.observe(Some(rows.clone()), expired);
        assert_eq!(status.visible(expired), Some(rows.as_slice()));
        status.observe(Some(vec![]), expired);
        assert_eq!(status.visible(expired), Some([].as_slice()));
    }

    #[test]
    fn bounds_concurrency_and_gives_unpolled_coordinators_the_next_slots() {
        let template = demo::snapshot().coordinators.remove(0);
        let mut fleet = Snapshot {
            coordinators: (0..MAX_CONCURRENT_READS + 2)
                .map(|id| {
                    let mut row = template.clone();
                    row.key = id.to_string();
                    row
                })
                .collect(),
            notices: Vec::new(),
        };
        let mut poller = WorkerPoller::new(|_, _| Some(Vec::new()));
        let start = Instant::now();
        poller.refresh(&mut fleet, start);
        assert_eq!(
            poller
                .coordinators
                .values()
                .filter(|poll| poll.pending.is_some())
                .count(),
            MAX_CONCURRENT_READS
        );
        while poller
            .coordinators
            .values()
            .filter_map(|poll| poll.pending.as_ref())
            .any(|job| !job.is_finished())
        {
            assert!(start.elapsed() < Duration::from_secs(3));
            thread::sleep(Duration::from_millis(5));
        }
        let next = start + POLL_INTERVAL;
        poller.refresh(&mut fleet, next);
        for id in MAX_CONCURRENT_READS..fleet.coordinators.len() {
            assert_eq!(
                poller.coordinators[&id.to_string()].last_started,
                Some(next)
            );
        }
    }

    #[test]
    fn healthy_rows_arrive_while_a_peer_is_blocked_and_retired_results_are_discarded() {
        let mut fleet = demo::snapshot();
        fleet.coordinators.truncate(2);
        let rows = std::mem::take(&mut fleet.coordinators[1].workers);
        let slow = fleet.coordinators[0].key.clone();
        let slow_key = slow.clone();
        let (release, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let mut poller = WorkerPoller::new(move |key, _| {
            if key == slow_key {
                gate.lock()
                    .ok()?
                    .recv_timeout(Duration::from_secs(5))
                    .ok()?;
            }
            Some(rows.clone())
        });
        let start = Instant::now();
        poller.refresh(&mut fleet, start);
        while fleet.coordinators[1].workers.is_empty() {
            assert!(
                start.elapsed() < Duration::from_secs(4),
                "healthy poll blocked by its peer"
            );
            thread::sleep(Duration::from_millis(5));
            poller.refresh(&mut fleet, start);
        }
        assert!(fleet.coordinators[0].workers.is_empty());
        fleet.coordinators[0].running = false;
        poller.refresh(&mut fleet, start);
        assert!(!poller.coordinators.contains_key(&slow));
        fleet.coordinators[0].running = true;
        poller.refresh(&mut fleet, start);
        assert!(poller.coordinators[&slow].pending.is_none());
        assert!(release.send(()).is_ok());
        while poller.retired.contains_key(&slow) {
            assert!(start.elapsed() < Duration::from_secs(4));
            thread::sleep(Duration::from_millis(5));
            poller.refresh(&mut fleet, start);
        }
        assert!(fleet.coordinators[0].workers.is_empty());
        drop(release);
        drop(poller);
    }
}
