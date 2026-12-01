//! Publish the textures a batch's heap write bitmaps name.
//!
//! A draw whose program stores images through views it picks from the heap
//! records the guest slots it stored through in its list's bitmap
//! (`commands::heap_writes`). Submission copies each bitmap into a readback
//! buffer after the batch, and keeps the writable views of those heaps as
//! they were. Once the batch is done the queue's publication worker reads the
//! bits, copies just the textures at those slots on a copy queue of its own,
//! and publishes them. The queue waits for that publication before its next
//! work, as for the textures it read back itself.
use super::Texture;
use super::writeback::{Readback, Spares, readback_buffer, recording, reopen};
use crate::commands::heap_writes::{Heap, Use};
use core::ops::Range;
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{E_FAIL, E_OUTOFMEMORY, HANDLE};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{Interface, Result};

const BYTES: u64 = tuxbox_dxbc::heap_writes::BYTES;

/// A recording that copies bitmaps and the buffer it copies them into.
pub(super) struct Parts {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    buffer: ID3D12Resource,
    bitmaps: u64,
}

/// Parts whose copies have completed, for the queue's next batch.
pub(super) type Pool = Arc<Mutex<Vec<Parts>>>;

/// Recorded at submission, published by the worker.
pub(super) struct Deferred {
    pub(super) list: ID3D12CommandList,
    parts: Parts,
    pool: Pool,
    /// The bitmaps, kept alive until their copies complete.
    _bitmaps: Vec<ID3D12Resource>,
    /// The heaps the bitmaps' slots are in.
    heaps: Vec<Heap>,
    /// The writable views of those heaps at submission, by handle.
    candidates: Vec<(usize, Arc<Texture>)>,
}

impl Deferred {
    /// Copy each list's bitmap into one readback buffer, to run after the batch.
    pub(super) fn record(
        device: &ID3D12Device,
        kind: D3D12_COMMAND_LIST_TYPE,
        uses: &[Use],
        candidates: Vec<(usize, Arc<Texture>)>,
        pool: &Pool,
    ) -> Result<Self> {
        let count = uses.len() as u64;
        let reused = {
            let mut spares = super::lock(pool);
            let at = spares.iter().position(|parts| parts.bitmaps >= count);
            at.map(|at| spares.swap_remove(at))
        };
        let parts = match reused.and_then(|parts| {
            let (allocator, list) = reopen((parts.allocator, parts.list))?;
            Some(Parts { allocator, list, ..parts })
        }) {
            Some(parts) => parts,
            None => {
                let (allocator, list) = recording(device, kind)?;
                Parts { allocator, list, buffer: readback_buffer(device, count * BYTES)?, bitmaps: count }
            }
        };
        let mut heaps: Vec<Heap> = Vec::new();
        for (index, used) in uses.iter().enumerate() {
            // SAFETY: both buffers are live; the bitmap decayed to COMMON at the
            // end of the batch and promotes to a copy source.
            unsafe { parts.list.CopyBufferRegion(&parts.buffer, index as u64 * BYTES, &used.bitmap, 0, BYTES) };
            heaps.extend(used.heaps.iter().cloned());
        }
        // SAFETY: the list was recorded above and is closed once.
        unsafe { parts.list.Close()? };
        Ok(Self {
            list: parts.list.cast()?,
            parts,
            pool: pool.clone(),
            _bitmaps: uses.iter().map(|used| used.bitmap.clone()).collect(),
            heaps,
            candidates,
        })
    }

