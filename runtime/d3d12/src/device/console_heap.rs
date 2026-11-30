//! Console-format structures for a title's ray walks, in one buffer.
//!
//! A translated walk reads every scene of the title from one raw buffer and
//! takes each scene's place in it from a block of offsets (xshader
//! `bvh_node`). An offset is a byte address in the buffer, and so is every
//! address a walk forms from it: a scene's instance records name their
//! bottom-level structures by their place in the buffer in 256-byte steps.
//! This is that buffer for one device.
//!
//! - Bytes 0 to 511 are zero. A walk tests an address against zero for none,
//!   and offset 256 is the scene of no instance: its root pointer is no node.
//! - A structure or a scene is copied in whole into a place of its own, at a
//!   256-byte step, and only then named in the tables a later build or
//!   dispatch reads.
//! - A place is given up when what it holds is replaced or forgotten: a
//!   structure when the last address naming it is built again, a scene when
//!   the title builds another at its address. A walk the GPU runs later may
//!   still read it, so it rests for `REST` presents before anything else is
//!   written there. A title that builds its moving structures and its scenes
//!   again every frame would otherwise fill any buffer in minutes.
//! - When no place is large enough nothing is placed: that structure or scene
//!   is not seen, and a line in the log says so.
// Not called until the builds and the dispatches are wired to it; the tests
// reach the part that needs no device.
#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, Once};
use windows::Win32::Graphics::Direct3D12::*;

/// Scenes a walk can be given: the words of xshader's `tb_scene_base`.
pub(crate) const SCENES: usize = 8;
/// The scene of no instance.
pub(crate) const EMPTY_SCENE: u32 = 256;
const FIRST: u64 = 512;
/// The step places are counted in, as a length and as an offset.
const STEP_BYTES: usize = 256;
const STEP: u64 = STEP_BYTES as u64;
const DEFAULT_MIB: u64 = 1024;

/// Presents a place rests after it is given up. A list recorded before then
/// may still be waiting for the GPU, and a title keeps a few frames in flight.
const REST: u64 = 4;

/// Presents so far: the clock places rest by.
static PRESENTS: AtomicU64 = AtomicU64::new(0);

/// The title has presented a frame.
pub(crate) fn presented() {
    PRESENTS.fetch_add(1, Ordering::Relaxed);
}

fn now() -> u64 {
    PRESENTS.load(Ordering::Relaxed)
}

/// Where things go. A place is a multiple of `STEP`, and offsets are 32 bits
/// in a walk. A new place is taken after the last one ever used; a place
/// given up rests, then is free, and the smallest free place that fits is
/// taken before a new one.
#[derive(Debug, PartialEq)]
struct Places {
    next: u64,
    bytes: u64,
    /// Free places and their sizes. No two touch.
    free: BTreeMap<u64, u64>,
    /// Places given up, oldest first: the present each was given up at, the
    /// place and its size.
    resting: VecDeque<(u64, u64, u64)>,
}

impl Places {
    fn new(bytes: u64) -> Self {
        Self {
            next: FIRST,
            bytes: bytes.min(u64::from(u32::MAX) + 1) / STEP * STEP,
            free: BTreeMap::new(),
            resting: VecDeque::new(),
        }
    }

    /// The place for `bytes` more at present `now`, if they fit.
    fn take(&mut self, bytes: u64, now: u64) -> Option<u64> {
        let size = bytes.checked_next_multiple_of(STEP).filter(|size| *size != 0)?;
        self.wake(now);
        let fits = self
            .free
            .iter()
            .filter(|(_, free)| **free >= size)
            .min_by_key(|(_, free)| **free)
            .map(|(&at, &free)| (at, free));
        if let Some((at, free)) = fits {
            self.free.remove(&at);
            if free > size {
                self.free.insert(at + size, free - size);
            }
            return Some(at);
        }
        let at = self.next;
        if at.checked_add(size)? > self.bytes {
            return None;
        }
        self.next = at + size;
        Some(at)
    }

