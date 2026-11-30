//! `TUXBOX_TRACE_MESH_RECORDS`: what the records of mesh `ExecuteIndirect`s
//! hold (diagnostic).
//!
//! The GPU can write a record after the list that reads it was recorded, so
//! the contents are only known once the list has run. With `1` a copy of the
//! records, and of the count, is recorded right after each mesh
//! `ExecuteIndirect`, into a readback buffer the recording holds. `before`
//! records the copy ahead of it instead, so the records of a draw that never
//! finishes are still seen. `cpu` records nothing: the records are read from
//! title memory after the batch, where the title or a later batch can have
//! replaced them. A thread reads them once the batch has completed, and the
//! log gets histograms per pipeline, record size and `MaxCommandCount`
//! ([`stats`]). Nothing is changed or left out.
//!
//! What the two copying modes change: each traced draw ends the host's render
//! pass, its copy waits for the draw's argument read, and later work in the
//! list waits for the copy. No barrier makes the draw wait for other work.
use super::Recording;
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use windows::Win32::Foundation::E_POINTER;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::{Interface, Result};

mod stats;
mod worker;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    After,
    Before,
    Cpu,
}

fn parse(value: Option<&str>) -> Option<Mode> {
    match value? {
        "1" | "after" => Some(Mode::After),
        "before" => Some(Mode::Before),
        "cpu" => Some(Mode::Cpu),
        _ => None,
    }
}

fn mode() -> Option<Mode> {
    static MODE: LazyLock<Option<Mode>> =
        LazyLock::new(|| parse(std::env::var("TUXBOX_TRACE_MESH_RECORDS").ok().as_deref()));
    *MODE
}

pub(crate) fn enabled() -> bool {
    mode().is_some()
}

/// Records read of one `ExecuteIndirect`.
const RECORDS: usize = 256;
/// Bytes of one readback buffer: a committed one takes 64 KiB anyway.
const CHUNK: usize = 1 << 16;
/// Readback buffers alive, 64 MiB of them.
const CHUNKS: usize = 1024;
/// The count, then padding, then the records.
const HEADER: usize = 16;
/// What a slot holds until its copy lands. All ones will not do: that is what
/// the title's unfilled records are said to hold.
const UNWRITTEN: u32 = 0xa5c3_0f1e;

struct Buffer {
    native: ID3D12Resource,
    mapped: *mut u32,
    device: usize,
}
// SAFETY: D3D12 resources are free-threaded, and the mapping lasts as long as
// the buffer. One recording writes a slot before it is submitted, and the
// reading thread reads it after.
unsafe impl Send for Buffer {}
// SAFETY: as for `Send`: no two threads use a slot at once.
unsafe impl Sync for Buffer {}

static SPARE: Mutex<Vec<Buffer>> = Mutex::new(Vec::new());
static MADE: AtomicUsize = AtomicUsize::new(0);

/// A readback buffer in use. Its recording and the batches it was submitted in
/// hold it, and the last of them gives it back.
struct Chunk(Option<Buffer>);

impl Drop for Chunk {
    fn drop(&mut self) {
        if let Some(buffer) = self.0.take() {
            SPARE.lock().unwrap_or_else(|e| e.into_inner()).push(buffer);
        }
    }
}

impl Chunk {
    fn new(list: &ID3D12GraphicsCommandList) -> Option<Self> {
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: the list is live while it records.
        unsafe { list.GetDevice(&mut device) }.ok()?;
        let device = device?;
        let key = device.as_raw().addr();
        {
            let mut spare = SPARE.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(at) = spare.iter().position(|buffer| buffer.device == key) {
                return Some(Self(Some(spare.swap_remove(at))));
            }
        }
        if MADE.fetch_add(1, Ordering::Relaxed) >= CHUNKS {
            MADE.fetch_sub(1, Ordering::Relaxed);
            return None;
        }
        match create(&device) {
            Ok(buffer) => Some(Self(Some(buffer))),
            Err(error) => {
                static FIRST: std::sync::Once = std::sync::Once::new();
                crate::diagnostics::log_once(&FIRST, || format!("mesh records: no readback buffer: {error:?}"));
                None
            }
        }
    }

    fn buffer(&self) -> Option<&Buffer> {
        self.0.as_ref()
    }
}

fn create(device: &ID3D12Device) -> Result<Buffer> {
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: CHUNK as u64,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut native: Option<ID3D12Resource> = None;
    // SAFETY: D3D12 only borrows the descriptions during creation.
    unsafe {
        device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_COPY_DEST,
            None,
            &mut native,
        )?;
    }
    let native = native.ok_or_else(|| windows::core::Error::from(E_POINTER))?;
    crate::device::charges::committed(device, &native, &heap, crate::device::charges::Category::Diagnostics);
    let mut mapped = core::ptr::null_mut();
    // SAFETY: the mapping lasts as long as the buffer.
    unsafe { native.Map(0, None, Some(&mut mapped))? };
    Ok(Buffer { native, mapped: mapped.cast(), device: device.as_raw().addr() })
}

