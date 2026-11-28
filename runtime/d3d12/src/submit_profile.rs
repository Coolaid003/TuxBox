//! CPU time spent submitting guest work, per queue type, for finding where a
//! slow frame waits. `TUXBOX_SUBMIT_PROFILE=1` turns it on; with `TUXBOX_LOG`
//! set, a summary of the last window is logged about every 5 s.
use std::fmt::Write;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// Where a submitting thread spends its time.
#[derive(Clone, Copy)]
pub(crate) enum Stage {
    /// A whole `ExecuteCommandLists` call.
    Batch,
    /// Waiting for the queue's submission lock.
    Lock,
    /// Pinning each list's descriptor leases.
    Pin,
    /// Settling placement dependencies before the host submit.
    Placement,
    /// Host `ExecuteCommandLists` with its label-wait splits.
    Host,
    /// Handing pinned descriptor tables to the retire fence.
    Commit,
    /// The time between one batch returning and the next arriving.
    Gap,
    /// A title `Signal` or `Wait` on the queue, including its lock.
    Fence,
}

const STAGES: usize = 8;
const NAMES: [&str; STAGES] = [
    "batch",
    "lock",
    "pin",
    "placement",
    "host",
    "commit",
    "gap",
    "fence",
];
/// Queue types by `D3D12_COMMAND_LIST_TYPE`: direct 0, compute 2, copy 3.
const QUEUES: [(usize, &str); 3] = [(0, "direct"), (2, "compute"), (3, "copy")];
const WINDOW_NS: u64 = 5_000_000_000;

#[derive(Default)]
struct Cell {
    count: AtomicU64,
    total: AtomicU64,
    max: AtomicU64,
}

#[derive(Default)]
pub(crate) struct Profile {
    cells: [[Cell; STAGES]; 4],
    lists: [AtomicU64; 4],
    last_end: [AtomicU64; 4],
    window_start: AtomicU64,
}

impl Profile {
    pub(crate) fn record(&self, queue: i32, stage: Stage, ns: u64) {
        let cell = &self.cells[queue as usize & 3][stage as usize];
        cell.count.fetch_add(1, Ordering::Relaxed);
        cell.total.fetch_add(ns, Ordering::Relaxed);
        cell.max.fetch_max(ns, Ordering::Relaxed);
    }

    /// Notes a batch arriving at `now`, and the gap since the last one ended.
    pub(crate) fn batch_start(&self, queue: i32, lists: u32, now: u64) {
        let slot = queue as usize & 3;
        self.lists[slot].fetch_add(lists.into(), Ordering::Relaxed);
        let last = self.last_end[slot].load(Ordering::Relaxed);
        if last != 0 && now > last {
            self.record(queue, Stage::Gap, now - last);
        }
    }

    pub(crate) fn batch_end(&self, queue: i32, now: u64) {
        self.last_end[queue as usize & 3].store(now, Ordering::Relaxed);
    }

    /// One summary line per active queue for the window ending at `now`, once
    /// it is `WINDOW_NS` old. Wine truncates long debug strings, so each queue
    /// gets its own line. Only one caller gets each window; its counters
    /// restart at zero.
    pub(crate) fn take_window(&self, now: u64) -> Option<Vec<String>> {
        let start = self.window_start.load(Ordering::Relaxed);
        if start == 0 {
            let _ = self.window_start.compare_exchange(
                0,
                now.max(1),
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
            return None;
        }
        if now.saturating_sub(start) < WINDOW_NS
            || self
                .window_start
                .compare_exchange(start, now, Ordering::Relaxed, Ordering::Relaxed)
                .is_err()
        {
            return None;
        }
        let window = (now - start) as f64 * 1e-9;
        let mut lines = Vec::new();
        for (slot, name) in QUEUES {
            let lists = self.lists[slot].swap(0, Ordering::Relaxed);
            let taken: Vec<_> = self.cells[slot]
                .iter()
                .map(|cell| {
                    (
                        cell.count.swap(0, Ordering::Relaxed),
                        cell.total.swap(0, Ordering::Relaxed),
                        cell.max.swap(0, Ordering::Relaxed),
                    )
                })
                .collect();
            if taken.iter().all(|&(count, ..)| count == 0) {
                continue;
            }
            let mut line = format!("submit profile {window:.1}s {name}: lists={lists}");
            for (stage, (count, total, max)) in taken.into_iter().enumerate() {
                if count != 0 {
                    let _ = write!(
                        line,
                        " {}={}x/{:.3}ms/max{:.3}ms",
                        NAMES[stage],
                        count,
                        total as f64 * 1e-6,
                        max as f64 * 1e-6
                    );
                }
            }
            lines.push(line);
        }
        Some(lines)
    }
}

static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);
static PROFILE: LazyLock<Profile> = LazyLock::new(Profile::default);

pub(crate) fn enabled() -> bool {
    static ENABLED: LazyLock<bool> =
        LazyLock::new(|| std::env::var_os("TUXBOX_SUBMIT_PROFILE").is_some_and(|v| v == "1"));
    *ENABLED
}

fn now() -> u64 {
    // Zero means "not yet" in the profile, so time starts at 1 ns.
    EPOCH.elapsed().as_nanos() as u64 + 1
}

/// A running measurement; `None` while profiling is off.
pub(crate) struct Timer(Option<u64>);

pub(crate) fn start() -> Timer {
    Timer(enabled().then(now))
}

impl Timer {
    pub(crate) fn stop(self, queue: i32, stage: Stage) {
        if let Some(begin) = self.0 {
            PROFILE.record(queue, stage, now().saturating_sub(begin));
        }
    }
}

/// Times `work` as `stage`.
pub(crate) fn time<T>(queue: i32, stage: Stage, work: impl FnOnce() -> T) -> T {
    let timer = start();
    let result = work();
    timer.stop(queue, stage);
    result
}

/// Starts a batch timer and records the gap since the queue's last batch.
pub(crate) fn batch_start(queue: i32, lists: u32) -> Timer {
    if !enabled() {
        return Timer(None);
    }
    let begin = now();
    PROFILE.batch_start(queue, lists, begin);
    Timer(Some(begin))
}

pub(crate) fn batch_end(queue: i32, timer: Timer) {
    let Some(begin) = timer.0 else { return };
    let end = now();
    PROFILE.record(queue, Stage::Batch, end.saturating_sub(begin));
    PROFILE.batch_end(queue, end);
    for line in PROFILE.take_window(end).into_iter().flatten() {
        crate::diagnostics::log(&line);
    }
}

#[cfg(test)]
#[path = "tests/submit_profile.rs"]
mod tests;
