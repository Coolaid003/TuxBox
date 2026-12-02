//! Keep a batch's placed textures until the GPU has passed the batch.
//!
//! A recorded list holds the placed textures it binds directly, but not the
//! ones its programs reach through a descriptor heap. `submit` gathers those
//! from the heaps' views to back and order them, and dropped them when it
//! returned. A title that released such a texture right after submitting work
//! that reads it then destroyed the image, and its tiles, while that work was
//! still queued or running (#603). Each batch now holds its textures until its
//! queue's reader fence reaches the batch's value.
//!
//! It lives under `waits` because `placement.rs` is at its line limit.
use super::Timeline;
use crate::device::placement::{Texture, note_readers};
use std::sync::{Arc, Mutex};
use windows::Win32::Graphics::Direct3D12::ID3D12Fence;

/// Batches not yet passed: the queue's reader fence, the batch's value and its textures.
static KEPT: Mutex<Vec<(ID3D12Fence, u64, Vec<Arc<Texture>>)>> = Mutex::new(Vec::new());

/// Note `textures`' readers, hold them until `reader` reaches `tick`, and
/// release the batches the GPU has passed.
pub(in crate::device::placement) fn until(textures: &[Arc<Texture>], reader: &ID3D12Fence, tick: u64) {
    note_readers(textures, reader, tick);
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    // A handful of queues share every entry: ask each fence once.
    let mut reached: Vec<(ID3D12Fence, u64)> = Vec::new();
    kept.retain(|(fence, value, _)| {
        let completed = match reached.iter().find(|(known, _)| known.same(fence)) {
            Some((_, completed)) => *completed,
            None => {
                // SAFETY: the fence is live; the call only reads its value.
                let completed = unsafe { fence.GetCompletedValue() };
                reached.push((fence.clone(), completed));
                completed
            }
        };
        // A lost device reports u64::MAX, which releases everything.
        completed < *value
    });
    if !textures.is_empty() {
        kept.push((reader.clone(), tick, textures.to_vec()));
    }
}