/// Where the records of one `ExecuteIndirect` are read from.
enum Place {
    /// A slot of a readback buffer, from this word.
    Slot(Arc<Chunk>, usize),
    /// Title memory: the records and the count.
    Title(u64, Option<u64>),
}

/// One recorded mesh `ExecuteIndirect`.
struct Capture {
    pipeline: Arc<str>,
    stride: u32,
    max_count: u32,
    counted: bool,
    /// Records read.
    kept: usize,
    place: Place,
    list: usize,
    arguments: u64,
}

impl Capture {
    /// The count, when one is used, and the kept records' words. None when the
    /// copy has not landed, or the memory cannot be read.
    fn read(&self) -> Option<(Option<u32>, Vec<u32>)> {
        let words = self.kept * (self.stride as usize / 4);
        match &self.place {
            Place::Slot(chunk, start) => {
                let mapped = chunk.buffer()?.mapped;
                // SAFETY: `slot` kept the header and these words inside the buffer.
                let word = |at: usize| unsafe { mapped.add(start + at).read_volatile() };
                let records: Vec<u32> = (0..words).map(|i| word(HEADER / 4 + i)).collect();
                if records.iter().all(|&word| word == UNWRITTEN) {
                    return None;
                }
                Some((self.counted.then(|| word(0)), records))
            }
            Place::Title(records, count) => {
                let read = |address: u64, words: usize| {
                    let mut bytes = vec![0; words * 4];
                    crate::device::read_title_bytes(address, &mut bytes).then(|| {
                        bytes.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect::<Vec<_>>()
                    })
                };
                let count = match (self.counted, count) {
                    (false, _) => None,
                    (true, Some(address)) => Some(read(*address, 1)?[0]),
                    (true, None) => return None,
                };
                Some((count, read(*records, words)?))
            }
        }
    }
}

/// The captures of one recording.
#[derive(Default)]
pub(super) struct Captures {
    entries: Vec<Arc<Capture>>,
    /// The buffer being filled, and how far.
    chunk: Option<(Arc<Chunk>, usize)>,
}

impl Captures {
    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.chunk = None;
    }

    fn slot(&mut self, list: &ID3D12GraphicsCommandList, bytes: usize) -> Option<(Arc<Chunk>, usize)> {
        if self.chunk.as_ref().is_none_or(|(_, used)| used + bytes > CHUNK) {
            self.chunk = Some((Arc::new(Chunk::new(list)?), 0));
        }
        let (chunk, used) = self.chunk.as_mut()?;
        let start = *used / 4;
        *used += bytes.next_multiple_of(16);
        let mapped = chunk.buffer()?.mapped;
        for word in 0..bytes / 4 {
            // SAFETY: the slot lies in the buffer, and no submitted list names it.
            unsafe { mapped.add(start + word).write_volatile(UNWRITTEN) };
        }
        Some((chunk.clone(), start))
    }
}

/// Executions left out, by why.
static BUNDLES: AtomicU64 = AtomicU64::new(0);
static NO_SPACE: AtomicU64 = AtomicU64::new(0);
static NO_BARRIERS: AtomicU64 = AtomicU64::new(0);
static NO_TITLE_MEMORY: AtomicU64 = AtomicU64::new(0);

fn left_out(why: &AtomicU64) {
    why.fetch_add(1, Ordering::Relaxed);
}

/// The call being recorded. Offsets named `guest` are the title's, the others
/// are into the host's buffer.
pub(super) struct Call<'a> {
    pub(super) list: usize,
    pub(super) arguments: &'a crate::device::Resource,
    pub(super) guest_offset: u64,
    pub(super) offset: u64,
    pub(super) stride: u32,
    pub(super) max_count: u32,
    pub(super) count: Option<(&'a crate::device::Resource, u64, u64)>,
}

/// A capture ready to be recorded with its draw.
pub(super) struct Pending {
    capture: Arc<Capture>,
    copy: Option<Copy>,
    recorded: Cell<bool>,
}

struct Copy {
    barriers: ID3D12GraphicsCommandList7,
    to: ID3D12Resource,
    at: u64,
    records: (ID3D12Resource, u64, u64),
    count: Option<(ID3D12Resource, u64)>,
    before: bool,
}

fn kept(stride: u32, max_count: u32) -> usize {
    match stride as usize {
        0 => 0,
        stride => (max_count as usize).min(RECORDS).min((CHUNK - HEADER) / stride),
    }
}

