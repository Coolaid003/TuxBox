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

/// Sub-steps of the placement stage, summed over every queue.
#[derive(Clone, Copy)]
pub(crate) enum Step {
    /// Collecting the placed textures viewed in the batch's heaps. Units are
    /// distinct textures, bytes their guest sizes.
    Gather,
    /// Checking each texture against unpublished writes. Units are the
    /// textures left to refresh from guest memory.
    Pending,
    /// Copying each refreshed mip out of guest memory. Units are mips.
    Read,
    /// Digesting those copies. Units are mips.
    Digest,
    /// Recording, waiting for and submitting uploads of changed mips. Units
    /// are changed mips, bytes their footprint sizes.
    Upload,
    /// The detiling inside `Upload`. Bytes are guest bytes detiled.
    Detile,
    /// Queue waits for publications, uploads and other queues' reads. Units
    /// are waits issued.
    Waits,
    /// Recording the readback of textures the batch writes. Units are textures.
    Readback,
    /// A title CPU cache flush refreshing every placed texture. Units are textures.
    Flush,
}

const STEPS: usize = 9;
const STEP_NAMES: [&str; STEPS] =
    ["gather", "pending", "read", "digest", "upload", "detile", "waits", "readback", "flush"];

impl Step {
    #[cfg(test)]
    pub(crate) fn name(self) -> &'static str {
        STEP_NAMES[self as usize]
    }
}

/// One batch's placement sub-steps, recorded together so that each step's
/// maximum is per batch.
#[derive(Default)]
pub(crate) struct Tally {
    on: bool,
    /// Nanoseconds, units and bytes.
    steps: [(u64, u64, u64); STEPS],
}

impl Tally {
    pub(crate) fn new() -> Self {
        Self { on: enabled(), ..Self::default() }
    }

    #[cfg(test)]
    pub(crate) fn on() -> Self {
        Self { on: true, ..Self::default() }
    }

    /// A start time for `add`, or `None` while profiling is off.
    pub(crate) fn begin(&self) -> Option<u64> {
        self.on.then(now)
    }

    pub(crate) fn add(&mut self, begin: Option<u64>, step: Step, units: u64, bytes: u64) {
        if let Some(begin) = begin {
            let cell = &mut self.steps[step as usize];
            cell.0 += now().saturating_sub(begin);
            cell.1 += units;
            cell.2 += bytes;
        }
    }

    /// Adds units and bytes without time.
    pub(crate) fn count(&mut self, step: Step, units: u64, bytes: u64) {
        if self.on {
            let cell = &mut self.steps[step as usize];
            cell.1 += units;
            cell.2 += bytes;
        }
    }

    #[cfg(test)]
    pub(crate) fn units(&self, step: Step) -> (u64, u64) {
        let cell = self.steps[step as usize];
        (cell.1, cell.2)
    }

    /// Nanoseconds and units of one step.
    #[cfg(test)]
    pub(crate) fn time(&self, step: Step) -> (u64, u64) {
        let cell = self.steps[step as usize];
        (cell.0, cell.1)
    }

    pub(crate) fn finish(self) {
        if self.on {
            PROFILE.record_tally(&self);
        }
    }
}

#[derive(Default)]
struct StepCell {
    batches: AtomicU64,
    total: AtomicU64,
    max: AtomicU64,
    units: AtomicU64,
    bytes: AtomicU64,
    max_bytes: AtomicU64,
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
    steps: [StepCell; STEPS],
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

    pub(crate) fn record_tally(&self, tally: &Tally) {
        for (cell, &(ns, units, bytes)) in self.steps.iter().zip(&tally.steps) {
            if ns == 0 && units == 0 && bytes == 0 {
                continue;
            }
            cell.batches.fetch_add(1, Ordering::Relaxed);
            cell.total.fetch_add(ns, Ordering::Relaxed);
            cell.max.fetch_max(ns, Ordering::Relaxed);
            cell.units.fetch_add(units, Ordering::Relaxed);
            cell.bytes.fetch_add(bytes, Ordering::Relaxed);
            cell.max_bytes.fetch_max(bytes, Ordering::Relaxed);
        }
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
        // Placement steps get a line each, which keeps every line short.
        for (cell, name) in self.steps.iter().zip(STEP_NAMES) {
            let batches = cell.batches.swap(0, Ordering::Relaxed);
            let (total, max) = (cell.total.swap(0, Ordering::Relaxed), cell.max.swap(0, Ordering::Relaxed));
            let (units, bytes) = (cell.units.swap(0, Ordering::Relaxed), cell.bytes.swap(0, Ordering::Relaxed));
            let max_bytes = cell.max_bytes.swap(0, Ordering::Relaxed);
            if batches != 0 {
                lines.push(format!(
                    "submit profile {window:.1}s placement {name}: {batches}x/{:.3}ms/max{:.3}ms units={units} {:.1}MiB/max{:.1}MiB",
                    total as f64 * 1e-6,
                    max as f64 * 1e-6,
                    bytes as f64 / 1048576.0,
                    max_bytes as f64 / 1048576.0
                ));
            }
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
