//! Skip the check of a placed texture that nothing wrote.
//!
//! A refresh used to digest every viewed texture to learn that the title had
//! changed none of them. XMem can say which textures a CPU write may have
//! reached: it allocates private memory with an OS write watch, and gives each
//! watched range a cell to read with one atomic load. A refresh asks XMem once
//! to collect what the OS saw (`scan`), then digests only the textures whose
//! cell is set, and the ones XMem cannot track: pages under a host import,
//! which the GPU can write, section-backed pages, and memory that is not
//! XMem's. The digest still decides what is uploaded.
//!
//! The order that keeps a write from being missed is XMem's to explain
//! (`xmem/src/physical_pages/tracking.rs`). This side keeps one rule: rearm
//! the watch, and clear the texture's own note, before reading the bytes. A
//! write that lands during the read then sets one of them again, and the next
//! refresh reads the texture once more.
//!
//! `TUXBOX_PLACEMENT_WATCH=0` turns this off, in XMem too, and every viewed
//! texture is digested as before.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::core::{s, w};

type WatchRange = unsafe extern "system" fn(u64, u64, *mut *const AtomicU32) -> u64;
type Rearm = unsafe extern "system" fn(u64) -> u32;
type Scan = unsafe extern "system" fn() -> u32;
type Note = unsafe extern "system" fn(u64, u64);
type Unwatch = unsafe extern "system" fn(u64);

/// XMem's write-tracking exports.
#[derive(Clone, Copy)]
pub(in super::super) struct Exports {
    pub(in super::super) watch: WatchRange,
    pub(in super::super) rearm: Rearm,
    pub(in super::super) scan: Scan,
    pub(in super::super) note: Note,
    pub(in super::super) unwatch: Unwatch,
}

fn lookup() -> Option<Exports> {
    if std::env::var("TUXBOX_PLACEMENT_WATCH").as_deref() == Ok("0") {
        return None;
    }
    // SAFETY: the names and signatures are XMem's write-tracking exports.
    unsafe {
        let module = GetModuleHandleW(w!("xmem.dll")).ok()?;
        type Symbol = unsafe extern "system" fn() -> isize;
        Some(Exports {
            watch: core::mem::transmute::<Symbol, WatchRange>(GetProcAddress(module, s!("TuxBoxWatchPhysicalRange"))?),
            rearm: core::mem::transmute::<Symbol, Rearm>(GetProcAddress(module, s!("TuxBoxRearmPhysicalWatch"))?),
            scan: core::mem::transmute::<Symbol, Scan>(GetProcAddress(module, s!("TuxBoxScanPhysicalWrites"))?),
            note: core::mem::transmute::<Symbol, Note>(GetProcAddress(module, s!("TuxBoxNotePhysicalWrite"))?),
            unwatch: core::mem::transmute::<Symbol, Unwatch>(GetProcAddress(module, s!("TuxBoxUnwatchPhysicalRange"))?),
        })
    }
}

/// Tests that install these also hold `heap::backing::TEST_SERIAL`.
#[cfg(test)]
pub(in super::super) static TEST_EXPORTS: std::sync::Mutex<Option<Exports>> = std::sync::Mutex::new(None);

fn exports() -> Option<Exports> {
    #[cfg(test)]
    if let Some(exports) = *TEST_EXPORTS.lock().unwrap_or_else(|e| e.into_inner()) {
        return Some(exports);
    }
    // The title links XMem, so it is loaded before the first device exists.
    static EXPORTS: OnceLock<Option<Exports>> = OnceLock::new();
    *EXPORTS.get_or_init(lookup)
}

/// Collects the writes the OS saw since the last scan into every watch's
/// cell, and returns how many runs of host memory that took. `None` when
/// there is no write tracking, and so nothing may be skipped.
pub(super) fn scan() -> Option<u32> {
    let exports = exports()?;
    // SAFETY: the export takes no arguments.
    Some(unsafe { (exports.scan)() })
}

/// Tells every watch over `address..address + bytes` that the range was
/// written. For writes of ours that go around the title's own stores. Call it
/// after the write.
pub(super) fn note(address: u64, bytes: u64) {
    if let Some(exports) = exports() {
        // SAFETY: the export takes any range.
        unsafe { (exports.note)(address, bytes) };
    }
}

/// XMem's watch on one texture's guest range.
pub(super) struct Watch {
    id: u64,
    cell: *const AtomicU32,
    unwatch: Unwatch,
    rearm: Rearm,
}

// SAFETY: the cell is an atomic that XMem keeps alive until `unwatch`.
unsafe impl Send for Watch {}
unsafe impl Sync for Watch {}

/// Why XMem does not track a range, as `TuxBoxRearmPhysicalWatch` returns it.
pub(super) const UNMAPPED: u32 = 1;
pub(super) const SECTION: u32 = 2;
pub(super) const HELD: u32 = 3;
pub(super) const UNBACKED: u32 = 5;

impl Watch {
    pub(super) fn new(address: u64, bytes: u64) -> Option<Self> {
        let exports = exports()?;
        let mut cell = core::ptr::null();
        // SAFETY: `cell` is a writable output.
        let id = unsafe { (exports.watch)(address, bytes, &mut cell) };
        (id != 0 && !cell.is_null()).then_some(Self { id, cell, unwatch: exports.unwatch, rearm: exports.rearm })
    }

    /// Whether no write can have reached the range since the last rearm, as of
    /// the last scan.
    pub(super) fn clean(&self) -> bool {
        // SAFETY: the cell lives until this watch is dropped.
        unsafe { &*self.cell }.load(Ordering::Acquire) == 0
    }

    /// Clears the written mark. Zero when the range is tracked, or why not.
    /// The caller reads the bytes after this, never before.
    pub(super) fn rearm(&self) -> u32 {
        // SAFETY: the watch is live.
        unsafe { (self.rearm)(self.id) }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: the watch is released once, and its cell is not read again.
        unsafe { (self.unwatch)(self.id) };
    }
}