    /// Gives the place of `bytes` bytes up at present `now`.
    fn give(&mut self, at: u64, bytes: u64, now: u64) {
        if let Some(size) = bytes.checked_next_multiple_of(STEP).filter(|size| *size != 0) {
            self.resting.push_back((now, at, size));
        }
    }

    /// Frees the places that have rested.
    fn wake(&mut self, now: u64) {
        while let Some(&(since, at, size)) = self.resting.front() {
            if now < since.saturating_add(REST) {
                break;
            }
            self.resting.pop_front();
            self.release(at, size);
        }
    }

    /// Makes a place free, joined to the free places it touches. The last
    /// place of all goes back to what was never used.
    fn release(&mut self, mut at: u64, mut size: u64) {
        if let Some((&before, &length)) = self.free.range(..at).next_back()
            && before + length == at
        {
            self.free.remove(&before);
            at = before;
            size += length;
        }
        if let Some(length) = self.free.remove(&(at + size)) {
            size += length;
        }
        if at + size == self.next {
            self.next = at;
        } else {
            self.free.insert(at, size);
        }
    }

    /// Bytes in places that are taken or resting.
    fn held(&self) -> u64 {
        self.next - FIRST - self.free.values().sum::<u64>()
    }
}

/// An offset in the buffer as an index into its mapping.
fn index(offset: u64) -> usize {
    usize::try_from(offset).expect("64-bit usize")
}

struct Space {
    buffer: ID3D12Resource,
    mapped: *mut u8,
    address: u64,
    bytes: u64,
}

// SAFETY: an upload buffer's mapping is valid on any thread until the buffer
// is released, and every write goes through the heap's lock.
unsafe impl Send for Space {}

impl Space {
    fn new(device: &ID3D12Device) -> Option<Self> {
        let mib = std::env::var("TUXBOX_CONSOLE_HEAP_MB")
            .ok()
            .and_then(|mib| mib.parse::<u64>().ok())
            .unwrap_or(DEFAULT_MIB)
            .clamp(1, 4096);
        let bytes = mib << 20;
        let made = super::blas::upload_buffer(device, bytes).and_then(|buffer| {
            let mut mapped = core::ptr::null_mut();
            // SAFETY: an upload buffer may stay mapped for its whole life.
            unsafe { buffer.Map(0, None, Some(&mut mapped)) }?;
            Ok((buffer, mapped.cast::<u8>()))
        });
        match made {
            Ok((buffer, mapped)) if !mapped.is_null() => {
                // SAFETY: the mapping spans the buffer, which is larger than this.
                unsafe { core::ptr::write_bytes(mapped, 0, index(FIRST)) };
                // SAFETY: the buffer was just made and is still held.
                let address = unsafe { buffer.GetGPUVirtualAddress() };
                crate::diagnostics::log(&format!("console structures: a buffer of {mib} MiB at {address:#x}"));
                Some(Self { buffer, mapped, address, bytes })
            }
            Ok(_) => None,
            Err(error) => {
                crate::diagnostics::log(&format!(
                    "console structures: no buffer of {mib} MiB ({:#010x}); the walks keep empty scenes",
                    error.code().0
                ));
                None
            }
        }
    }

    /// Copies `bytes` to `at`, the place `Places` gave for them.
    fn put(&mut self, at: u64, bytes: &[u8]) {
        let end = at + bytes.len() as u64;
        let padded = end.next_multiple_of(STEP);
        if padded > self.bytes {
            return;
        }
        // SAFETY: the place and the rest of its last step are inside the
        // mapping, and nothing a walk may still read lies there: a place
        // given up rests before it is taken again.
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), self.mapped.add(index(at)), bytes.len());
            core::ptr::write_bytes(self.mapped.add(index(end)), 0, index(padded - end));
        }
    }

    fn holds(&self, at: u64, bytes: &[u8]) -> bool {
        // SAFETY: `at` and the length come from an earlier `put` of this size.
        at.checked_add(bytes.len() as u64).is_some_and(|end| end <= self.bytes)
            && unsafe { core::slice::from_raw_parts(self.mapped.add(index(at)), bytes.len()) } == bytes
    }
}