    /// Read the bitmaps and publish the textures they name. The batch and the
    /// bitmap copies have completed.
    pub(super) fn publish(
        self,
        device: &ID3D12Device,
        copier: &mut Option<Copier>,
        spares: &Arc<Spares>,
    ) -> Result<()> {
        let Self { parts, pool, heaps, candidates, .. } = self;
        let words = (parts.bitmaps * BYTES / 4) as usize;
        let mut mapped = core::ptr::null_mut();
        let range = D3D12_RANGE { Begin: 0, End: words * 4 };
        // SAFETY: the readback buffer is live, and `range` and `mapped` are locals.
        unsafe { parts.buffer.Map(0, Some(&range), Some(&mut mapped))? };
        // SAFETY: the copies into this readback buffer completed; it is only read.
        let data = unsafe { core::slice::from_raw_parts(mapped.cast::<u32>(), words) };
        let (mut unknown, mut slots) = (false, Vec::new());
        for bitmap in data.chunks_exact((BYTES / 4) as usize) {
            let (any, named) = tuxbox_dxbc::heap_writes::decode(bitmap);
            unknown |= any;
            slots.extend(named);
        }
        // SAFETY: the buffer was mapped above, and `data` is not used after.
        unsafe { parts.buffer.Unmap(0, Some(&D3D12_RANGE::default())) };
        super::lock(&pool).push(parts);
        let places: Vec<(Range<usize>, usize)> = heaps.iter().map(|heap| (heap.range.clone(), heap.stride)).collect();
        let written: Vec<Arc<Texture>> =
            named(unknown, &slots, &places, |heap, slot| heaps[heap].position(slot), &candidates)
                .into_iter()
                .cloned()
                .collect();
        if written.is_empty() {
            return Ok(());
        }
        let copier = match copier {
            Some(copier) => copier,
            None => copier.insert(Copier::new(device)?),
        };
        super::lazy::count(&written);
        // Textures nothing but the CPU could read wait for an access.
        let written: Vec<Arc<Texture>> = if super::lazy::mode() == super::lazy::Mode::On {
            written
                .into_iter()
                .filter(|texture| {
                    !(super::lazy::reason(texture).is_none() && super::lazy::defer(texture, device, spares))
                })
                .collect()
        } else {
            written
        };
        if written.is_empty() {
            return Ok(());
        }
        let readback = Readback::record(device, D3D12_COMMAND_LIST_TYPE_COPY, &written, spares)?;
        let result = copier.run(&readback.list).and_then(|()| readback.complete());
        readback.recycle();
        result
    }
}

/// The worker's own copy queue, for textures a bitmap named after the batch.
pub(super) struct Copier {
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    value: u64,
}

impl Copier {
    pub(super) fn new(device: &ID3D12Device) -> Result<Self> {
        let desc = D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COPY, ..Default::default() };
        // SAFETY: plain object creation on a live device.
        let queue = unsafe { device.CreateCommandQueue(&desc)? };
        // SAFETY: `device` is live, and the call takes values only.
        let fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE)? };
        Ok(Self { queue, fence, value: 0 })
    }

    /// Run `list` and wait for it.
    pub(super) fn run(&mut self, list: &ID3D12CommandList) -> Result<()> {
        self.value = self.value.checked_add(1).ok_or(E_OUTOFMEMORY)?;
        // SAFETY: the queue and fence are this copier's own and live; the list was recorded and closed for a
        // copy queue.
        unsafe {
            self.queue.ExecuteCommandLists(&[Some(list.clone())]);
            self.queue.Signal(&self.fence, self.value)?;
            // A null event blocks until the fence reaches the value.
            self.fence.SetEventOnCompletion(self.value, HANDLE::default())?;
            if self.fence.GetCompletedValue() == u64::MAX {
                return Err(E_FAIL.into());
            }
        }
        Ok(())
    }
}

/// The candidates at the slots the bitmaps name: every candidate when one
/// store's slot was unknown. `position(heap, slot)` is where guest slot `slot`
/// sits in `heaps[heap]`. `candidates` is sorted by handle.
pub(super) fn named<'a, T>(
    unknown: bool,
    slots: &[u32],
    heaps: &[(Range<usize>, usize)],
    position: impl Fn(usize, u32) -> Option<u32>,
    candidates: &'a [(usize, T)],
) -> Vec<&'a T> {
    if unknown {
        return candidates.iter().map(|(_, texture)| texture).collect();
    }
    let mut handles: Vec<usize> = heaps
        .iter()
        .enumerate()
        .flat_map(|(heap, (range, stride))| {
            let position = &position;
            slots.iter().filter_map(move |&slot| {
                let handle = (position(heap, slot)? as usize).checked_mul(*stride)?.checked_add(range.start)?;
                (handle < range.end).then_some(handle)
            })
        })
        .collect();
    handles.sort_unstable();
    handles.dedup();
    handles
        .iter()
        .filter_map(|handle| candidates.binary_search_by_key(handle, |(at, _)| *at).ok())
        .map(|index| &candidates[index].1)
        .collect()
}

#[cfg(test)]
#[path = "../../tests/device/placement/heap_writes.rs"]
mod tests;
