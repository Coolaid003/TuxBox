use super::super::backing::{
    BackingRun, acquire_physical_access, acquire_physical_backing_runs, acquire_physical_beside, release_physical_backing,
};
use super::super::{FLAGS, allocate, free, map, write_pages};
use super::*;
use crate::virtual_memory::virtual_alloc;
use core::ptr;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::time::Instant;
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

// The provider callback is process-wide.
static SERIAL: Mutex<()> = Mutex::new(());

/// What the stand-in provider holds for its one guarded range: the GPU's
/// bytes, which title memory lacks until the guard is opened.
struct Owned {
    cookie: u64,
    address: u64,
    bytes: Vec<u8>,
    /// Leave the guard closed, as a provider that failed would.
    stuck: bool,
}

static OWNED: Mutex<Option<Owned>> = Mutex::new(None);
static CALLS: AtomicU64 = AtomicU64::new(0);

static REASON: AtomicU64 = AtomicU64::new(u64::MAX);

unsafe extern "system" fn provider(cookie: u64, reason: u32) {
    REASON.store(reason.into(), Ordering::Release);
    CALLS.fetch_add(1, Ordering::AcqRel);
    let mut owned = OWNED.lock().unwrap_or_else(|e| e.into_inner());
    let Some(owned) = owned.as_mut().filter(|owned| owned.cookie == cookie) else { return };
    if owned.stuck {
        return;
    }
    let len = owned.bytes.len();
    unsafe { store_guarded_bytes(cookie, owned.address, owned.bytes.as_mut_ptr(), len, ptr::null(), 0) };
    open_guard(cookie);
}

/// Physical pages mapped one after another in a CPU aperture, filled with 0x11.
struct Pages {
    cpu: *mut u8,
    tokens: Vec<u64>,
}

fn aperture(pages: usize) -> *mut u8 {
    let base = unsafe { virtual_alloc(ptr::null_mut(), pages * PAGE, 0x2040_2000, 0x23, 0x2404) };
    assert!(!base.is_null());
    base.cast()
}

impl Pages {
    fn new(count: usize) -> Self {
        let mut tokens = vec![0u64; count];
        let mut allocated = count;
        assert_eq!(unsafe { allocate(FLAGS, &mut allocated, tokens.as_mut_ptr()) }, 1);
        let pages = Self { cpu: aperture(count), tokens };
        pages.map();
        unsafe { ptr::write_bytes(pages.cpu, 0x11, count * PAGE) };
        pages
    }

    fn map(&self) {
        assert_eq!(unsafe { map(self.cpu.cast(), self.tokens.len(), self.tokens.as_ptr()) }, self.cpu.cast());
    }

    fn unmap(&self) {
        assert_eq!(unsafe { map(self.cpu.cast(), self.tokens.len(), ptr::null()) }, self.cpu.cast());
    }

    fn address(&self) -> u64 {
        self.cpu as u64
    }

    fn bytes(&self) -> u64 {
        (self.tokens.len() * PAGE) as u64
    }

    fn read(&self, offset: usize) -> u8 {
        unsafe { self.cpu.add(offset).read_volatile() }
    }

    /// Guards every page, with the GPU holding `value` in each byte.
    fn guard(&self, cookie: u64, value: u8) -> *const AtomicU32 {
        set_guard_callback(Some(provider));
        CALLS.store(0, Ordering::Release);
        let mut cell = ptr::null();
        assert_eq!(unsafe { guard_physical_range(self.address(), self.bytes(), cookie, &mut cell) }, 0);
        *OWNED.lock().unwrap() =
            Some(Owned { cookie, address: self.address(), bytes: vec![value; self.bytes() as usize], stuck: false });
        cell
    }

    fn free(self, mapped: bool) {
        if mapped {
            self.unmap();
        }
        assert_eq!(unsafe { free(self.tokens.len(), self.tokens.as_ptr()) }, 1);
        assert_ne!(unsafe { VirtualFree(self.cpu.cast(), 0, MEM_RELEASE) }, 0);
    }
}

fn calls() -> u64 {
    CALLS.load(Ordering::Acquire)
}