/// Prepare to capture `call`, whose argument range was checked.
pub(super) fn prepare(state: &mut Recording, call: Call<'_>) -> Option<Pending> {
    let mode = mode()?;
    if state.list_type == D3D12_COMMAND_LIST_TYPE_BUNDLE {
        left_out(&BUNDLES);
        return None;
    }
    let kept = kept(call.stride, call.max_count);
    let title = call.arguments.state.guest_address().map(|base| base + call.guest_offset);
    let (place, copy) = if mode == Mode::Cpu {
        let Some(records) = title else {
            left_out(&NO_TITLE_MEMORY);
            return None;
        };
        let count = call.count.and_then(|(buffer, guest, _)| Some(buffer.state.guest_address()? + guest));
        (Place::Title(records, count), None)
    } else {
        let Some(barriers) = state.enhanced_barriers().cloned() else {
            left_out(&NO_BARRIERS);
            return None;
        };
        let bytes = kept * call.stride as usize;
        let native = state.active.native.clone();
        let Some((chunk, start)) = state.mesh_records.slot(&native, HEADER + bytes) else {
            left_out(&NO_SPACE);
            return None;
        };
        let to = chunk.buffer()?.native.clone();
        let copy = Copy {
            barriers,
            to,
            at: start as u64 * 4,
            records: (call.arguments.native.clone(), call.offset, bytes as u64),
            count: call.count.map(|(buffer, _, offset)| (buffer.native.clone(), offset)),
            before: mode == Mode::Before,
        };
        (Place::Slot(chunk, start), Some(copy))
    };
    let capture = Arc::new(Capture {
        pipeline: state.bindings.trace_name.clone().unwrap_or_else(|| Arc::from("unnamed pipeline")),
        stride: call.stride,
        max_count: call.max_count,
        counted: call.count.is_some(),
        kept,
        place,
        list: call.list,
        // SAFETY: the guest holds the buffer through this call.
        arguments: title.unwrap_or_else(|| unsafe { call.arguments.native.GetGPUVirtualAddress() } + call.offset),
    });
    Some(Pending { capture, copy, recorded: Cell::new(false) })
}

/// The argument read, then the copy's. The writes were made available by the
/// barrier that ordered the argument read, which this one follows on from.
const OPEN: D3D12_GLOBAL_BARRIER = D3D12_GLOBAL_BARRIER {
    SyncBefore: D3D12_BARRIER_SYNC_EXECUTE_INDIRECT,
    SyncAfter: D3D12_BARRIER_SYNC_COPY,
    AccessBefore: D3D12_BARRIER_ACCESS_INDIRECT_ARGUMENT,
    AccessAfter: D3D12_BARRIER_ACCESS_COPY_SOURCE,
};
/// The copy's read, then anything the title's next barrier orders after the
/// argument read, such as a write of the next records. It does not name
/// indirect arguments, which vkd3d-proton would act on (see `indirect_order`).
const CLOSE: D3D12_GLOBAL_BARRIER = D3D12_GLOBAL_BARRIER {
    SyncBefore: D3D12_BARRIER_SYNC_COPY,
    SyncAfter: D3D12_BARRIER_SYNC_ALL,
    AccessBefore: D3D12_BARRIER_ACCESS_COPY_SOURCE,
    AccessAfter: D3D12_BARRIER_ACCESS_COPY_SOURCE,
};

impl Copy {
    /// Copy the records and the count. The buffers' states are left alone:
    /// only global barriers are recorded.
    fn record(&self, list: &ID3D12GraphicsCommandList) {
        let barrier = |barrier: &D3D12_GLOBAL_BARRIER| {
            let group = D3D12_BARRIER_GROUP {
                Type: D3D12_BARRIER_TYPE_GLOBAL,
                NumBarriers: 1,
                Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: barrier },
            };
            // SAFETY: the open list consumes the group during Barrier.
            unsafe { self.barriers.Barrier(&[group]) };
        };
        let (records, offset, bytes) = &self.records;
        barrier(&OPEN);
        // SAFETY: `execute_indirect` checked both source ranges, and the slot
        // holds the header and these bytes.
        unsafe {
            if let Some((count, offset)) = &self.count {
                list.CopyBufferRegion(&self.to, self.at, count, *offset, 4);
            }
            if *bytes != 0 {
                list.CopyBufferRegion(&self.to, self.at + HEADER as u64, records, *offset, *bytes);
            }
        }
        barrier(&CLOSE);
    }
}

impl Pending {
    /// Record `draw` and its copy.
    pub(super) fn around(&self, list: &ID3D12GraphicsCommandList, draw: impl FnOnce()) {
        self.recorded.set(true);
        match &self.copy {
            Some(copy) if copy.before => {
                copy.record(list);
                draw();
            }
            copy => {
                draw();
                if let Some(copy) = copy {
                    copy.record(list);
                }
            }
        }
    }

    /// Keep the capture with its list, unless the draw was left out.
    pub(super) fn keep(self, state: &mut Recording) {
        if self.recorded.get() {
            state.mesh_records.entries.push(self.capture);
        }
    }
}

/// The captures of a batch's lists, in order.
#[derive(Default)]
pub(super) struct Batch(Vec<Arc<Capture>>);

impl Batch {
    pub(super) fn add(&mut self, list: &Captures) {
        self.0.extend(list.entries.iter().cloned());
    }

    /// The batch reached the queue, which signals `progress` after it.
    pub(super) fn submitted(&mut self, progress: Option<&(ID3D12Fence, u64)>) {
        let captures = core::mem::take(&mut self.0);
        if captures.is_empty() {
            return;
        }
        match progress {
            Some((fence, value)) => worker::send(captures, fence.clone(), *value),
            // Nothing says when the GPU is done with the buffers: keep them.
            None => core::mem::forget(captures),
        }
    }
}

#[cfg(test)]
#[path = "../tests/commands/mesh_records.rs"]
mod tests;
