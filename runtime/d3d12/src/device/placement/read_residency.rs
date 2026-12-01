//! Keep resident only the textures bindless programs actually read.
//!
//! A program that indexes the resource heap can reach every view in it, so a
//! batch with one counts every texture there as used: each is given memory and
//! checked against title memory before the batch runs. In ProjectScarlett's
//! story intro that is about 32,000 textures and 8.6 GB; video memory fills,
//! textures spill to system memory and the GPU slows to seconds a frame.
//!
//! Unless `TUXBOX_READ_RESIDENCY=0`, such a program's root carries the heap
//! bitmap and its translation notes, in the bitmap's read half, the host heap
//! index of each image view it takes from the heap (`tuxbox_dxbc::heap_writes`). After
//! the batch the bits stamp the textures read with the current frame. A batch
//! whose heap reach came only from such programs then gathers, from that
//! reach, only textures read within the last [`WINDOW`] frames. Others stay
//! as they are until a program reads one: that read finds the image unbacked
//! or stale, and the next batch backs and refreshes it.
//!
//! Every index a heap can hold has its own bit: a D3D12 heap holds at most a
//! million descriptors. The read half's bit 0 marks an index past them, which
//! names no view, such as a lane that bound a view it never reads.
use super::Texture;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Frames a read keeps a texture gathered.
pub(super) const WINDOW: u64 = 120;

pub(crate) fn enabled() -> bool {
    static ENABLED: LazyLock<bool> =
        LazyLock::new(|| std::env::var("TUXBOX_READ_RESIDENCY").ok().as_deref().map(str::trim) != Some("0"));
    *ENABLED
}

fn frame() -> u64 {
    super::FRAME.load(Ordering::Relaxed)
}

/// `stamp` is a frame plus one, so zero means never.
fn within(stamp: u64, now: u64) -> bool {
    stamp != 0 && now.saturating_sub(stamp - 1) <= WINDOW
}

/// A program bound a view at an index past every heap's last.
pub(super) fn note_past_heaps() {
    STATS.past.fetch_add(1, Ordering::Relaxed);
    report();
}

pub(super) fn note_read(texture: &Texture) {
    texture.read_frame.store(frame() + 1, Ordering::Relaxed);
    STATS.marked.fetch_add(1, Ordering::Relaxed);
    report();
}

fn recently_read(texture: &Texture) -> bool {
    within(texture.read_frame.load(Ordering::Relaxed), frame())
}

/// Whether a view in a narrowed reach joins the batch: its texture was read lately.
pub(super) fn keep(texture: &Texture) -> bool {
    let kept = recently_read(texture);
    counted(kept, texture.size);
    kept
}

#[derive(Default)]
struct Stats {
    kept: AtomicU64,
    kept_bytes: AtomicU64,
    left: AtomicU64,
    left_bytes: AtomicU64,
    marked: AtomicU64,
    past: AtomicU64,
}

static STATS: LazyLock<Stats> = LazyLock::new(Stats::default);
/// When the counts were last logged, and milliseconds after it the next log is due.
static SINCE: LazyLock<Instant> = LazyLock::new(Instant::now);
static NEXT: AtomicU64 = AtomicU64::new(REPORT_MS);
const REPORT_MS: u64 = 5000;

/// A view in a narrowed reach joined the batch (`kept`) or was left out.
fn counted(kept: bool, bytes: u64) {
    let (count, size) = if kept { (&STATS.kept, &STATS.kept_bytes) } else { (&STATS.left, &STATS.left_bytes) };
    count.fetch_add(1, Ordering::Relaxed);
    size.fetch_add(bytes, Ordering::Relaxed);
    report();
}

/// Log the counts every few seconds. Called for every view a batch considers,
/// so the common case is one atomic load.
fn report() {
    let now = u64::try_from(SINCE.elapsed().as_millis()).unwrap_or(u64::MAX);
    let due = NEXT.load(Ordering::Relaxed);
    if now < due || NEXT.compare_exchange(due, now + REPORT_MS, Ordering::Relaxed, Ordering::Relaxed).is_err() {
        return;
    }
    let take = |counter: &AtomicU64| counter.swap(0, Ordering::Relaxed);
    let mib = |bytes: u64| bytes as f64 / f64::from(1 << 20);
    crate::diagnostics::log(&format!(
        "read residency {:.1}s: kept {} views ({:.1} MiB), left out {} ({:.1} MiB), textures read {}, indices past the heaps {}",
        Duration::from_millis(now + REPORT_MS - due).as_secs_f64(),
        take(&STATS.kept),
        mib(take(&STATS.kept_bytes)),
        take(&STATS.left),
        mib(take(&STATS.left_bytes)),
        take(&STATS.marked),
        take(&STATS.past),
    ));
}

#[cfg(test)]
#[path = "../../tests/device/placement/read_residency.rs"]
mod tests;