fn readable(at: *const u8) -> bool {
    let mut byte = 0u8;
    unsafe { ReadProcessMemory(GetCurrentProcess(), at.cast(), (&raw mut byte).cast(), 1, ptr::null_mut()) != 0 }
}

#[test]
fn a_read_of_a_guarded_page_gets_the_providers_bytes_and_calls_it_once() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let pages = Pages::new(4);
    let cell = pages.guard(1, 0x77);
    assert!(!readable(pages.cpu), "a guarded page is closed to the CPU");
    assert_eq!(guarded_pages(1), 4);
    assert_eq!(calls(), 0, "nothing is brought up to date until something looks");
    assert_eq!(pages.read(2 * PAGE + 5), 0x77, "the first read sees what the GPU wrote");
    assert_eq!(calls(), 1);
    assert_eq!(REASON.load(Ordering::Acquire), u64::from(FAULT));
    for page in 0..4 {
        assert_eq!(pages.read(page * PAGE), 0x77);
        assert_eq!(pages.read(page * PAGE + PAGE - 1), 0x77);
    }
    assert_eq!(calls(), 1, "an open range does not fault again");
    assert_eq!(guarded_pages(1), 0);
    let _ = cell;
    pages.free(true);
}

#[test]
fn a_write_to_a_guarded_page_lands_over_the_providers_bytes() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let pages = Pages::new(2);
    pages.guard(2, 0x55);
    unsafe { pages.cpu.add(PAGE + 3).write_volatile(0x99) };
    assert_eq!(calls(), 1);
    assert_eq!(pages.read(PAGE + 3), 0x99, "the title's store survives");
    assert_eq!(pages.read(PAGE + 2), 0x55, "beside the bytes the GPU wrote");
    assert_eq!(pages.read(0), 0x55);
    pages.free(true);
}

#[test]
fn a_guard_refuses_pages_it_cannot_close() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let pages = Pages::new(2);
    let mut cell = ptr::null();
    // A page under a host import: the GPU reads it with no CPU access.
    let (mut run, mut count, mut hold) = ([BackingRun { address: 0, bytes: 0 }; 2], 2u32, 0u64);
    assert_eq!(unsafe { acquire_physical_backing_runs(pages.address(), pages.bytes(), run.as_mut_ptr(), &mut count, &mut hold) }, 1);
    assert_eq!(unsafe { guard_physical_range(pages.address(), pages.bytes(), 3, &mut cell) }, REFUSED_HELD);
    release_physical_backing(hold);
    assert_eq!(unsafe { guard_physical_range(pages.address(), pages.bytes(), 3, &mut cell) }, 0);
    assert_eq!(unsafe { guard_physical_range(pages.address(), pages.bytes(), 3, &mut cell) }, REFUSED_GUARDED);
    open_guard(3);
    assert!(readable(pages.cpu));
    // A second CPU view that was written through makes the page a section.
    let second = aperture(1);
    assert_eq!(unsafe { map(second.cast(), 1, &pages.tokens[1]) }, second.cast());
    unsafe { second.write_volatile(1) };
    assert_eq!(unsafe { guard_physical_range(pages.address(), pages.bytes(), 3, &mut cell) }, REFUSED_SECTION);
    assert!(readable(pages.cpu), "a refused range is left open");
    assert_eq!(unsafe { map(second.cast(), 1, ptr::null()) }, second.cast());
    // One page of the two unmapped, then memory with no physical page at all.
    assert_eq!(unsafe { map(pages.cpu.add(PAGE).cast(), 1, ptr::null()) }, unsafe { pages.cpu.add(PAGE) }.cast());
    assert_eq!(unsafe { guard_physical_range(pages.address(), pages.bytes(), 3, &mut cell) }, REFUSED_UNMAPPED);
    assert_eq!(unsafe { map(pages.cpu.cast(), 1, ptr::null()) }, pages.cpu.cast());
    assert_eq!(unsafe { guard_physical_range(pages.address(), pages.bytes(), 3, &mut cell) }, REFUSED_FOREIGN);
    pages.free(false);
}

