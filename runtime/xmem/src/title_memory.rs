//! One process-wide ledger for the console title partition.
//!
//! The Series X Advanced title mode documents 13,312 MiB of title memory. A
//! desktop host has no memory partition, so this provider reports the memory it
//! has handed to the title instead of host RAM or the process's whole commit.
//! Every working-set, history and diagnostic consumer reads this snapshot.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Documented Series X Advanced title memory: 13,312 MiB.
///
/// 13,312 MiB is 13,958,643,712 bytes. It is a title budget, not the host's
/// physical memory.
pub(super) const LIMIT: u64 = 13_958_643_712;

/// Inferred GPU-optimal subset of [`LIMIT`]: 10,240 MiB.
///
/// The console split is not documented as a byte count, and the retail DLL
/// reads it from kernel partition state. This value is inferred from the
/// "10 GB at 560 GB/s" description, not measured on a console.
pub(super) const GPU_LIMIT: u64 = 10_737_418_240;

static USED: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);
static GPU_USED: AtomicU64 = AtomicU64::new(0);
static PHYSICAL_PAGES: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy)]
pub(super) struct Snapshot {
    pub(super) limit: u64,
    pub(super) used: u64,
    pub(super) peak: u64,
    pub(super) gpu_limit: u64,
    pub(super) gpu_used: u64,
    /// Live 64 KiB physical pages owned by the title.
    pub(super) physical_pages: u32,
}

pub(super) fn snapshot() -> Snapshot {
    Snapshot {
        limit: LIMIT,
        used: USED.load(Ordering::Acquire),
        peak: PEAK.load(Ordering::Acquire),
        gpu_limit: GPU_LIMIT,
        gpu_used: GPU_USED.load(Ordering::Acquire),
        physical_pages: u32::try_from(PHYSICAL_PAGES.load(Ordering::Acquire)).unwrap_or(u32::MAX),
    }
}

/// Whether `TUXBOX_TRACE_XMEM=1` asks for the one-line budget trace.
pub(super) fn trace_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("TUXBOX_TRACE_XMEM").as_deref() == Ok("1"))
}

/// One stable line a script can grep. Kept pure so the test pins the format.
pub(super) fn trace_line(selector: u32, snapshot: Snapshot) -> String {
    format!(
        "xmem: budget selector={selector:#x} limit={} used={} peak={} physical_pages={}",
        snapshot.limit, snapshot.used, snapshot.peak, snapshot.physical_pages
    )
}

/// Print the budget once, the first time a title asks for working-set statistics.
pub(super) fn trace_once(selector: u32, snapshot: Snapshot) {
    if !trace_enabled() {
        return;
    }
    static PRINTED: AtomicBool = AtomicBool::new(false);
    if PRINTED.swap(true, Ordering::AcqRel) {
        return;
    }
    eprintln!("{}", trace_line(selector, snapshot));
}

/// Charge bytes the title now owns.
pub(super) fn charge(bytes: usize) {
    let bytes = bytes as u64;
    if bytes == 0 {
        return;
    }
    let total = USED.fetch_add(bytes, Ordering::AcqRel).saturating_add(bytes);
    raise_peak(total);
}

/// Release bytes the title returned.
pub(super) fn release(bytes: usize) {
    subtract(&USED, bytes as u64);
}

/// Charge bytes that are also part of the GPU-optimal class. The desktop
/// provider treats graphics placements and device allocations as that class;
/// the console's actual page classes are not observable here.
pub(super) fn charge_optimal(bytes: usize) {
    add(&GPU_USED, bytes as u64);
}

pub(super) fn release_optimal(bytes: usize) {
    subtract(&GPU_USED, bytes as u64);
}

pub(super) fn add_pages(count: usize) {
    add(&PHYSICAL_PAGES, count as u64);
}

pub(super) fn remove_pages(count: usize) {
    subtract(&PHYSICAL_PAGES, count as u64);
}

fn add(counter: &AtomicU64, value: u64) {
    if value != 0 {
        counter.fetch_add(value, Ordering::AcqRel);
    }
}

fn subtract(counter: &AtomicU64, value: u64) {
    if value == 0 {
        return;
    }
    // A caller can release memory that was never charged (for example a raw
    // HeapAlloc pointer passed to XMemFreeDefault); never wrap the ledger.
    let _ = counter.try_update(Ordering::AcqRel, Ordering::Acquire, |current| Some(current.saturating_sub(value)));
}

fn raise_peak(total: u64) {
    let mut peak = PEAK.load(Ordering::Acquire);
    while total > peak {
        match PEAK.compare_exchange_weak(peak, total, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return,
            Err(observed) => peak = observed,
        }
    }
}

#[cfg(test)]
#[path = "tests/title_memory_trace.rs"]
mod tests;