/// A bottom-level structure in the buffer: its place and its header, which a
/// scene's instance records are made from.
#[derive(Clone, Copy)]
pub(crate) struct Placed {
    pub(crate) offset: u64,
    pub(crate) header: [u8; 64],
}

/// What the buffer holds and under which names: the part that needs no
/// device.
struct Book {
    places: Places,
    structures: HashMap<u64, Placed>,
    /// For each structure's place, its size and how many addresses name it.
    named: HashMap<u64, (u64, u32)>,
    /// A scene's place and size, by the address the title built it at.
    scenes: HashMap<u64, (u64, usize)>,
    /// The last block of scene offsets and its place.
    offsets: Option<([u32; SCENES], u64)>,
}

impl Default for Book {
    /// The book of no buffer: no place can be taken.
    fn default() -> Self {
        Self::new(0)
    }
}

impl Book {
    fn new(bytes: u64) -> Self {
        Self {
            places: Places::new(bytes),
            structures: HashMap::new(),
            named: HashMap::new(),
            scenes: HashMap::new(),
            offsets: None,
        }
    }

    /// Names the structure of `bytes` bytes at `placed` by `addresses`. What
    /// an address named before loses that name, and a place no address names
    /// any more is given up.
    fn name(&mut self, addresses: &[u64], placed: Placed, bytes: u64, now: u64) {
        self.named.entry(placed.offset).or_insert((bytes, 0)).1 += 1;
        for &address in addresses.iter().filter(|address| **address != 0) {
            if let Some(entry) = self.named.get_mut(&placed.offset) {
                entry.1 += 1;
            }
            if let Some(old) = self.structures.insert(address, placed) {
                self.unname(old.offset, now);
            }
        }
        // The count held for the naming itself: without an address the place
        // is given up at once.
        self.unname(placed.offset, now);
    }

    fn unname(&mut self, offset: u64, now: u64) {
        let Some(entry) = self.named.get_mut(&offset) else { return };
        entry.1 = entry.1.saturating_sub(1);
        if entry.1 == 0 {
            let bytes = self.named.remove(&offset).map_or(0, |(bytes, _)| bytes);
            self.places.give(offset, bytes, now);
        }
    }

    /// What `address` named is no longer the title's structure.
    fn forget(&mut self, address: u64, now: u64) {
        if let Some(old) = self.structures.remove(&address) {
            self.unname(old.offset, now);
        }
    }

    /// The scene the title built at `address` is now the `bytes` bytes at `at`.
    fn scene(&mut self, address: u64, at: u64, bytes: usize, now: u64) {
        if let Some((old, size)) = self.scenes.insert(address, (at, bytes)) {
            self.places.give(old, size as u64, now);
        }
    }

    /// The scene at `address` could not be written again: the one before it
    /// names structures that may be replaced, so it is no longer seen.
    fn drop_scene(&mut self, address: u64, now: u64) {
        if let Some((old, size)) = self.scenes.remove(&address) {
            self.places.give(old, size as u64, now);
        }
    }

    /// The block of scene offsets last bound is now at `at`.
    fn block(&mut self, offsets: [u32; SCENES], at: u64, now: u64) {
        if let Some((_, old)) = self.offsets.replace((offsets, at)) {
            self.places.give(old, STEP, now);
        }
    }
}

#[derive(Default)]
struct Inner {
    space: Option<Space>,
    /// The buffer could not be made.
    closed: bool,
    book: Book,
}

impl Inner {
    fn write(&mut self, device: &ID3D12Device, bytes: &[u8]) -> Option<u64> {
        if self.closed {
            return None;
        }
        if self.space.is_none() {
            self.space = Space::new(device);
            self.closed = self.space.is_none();
            if let Some(space) = &self.space {
                self.book.places = Places::new(space.bytes);
            }
        }
        let space = self.space.as_mut()?;
        let at = self.book.places.take(bytes.len() as u64, now());
        match at {
            Some(at) => space.put(at, bytes),
            None => {
                static FULL: Once = Once::new();
                let (held, structures, scenes) =
                    (self.book.places.held() >> 20, self.book.structures.len(), self.book.scenes.len());
                crate::diagnostics::log_once(&FULL, || {
                    format!(
                        "console structures: no place for {} bytes with {held} MiB held ({structures} structures, {scenes} scene addresses); it is not placed (TUXBOX_CONSOLE_HEAP_MB)",
                        bytes.len()
                    )
                });
            }
        }
        at
    }
}