#[test]
fn a_store_with_runs_keeps_the_memory_between_them() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let pages = Pages::new(2);
    let mut cell = ptr::null();
    assert_eq!(unsafe { guard_physical_range(pages.address(), pages.bytes(), 4, &mut cell) }, 0);
    // A mip that starts inside the first page and ends inside the second,
    // with one run that crosses the page boundary.
    let (start, len) = (PAGE - 4096, 8192usize);
    let mut data = vec![0xaau8; len];
    let runs = [[16u64, 32], [4000, 200], [8000, 192]];
    assert_eq!(unsafe { store_guarded_bytes(4, pages.address() + start as u64, data.as_mut_ptr(), len, runs.as_ptr(), runs.len()) }, 1);
    assert!(!readable(pages.cpu), "a store leaves the range closed");
    let inside = |offset: usize| runs.iter().any(|run| (run[0] as usize..(run[0] + run[1]) as usize).contains(&offset));
    for (offset, &byte) in data.iter().enumerate() {
        assert_eq!(byte, if inside(offset) { 0xaa } else { 0x11 }, "data holds the memory's bytes at {offset}");
    }
    open_guard(4);
    for offset in 0..len {
        assert_eq!(pages.read(start + offset), if inside(offset) { 0xaa } else { 0x11 }, "memory at {offset}");
    }
    assert_eq!(pages.read(start - 1), 0x11);
    assert_eq!(pages.read(start + len), 0x11);
    pages.free(true);
}

#[test]
fn pages_the_title_discards_leave_their_guard_lost_without_a_call() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let pages = Pages::new(3);
    let cell = pages.guard(5, 0x66);
    assert_eq!(unsafe { &*cell }.load(Ordering::Acquire), 0);
    // Freeing mapped pages unmaps them without saving their bytes.
    assert_eq!(unsafe { free(pages.tokens.len(), pages.tokens.as_ptr()) }, 1);
    assert_eq!(calls(), 0, "discarded bytes are not brought up to date");
    assert_eq!(unsafe { &*cell }.load(Ordering::Acquire), LOST);
    assert_eq!(guarded_pages(5), 0);
    open_guard(5);
    assert_ne!(unsafe { VirtualFree(pages.cpu.cast(), 0, MEM_RELEASE) }, 0);
}

#[test]
fn unmapping_and_mapping_again_keeps_the_providers_bytes() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let pages = Pages::new(2);
    pages.guard(6, 0x44);
    // The unmap saves the bytes, which XMem reads while it holds its lock.
    pages.unmap();
    assert_eq!(calls(), 1);
    pages.map();
    assert_eq!(pages.read(0), 0x44);
    assert_eq!(pages.read(2 * PAGE - 1), 0x44);
    assert_eq!(calls(), 1);
    pages.free(true);
}

#[test]
fn an_acquire_and_a_page_write_bring_guarded_pages_up_to_date_first() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let pages = Pages::new(2);
    pages.guard(7, 0x33);
    let (mut run, mut count, mut hold) = ([BackingRun { address: 0, bytes: 0 }; 2], 2u32, 0u64);
    assert_eq!(unsafe { acquire_physical_access(pages.address() + PAGE as u64, PAGE as u64, run.as_mut_ptr(), &mut count, &mut hold) }, 1);
    assert_eq!(calls(), 1);
    assert_eq!(REASON.load(Ordering::Acquire), u64::from(ACQUIRE));
    assert!(readable(run[0].address as *const u8), "the caller can read what it acquired");
    assert_eq!(unsafe { (run[0].address as *const u8).read_volatile() }, 0x33);
    release_physical_backing(hold);

    // A DirectStorage write to physical pages is a store by XMem itself.
    pages.guard(8, 0x22);
    let data = [0xeeu8; 16];
    assert_eq!(unsafe { write_pages(pages.tokens.as_ptr(), 2, PAGE - 8, data.as_ptr(), 16) }, 1);
    assert_eq!(calls(), 1);
    assert_eq!(pages.read(PAGE - 9), 0x22);
    assert_eq!(pages.read(PAGE - 8), 0xee);
    assert_eq!(pages.read(PAGE + 7), 0xee);
    assert_eq!(pages.read(PAGE + 8), 0x22);
    pages.free(true);
}

