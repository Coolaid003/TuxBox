//! Which title memory the GPU may have written.
//!
//! A buffer the title places in its own memory is imported as a host pointer,
//! and the GPU writes it with no CPU store, which no OS write watch sees. A
//! placed texture over pages under such an import is therefore checked on the
//! provider's own records. Every import of title memory is made by
//! `heap::import_buffer_with_heap`, which notes the buffer's range here for
//! as long as the import lives, and every command that can write memory
//! leaves a record in its list's `WrittenRanges`.
//!
//! Those records were made for label waits and are not exact enough to name
//! the buffer written: a draw or a dispatch records only that it may write
//! something, and a copy to a buffer whose proxy does not know its guest
//! address records the same, or a host address. So a batch with any record is
//! taken to write every imported buffer, besides the ranges it names. What
//! this buys is the bytes: a texture that only shares 64 KiB pages with an
//! imported buffer, and so shares its hold, is not touched by it.
//!
//! A batch's writes happen when the GPU gets to them. They stay in flight
//! until the batch's fence completes, and a texture they overlap is checked on
//! every refresh until then, and once more after: a completion is given the
//! next value of a counter when a refresh first sees it, and each texture
//! remembers the counter at its last check. A check that began before a
//! completion was seen has a lower value and is repeated.
use super::super::heap::ImportedHeap;
use core::ops::Range;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, Weak};
use windows::Win32::Graphics::Direct3D12::ID3D12Fence;

/// Finished batches remembered. A texture not checked since an older one is
/// taken as written.
const FINISHED: usize = 64;

struct Batch {
    ranges: Vec<Range<u64>>,
    /// The batch may also have written any imported buffer.
    any_writable: bool,
    /// What `fence` reaches when the batch is done. `None` once seen done.
    fence: Option<(ID3D12Fence, u64)>,
    /// The counter value given when a refresh saw the batch done.
    done: u64,
}

// SAFETY: D3D12 fences are free-threaded.
unsafe impl Send for Batch {}

#[derive(Default)]
struct Writes {
    counter: u64,
    in_flight: Vec<Batch>,
    finished: VecDeque<Batch>,
    /// Batches that finished at or below this were forgotten.
    forgotten: u64,
    /// Imported buffers, which the GPU can write while their import lives.
    writable: Vec<(Range<u64>, Weak<ImportedHeap>)>,
    /// `writable` as sorted, disjoint ranges, rebuilt when `stale`.
    merged: Vec<Range<u64>>,
    stale: bool,
}

static WRITES: Mutex<Option<Writes>> = Mutex::new(None);

fn overlaps(a: &Range<u64>, b: &Range<u64>) -> bool {
    a.start < b.end && b.start < a.end
}

impl Writes {
    fn merge(&mut self) {
        self.writable.retain(|(_, import)| import.strong_count() != 0);
        let mut ranges: Vec<_> = self.writable.iter().map(|(range, _)| range.clone()).collect();
        ranges.sort_unstable_by_key(|range| range.start);
        self.merged.clear();
        for range in ranges {
            match self.merged.last_mut() {
                Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
                _ => self.merged.push(range),
            }
        }
        self.stale = false;
    }

    fn writable(&self, range: &Range<u64>) -> bool {
        let after = self.merged.partition_point(|other| other.end <= range.start);
        self.merged.get(after).is_some_and(|other| other.start < range.end)
    }

    fn wrote(&self, batch: &Batch, range: &Range<u64>) -> bool {
        batch.ranges.iter().any(|written| overlaps(written, range)) || batch.any_writable && self.writable(range)
    }
}

/// Notes an imported buffer at `range`, which the GPU can write for as long
/// as `import` lives.
pub(in super::super) fn writable(range: Range<u64>, import: &Arc<ImportedHeap>) {
    let mut writes = WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let writes = writes.get_or_insert_default();
    if writes.writable.len() >= 4096 && !writes.stale {
        // Drop the imports that have gone before the list grows further.
        writes.merge();
    }
    writes.writable.push((range, Arc::downgrade(import)));
    writes.stale = true;
}

/// Notes the title memory a submitted batch writes: `ranges`, and with
/// `any_writable` every imported buffer. The writes are done when
/// `fence` reaches `value`.
pub(crate) fn submitted(ranges: &[Range<u64>], any_writable: bool, fence: &ID3D12Fence, value: u64) {
    if ranges.is_empty() && !any_writable {
        return;
    }
    let mut writes = WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let writes = writes.get_or_insert_default();
    writes.in_flight.push(Batch { ranges: ranges.to_vec(), any_writable, fence: Some((fence.clone(), value)), done: 0 });
}

/// Starts a refresh: batches whose fence has completed are finished from here
/// on. Returns the counter for `Seen`.
pub(super) fn begin() -> u64 {
    let mut writes = WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let Some(writes) = writes.as_mut() else { return 0 };
    if writes.stale {
        writes.merge();
    }
    let mut index = 0;
    while index < writes.in_flight.len() {
        let batch = &writes.in_flight[index];
        let done = match &batch.fence {
            // A lost device reports `u64::MAX`.
            // SAFETY: the fence is a live COM object.
            Some((fence, value)) => (unsafe { fence.GetCompletedValue() }) >= *value,
            // A test's batch, until the test ends it.
            None => batch.done != u64::MAX,
        };
        if !done {
            index += 1;
            continue;
        }
        let mut batch = writes.in_flight.swap_remove(index);
        writes.counter += 1;
        batch.done = writes.counter;
        batch.fence = None;
        writes.finished.push_back(batch);
        if writes.finished.len() > FINISHED
            && let Some(old) = writes.finished.pop_front()
        {
            writes.forgotten = old.done;
        }
    }
    writes.counter
}

/// Whether the GPU may have written `range` since a check that began at
/// counter `seen`, or may yet: a batch in flight, or one that finished later.
pub(super) fn written_since(range: &Range<u64>, seen: u64) -> bool {
    let writes = WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let Some(writes) = writes.as_ref() else { return false };
    seen < writes.forgotten
        || writes.in_flight.iter().any(|batch| writes.wrote(batch, range))
        || writes.finished.iter().rev().take_while(|batch| batch.done > seen).any(|batch| writes.wrote(batch, range))
}

#[cfg(test)]
pub(super) fn reset() {
    *WRITES.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// A batch in flight with no fence to wait for, which `finish` ends.
#[cfg(test)]
pub(super) fn submitted_for_test(ranges: &[Range<u64>], any_writable: bool) {
    let mut writes = WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let writes = writes.get_or_insert_default();
    writes.in_flight.push(Batch { ranges: ranges.to_vec(), any_writable, fence: None, done: u64::MAX });
}

/// The test batches are done at the next `begin`.
#[cfg(test)]
pub(super) fn finish() {
    let mut writes = WRITES.lock().unwrap_or_else(|e| e.into_inner());
    for batch in &mut writes.get_or_insert_default().in_flight {
        batch.done = 0;
    }
}

#[cfg(test)]
pub(super) fn writable_for_test(range: Range<u64>) {
    let mut writes = WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let writes = writes.get_or_insert_default();
    writes.merged.push(range);
    writes.merged.sort_unstable_by_key(|range| range.start);
}
