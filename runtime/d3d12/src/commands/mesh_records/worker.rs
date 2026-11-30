//! Reads the captures of completed batches and logs what they held.
use super::stats::{Stats, odd, raw};
use super::{Capture, left_out};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Direct3D12::*;

/// Between looks at the batches still running.
const POLL: Duration = Duration::from_millis(20);
/// Between totals.
const TOTALS: Duration = Duration::from_secs(30);
/// Reports of single kinds, so that a run's log stays readable.
const REPORTS: u32 = 1500;
/// Kinds kept, and executions named at a device loss for each reason.
const KINDS: usize = 4096;
const NAMED: usize = 24;

struct Job {
    captures: Vec<Arc<Capture>>,
    fence: ID3D12Fence,
    value: u64,
}
// SAFETY: D3D12 fences are free-threaded, and a capture's buffer is `Sync`.
unsafe impl Send for Job {}

static LOST_KINDS: AtomicU64 = AtomicU64::new(0);

pub(super) fn send(captures: Vec<Arc<Capture>>, fence: ID3D12Fence, value: u64) {
    static QUEUE: OnceLock<Option<Mutex<Sender<Job>>>> = OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (sender, receiver) = channel();
        let thread = std::thread::Builder::new().name("TuxBox mesh records".into());
        match thread.spawn(move || Worker::default().run(&receiver)) {
            Ok(_) => Some(Mutex::new(sender)),
            Err(_) => {
                crate::diagnostics::log("mesh records: no reading thread");
                None
            }
        }
    });
    let job = Job { captures, fence, value };
    if let Some(queue) = queue {
        // The thread ends after a device loss: nothing more is read then.
        let _ = queue.lock().unwrap_or_else(|e| e.into_inner()).send(job);
    } else {
        // Nothing waits for the GPU to be done with the buffers.
        core::mem::forget(job);
    }
}

type Kind = (Arc<str>, u32, u32);

#[derive(Default)]
struct Worker {
    kinds: HashMap<Kind, (usize, Stats)>,
    reports: u32,
}