#[test]
fn a_second_view_reads_the_providers_bytes() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let pages = Pages::new(2);
    let second = aperture(1);
    assert_eq!(unsafe { map(second.cast(), 1, &pages.tokens[1]) }, second.cast());
    pages.guard(9, 0x5a);
    // The alias faults, and promoting the page reads its guarded view.
    assert_eq!(unsafe { second.add(77).read_volatile() }, 0x5a);
    assert_eq!(calls(), 1);
    assert_eq!(pages.read(PAGE + 77), 0x5a);
    assert_eq!(pages.read(0), 0x5a);
    assert_eq!(unsafe { map(second.cast(), 1, ptr::null()) }, second.cast());
    pages.free(true);
}

#[test]
fn a_provider_that_leaves_a_guard_closed_does_not_trap_the_thread() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let pages = Pages::new(1);
    let cell = pages.guard(10, 0x12);
    OWNED.lock().unwrap().as_mut().unwrap().stuck = true;
    assert_eq!(pages.read(9), 0x11, "the stale byte, rather than a hang");
    assert_eq!(calls(), 1);
    assert_eq!(unsafe { &*cell }.load(Ordering::Acquire), LOST);
    open_guard(10);
    pages.free(true);
}

/// Imports the pages at `address`, as the provider does for a buffer.
fn import(address: u64, bytes: u64) -> u64 {
    let (mut run, mut count, mut hold) = ([BackingRun { address: 0, bytes: 0 }; 8], 8u32, 0u64);
    assert_eq!(unsafe { acquire_physical_backing_runs(address, bytes, run.as_mut_ptr(), &mut count, &mut hold) }, 1);
    hold
}

/// Guards `bytes` at `address`: why not, or zero.
fn close(address: u64, bytes: u64, cookie: u64) -> u32 {
    let mut cell = ptr::null();
    unsafe { guard_physical_range(address, bytes, cookie, &mut cell) }
}

/// Lets held pages be guarded while it lives.
struct Closable;

impl Closable {
    fn new() -> Self {
        guard_held_pages(1);
        Self
    }
}

impl Drop for Closable {
    fn drop(&mut self) {
        guard_held_pages(0);
    }
}

#[test]
fn an_imported_page_is_guarded_where_no_import_reaches_its_bytes() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_guard_callback(Some(provider));
    let pages = Pages::new(3);
    let at = pages.address();
    let page = PAGE as u64;
    // An import from before held pages could be closed was never described.
    let early = import(at, page);
    let closable = Closable::new();
    assert_eq!(close(at, 16, 20), REFUSED_IMPORTED);
    release_physical_backing(early);
    // A hold counts as whole pages until the provider names its bytes.
    let hold = import(at, 2 * page);
    assert_eq!(close(at + page + 4096, 4096, 20), REFUSED_IMPORTED);
    note_import_bytes(hold, page - 256, 512);
    assert_eq!(close(at + page, 256, 20), REFUSED_IMPORTED, "the import's last 256 bytes");
    assert_eq!(close(at, page - 256, 20), 0, "up to its first byte");
    open_guard(20);
    assert_eq!(close(at + page + 256, 2 * page - 256, 20), 0, "and from its end, into a page nobody imports");
    open_guard(20);
    // A second buffer on the same import widens it.
    note_import_bytes(hold, page + 4096, 16);
    assert_eq!(close(at + page + 4096, 16, 20), REFUSED_IMPORTED);
    assert_eq!(close(at + page + 4112, 16, 20), 0);
    open_guard(20);
    // So does a second import, which counts whole again.
    let second = import(at + page, page);
    assert_eq!(close(at + page + 4112, 16, 20), REFUSED_IMPORTED);
    release_physical_backing(second);
    assert_eq!(close(at + page + 4112, 16, 20), 0);
    open_guard(20);
    // A host that takes imported pages again with every submission.
    drop(closable);
    assert_eq!(close(at + page + 4112, 16, 20), REFUSED_HELD);
    release_physical_backing(hold);
    assert_eq!(close(at + page + 4112, 16, 20), 0);
    open_guard(20);
    pages.free(true);
}