/// The console-format structures of one device.
#[derive(Default)]
pub(crate) struct ConsoleHeap(Mutex<Inner>);

impl ConsoleHeap {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Places an expanded bottom-level structure and names it by the
    /// addresses the title knows it at. False when it could not be placed.
    pub(crate) fn structure(&self, device: &ID3D12Device, addresses: &[u64], bytes: &[u8]) -> bool {
        let Some(header) = bytes.get(..64).and_then(|header| <[u8; 64]>::try_from(header).ok()) else { return false };
        let mut inner = self.lock();
        let Some(offset) = inner.write(device, bytes) else { return false };
        inner.book.name(addresses, Placed { offset, header }, bytes.len() as u64, now());
        true
    }

    /// Names a structure without placing bytes, for tests of what reads the names.
    #[cfg(test)]
    pub(crate) fn name(&self, addresses: &[u64], placed: Placed) {
        self.lock().book.name(addresses, placed, 0, 0);
    }

    /// The structure the title knows at `address`, if one was placed.
    pub(crate) fn placed(&self, address: u64) -> Option<Placed> {
        self.lock().book.structures.get(&address).copied()
    }

    /// The title has built something else at `address`: what was named there
    /// is no longer its structure.
    pub(crate) fn forget(&self, address: u64) {
        self.lock().book.forget(address, now());
    }

    /// Places a scene built at the title's `address` and returns its place.
    /// The same bytes as the scene already there keep its place. A scene
    /// that finds no place is no longer seen at all.
    pub(crate) fn scene(&self, device: &ID3D12Device, address: u64, bytes: &[u8]) -> Option<u64> {
        let mut inner = self.lock();
        if let (Some(&(at, size)), Some(space)) = (inner.book.scenes.get(&address), inner.space.as_ref())
            && size == bytes.len()
            && space.holds(at, bytes)
        {
            return Some(at);
        }
        let Some(at) = inner.write(device, bytes) else {
            inner.book.drop_scene(address, now());
            return None;
        };
        inner.book.scene(address, at, bytes.len(), now());
        Some(at)
    }

    /// The place of the scene the title built at `address`.
    pub(crate) fn scene_at(&self, address: u64) -> Option<u64> {
        self.lock().book.scenes.get(&address).map(|&(at, _)| at)
    }

    /// The GPU addresses to bind for a walk given these scene offsets: the
    /// buffer, and a block in it that holds the offsets. None while nothing
    /// was placed, when the buffer the walk already has serves.
    pub(crate) fn bind(&self, device: &ID3D12Device, offsets: [u32; SCENES]) -> Option<(ID3D12Resource, u64, u64)> {
        let mut inner = self.lock();
        let block = match inner.book.offsets {
            Some((last, at)) if last == offsets => at,
            _ => {
                let mut words = [0u8; STEP_BYTES];
                for (word, offset) in words.chunks_exact_mut(4).zip(offsets) {
                    word.copy_from_slice(&offset.to_le_bytes());
                }
                let at = inner.write(device, &words)?;
                inner.book.block(offsets, at, now());
                at
            }
        };
        let space = inner.space.as_ref()?;
        Some((space.buffer.clone(), space.address, space.address + block))
    }

    /// Structures named, scene addresses named, and bytes in places that are
    /// taken or resting.
    pub(crate) fn totals(&self) -> (usize, usize, u64) {
        let inner = self.lock();
        (
            inner.book.structures.len(),
            inner.book.scenes.len(),
            inner.space.as_ref().map_or(0, |_| inner.book.places.held()),
        )
    }
}

#[cfg(test)]
#[path = "../tests/device/console_heap.rs"]
mod tests;