impl Worker {
    fn run(mut self, jobs: &Receiver<Job>) {
        crate::diagnostics::log(&format!("mesh records: reading back ({:?})", super::mode()));
        let mut running: Vec<Job> = Vec::new();
        let mut totals = Instant::now();
        loop {
            match jobs.recv_timeout(POLL) {
                Ok(job) => running.push(job),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            running.extend(jobs.try_iter());
            if let Some(reason) = lost(&running) {
                self.report_loss(reason, &running);
                // The GPU no longer writes the buffers, but the list that
                // names them may still be reported on: keep them.
                core::mem::forget(running);
                return;
            }
            running.retain(|job| {
                // SAFETY: the job holds the fence.
                let reached = unsafe { job.fence.GetCompletedValue() };
                // A lost device's fences read as all ones.
                let done = reached >= job.value && reached != u64::MAX;
                if done {
                    for capture in &job.captures {
                        self.add(capture);
                    }
                }
                !done
            });
            if totals.elapsed() >= TOTALS {
                totals = Instant::now();
                self.totals("so far");
            }
        }
    }

    fn add(&mut self, capture: &Capture) {
        let kind = (capture.pipeline.clone(), capture.stride, capture.max_count);
        if self.kinds.len() >= KINDS && !self.kinds.contains_key(&kind) {
            left_out(&LOST_KINDS);
            return;
        }
        let number = self.kinds.len() + 1;
        let (number, stats) = self.kinds.entry(kind.clone()).or_insert_with(|| (number, Stats::default()));
        let news = match capture.read() {
            Some((count, words)) => stats.add(capture.max_count, count, &words, capture.stride),
            None => {
                stats.unread += 1;
                stats.unread == 1
            }
        };
        let milestone =
            stats.executions >= 256 && stats.executions.is_power_of_two() && stats.executions.trailing_zeros() % 4 == 0;
        if (news || milestone) && self.reports < REPORTS {
            self.reports += 1;
            report(*number, &kind, stats);
            if self.reports == REPORTS {
                crate::diagnostics::log("mesh records: no more reports of single kinds; the totals go on");
            }
        }
    }

    fn totals(&self, when: &str) {
        let mut all = Stats::default();
        for (_, stats) in self.kinds.values() {
            all.merge(stats);
        }
        crate::diagnostics::log(&format!(
            "mesh records total {when}: {} kinds, {} of them odd; not read: bundles={} no-space={} no-barriers={} no-title-memory={} kinds={}",
            self.kinds.len(),
            self.kinds.values().filter(|(_, stats)| stats.is_odd()).count(),
            super::BUNDLES.load(Ordering::Relaxed),
            super::NO_SPACE.load(Ordering::Relaxed),
            super::NO_BARRIERS.load(Ordering::Relaxed),
            super::NO_TITLE_MEMORY.load(Ordering::Relaxed),
            LOST_KINDS.load(Ordering::Relaxed),
        ));
        for line in all.lines() {
            crate::diagnostics::log(&format!("mesh records total: {line}"));
        }
    }

    /// The device was lost. `running` is what was not seen to complete, up to
    /// one poll old. Its captures are named, not counted.
    fn report_loss(&self, reason: i32, running: &[Job]) {
        let captures: Vec<_> = running.iter().flat_map(|job| &job.captures).map(|c| (c, c.read())).collect();
        let landed = captures.iter().filter(|(_, read)| read.is_some()).count();
        crate::diagnostics::log(&format!(
            "mesh records: device lost ({reason:#010x}); {} batches with {} mesh ExecuteIndirects not seen complete, {landed} of them read",
            running.len(),
            captures.len()
        ));
        let is_odd = |capture: &Capture, read: &Option<(Option<u32>, Vec<u32>)>| {
            let Some((count, words)) = read else { return false };
            let used = count.map_or(capture.max_count, |count| count.min(capture.max_count)) as usize;
            let step = capture.stride as usize / 4;
            step >= 3 && words.chunks_exact(step).take(used).any(|r| odd([r[0], r[1], r[2]]))
        };
        for (capture, read) in captures.iter().filter(|(capture, read)| is_odd(capture, read)).take(NAMED) {
            name("odd", capture, read);
        }
        for (capture, read) in captures.iter().filter(|(_, read)| read.is_none()).take(NAMED) {
            name("not read", capture, read);
        }
        let read: Vec<_> = captures.iter().filter(|(_, read)| read.is_some()).collect();
        for (capture, read) in &read[read.len().saturating_sub(NAMED)..] {
            name("last read", capture, read);
        }
        let mut odd: Vec<_> = self.kinds.iter().filter(|(_, (_, stats))| stats.is_odd()).collect();
        odd.sort_by_key(|(_, (_, stats))| core::cmp::Reverse(stats.over + stats.empty_yz));
        for (kind, (number, stats)) in odd.into_iter().take(NAMED) {
            report(*number, kind, stats);
        }
        self.totals("at the device loss");
    }
}

fn report(number: usize, (pipeline, stride, max_count): &Kind, stats: &Stats) {
    crate::diagnostics::log(&format!("mesh records #{number}: {pipeline} stride={stride} MaxCommandCount={max_count}"));
    for line in stats.lines() {
        crate::diagnostics::log(&format!("mesh records #{number}: {line}"));
    }
}

fn name(why: &str, capture: &Capture, read: &Option<(Option<u32>, Vec<u32>)>) {
    let step = (capture.stride as usize / 4).max(1);
    let what = read.as_ref().map_or_else(String::new, |(count, words)| {
        let records: Vec<String> = words.chunks_exact(step).take(4).map(|r| raw(&r[..step.min(4)])).collect();
        format!(" count={count:?} {}", records.join(" "))
    });
    crate::diagnostics::log(&format!(
        "mesh records at loss, {why}: {} stride={} MaxCommandCount={} list={:#x} args={:#x}{what}",
        capture.pipeline, capture.stride, capture.max_count, capture.list, capture.arguments
    ));
}

/// Why the device of the batches still running was lost, if it was.
fn lost(running: &[Job]) -> Option<i32> {
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: the job holds the fence, and the fence its device.
    unsafe { running.first()?.fence.GetDevice(&mut device) }.ok()?;
    // SAFETY: the device is live; the call takes no pointers.
    unsafe { device?.GetDeviceRemovedReason() }.err().map(|error| error.code().0)
}