#[test]
fn another_mapping_of_an_imported_page_is_not_guarded_over_the_imports_bytes() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let _closable = Closable::new();
    set_guard_callback(Some(provider));
    let pages = Pages::new(1);
    let second = aperture(1);
    assert_eq!(unsafe { map(second.cast(), 1, &pages.tokens[0]) }, second.cast());
    // The buffer lies at the second address, and its bytes are the first's.
    let hold = import(second as u64, PAGE as u64);
    note_import_bytes(hold, 0x100, 0x100);
    assert_eq!(close(pages.address() + 0x180, 16, 21), REFUSED_IMPORTED);
    assert_eq!(close(pages.address() + 0x200, 16, 21), 0);
    open_guard(21);
    release_physical_backing(hold);
    assert_eq!(unsafe { map(second.cast(), 1, ptr::null()) }, second.cast());
    pages.free(true);
}

#[test]
fn a_new_import_opens_a_guarded_page_and_a_discarded_one_is_left_open() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let _closable = Closable::new();
    let pages = Pages::new(1);
    let first = import(pages.address(), PAGE as u64);
    note_import_bytes(first, 0, 0);
    pages.guard(22, 0x44);
    assert!(!readable(pages.cpu));
    let second = import(pages.address(), PAGE as u64);
    assert_eq!(calls(), 1, "the GPU may read what the new import reaches");
    assert!(readable(pages.cpu));
    assert_eq!(pages.read(5), 0x44);
    note_import_bytes(second, 0, 0);
    // The title unmaps the page while the import holds its memory, and maps
    // it again at the same place.
    let cell = pages.guard(22, 0x66);
    pages.unmap();
    assert!(calls() == 1 || unsafe { &*cell }.load(Ordering::Acquire) == LOST);
    open_guard(22);
    pages.map();
    unsafe { pages.cpu.write_volatile(9) };
    assert_eq!(pages.read(0), 9);
    // Freed while mapped, its bytes are discarded unread, and the import keeps
    // the memory.
    let cell = pages.guard(22, 0x77);
    let tokens = pages.tokens.clone();
    assert_eq!(unsafe { free(1, tokens.as_ptr()) }, 1);
    assert_eq!(calls(), 0, "nothing reads bytes that are gone");
    assert_eq!(unsafe { &*cell }.load(Ordering::Acquire), LOST);
    open_guard(22);
    assert!(readable(pages.cpu), "what the import keeps is left as any memory under an import");
    let mut token = 0u64;
    let mut count = 1;
    assert_eq!(unsafe { allocate(FLAGS, &mut count, &mut token) }, 1);
    assert_eq!(unsafe { map(pages.cpu.cast(), 1, &token) }, pages.cpu.cast());
    assert!(readable(pages.cpu), "the page mapped there now is open");
    release_physical_backing(second);
    release_physical_backing(first);
    Pages { cpu: pages.cpu, tokens: vec![token] }.free(true);
}

#[test]
fn a_neighbour_of_a_guards_bytes_is_worked_on_with_the_guard_closed() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // Closing pages under an import does not make a short hold closable.
    let _closable = Closable::new();
    let pages = Pages::new(2);
    let at = pages.address();
    set_guard_callback(Some(provider));
    CALLS.store(0, Ordering::Release);
    // A texture over the first page and a half, and one over the rest.
    let own = PAGE + PAGE / 2;
    assert_eq!(close(at, own as u64, 23), 0);
    *OWNED.lock().unwrap() = Some(Owned { cookie: 23, address: at, bytes: vec![0x99; own], stuck: false });
    let (mut run, mut count, mut hold) = ([BackingRun { address: 0, bytes: 0 }; 2], 2u32, 0u64);
    let beside = |address: u64, bytes: u64, run: &mut [BackingRun; 2], count: &mut u32, hold: &mut u64| {
        *count = 2;
        unsafe { acquire_physical_beside(address, bytes, run.as_mut_ptr(), count, hold) }
    };
    assert_eq!(beside(at + own as u64, 256, &mut run, &mut count, &mut hold), 2, "its page is closed");
    assert_eq!((count, run[0].bytes, calls()), (1, PAGE as u64, 0));
    let host = run[0].address + (PAGE / 2) as u64;
    let mut seen = [0u8; 256];
    assert_eq!(unsafe { copy_closed_bytes(host, seen.as_mut_ptr(), 256, 0) }, 1);
    assert_eq!(seen, [0x11; 256]);
    let mut bytes = [0x55u8; 256];
    assert_eq!(unsafe { copy_closed_bytes(host, bytes.as_mut_ptr(), 256, 1) }, 1);
    assert!(!readable(pages.cpu) && !readable(unsafe { pages.cpu.add(own) }), "the guard is still closed");
    assert_eq!(calls(), 0, "and its provider was not asked for bytes nobody needs");
    // No page under the hold is closed while it lives, and an open one stays so.
    assert_eq!(close(at + own as u64, 256, 24), REFUSED_HELD);
    open_guard(23);
    assert_eq!(unsafe { copy_closed_bytes(host, bytes.as_mut_ptr(), 256, 0) }, 0, "an open page is the caller's to read");
    assert_eq!(close(at, own as u64, 23), REFUSED_HELD);
    release_physical_backing(hold);
    assert_eq!(pages.read(own), 0x55);
    assert_eq!(pages.read(own - 1), 0x11);
    // The guard's own bytes: its provider is asked, and what it leaves closed
    // is worked around instead of opened.
    assert_eq!(close(at, own as u64, 23), 0);
    assert_eq!(beside(at + own as u64 - 1, 2, &mut run, &mut count, &mut hold), 1);
    assert_eq!((calls(), REASON.load(Ordering::Acquire)), (1, u64::from(BESIDE)));
    assert_eq!(pages.read(own - 1), 0x99);
    release_physical_backing(hold);
    assert_eq!(close(at, own as u64, 23), 0);
    OWNED.lock().unwrap().as_mut().unwrap().stuck = true;
    assert_eq!(beside(at, 16, &mut run, &mut count, &mut hold), 2);
    assert!(!readable(pages.cpu));
    release_physical_backing(hold);
    open_guard(23);
    pages.free(true);
}

#[test]
fn two_guards_over_one_page_are_both_brought_up_to_date_by_a_fault() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let pages = Pages::new(1);
    let half = (PAGE / 2) as u64;
    set_guard_callback(Some(provider));
    assert_eq!(close(pages.address(), half, 25), 0);
    assert_eq!(close(pages.address() + half, half, 26), 0);
    open_guard(25);
    assert!(!readable(pages.cpu), "the other guard still covers the page");
    assert_eq!(close(pages.address(), half, 25), 0);
    CALLS.store(0, Ordering::Release);
    *OWNED.lock().unwrap() = Some(Owned { cookie: 25, address: pages.address(), bytes: vec![0x31; PAGE / 2], stuck: false });
    assert_eq!(pages.read(1), 0x31);
    assert_eq!(calls(), 2);
    assert_eq!(pages.read(PAGE - 1), 0x11);
    open_guard(25);
    open_guard(26);
    pages.free(true);
}

/// `cargo test --release -- --ignored --nocapture guard_cost`: what a guard
/// costs, with a provider whose bytes are ready.
#[test]
#[ignore]
fn guard_cost() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_guard_callback(Some(provider));
    for count in [1usize, 16, 256, 4096] {
        let pages = Pages::new(count);
        let rounds = 20u64;
        let (mut close, mut fault) = (0u128, 0u128);
        *OWNED.lock().unwrap() =
            Some(Owned { cookie: 0, address: pages.address(), bytes: vec![0x3c; pages.bytes() as usize], stuck: false });
        for round in 0..rounds {
            OWNED.lock().unwrap().as_mut().unwrap().cookie = 100 + round;
            let mut cell = ptr::null();
            let begin = Instant::now();
            assert_eq!(unsafe { guard_physical_range(pages.address(), pages.bytes(), 100 + round, &mut cell) }, 0);
            close += begin.elapsed().as_nanos();
            let begin = Instant::now();
            assert_eq!(pages.read(0), 0x3c);
            fault += begin.elapsed().as_nanos();
        }
        let mib = (count * PAGE) as f64 / (1 << 20) as f64;
        println!(
            "{count} pages ({mib} MiB): close {:.1} us, first access (fault, store, open) {:.1} us, {:.3} ms/MiB",
            close as f64 / rounds as f64 / 1e3,
            fault as f64 / rounds as f64 / 1e3,
            fault as f64 / rounds as f64 / 1e6 / mib,
        );
        pages.free(true);
    }
}
