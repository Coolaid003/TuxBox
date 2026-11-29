//! Keep the CPU away from pages whose latest bytes exist only on the GPU.
//!
//! The D3D12 provider keeps a desktop image for every texture the title places
//! in its own memory. When the GPU writes such a texture, the title's pages
//! are stale until the image is copied back, and copying every written texture
//! back after every batch costs seconds once render targets are placed. Most
//! of them the title never reads on the CPU. A guard lets the provider leave
//! the pages stale and still be exact: XMem makes them `PAGE_NOACCESS`, and
//! the first access calls the provider back to bring them up to date before
//! the faulting instruction runs again.
//!
//! Only a page with a single place its bytes can be reached is guarded: one
//! with a private view (its canonical CPU view; other CPU views of it are
//! already `PAGE_NOACCESS` until a fault promotes the page). A section-backed
//! page, a page with no view, a page in a reservation of the title's own, and
//! a page someone holds to read or write are refused, and the provider copies
//! such a texture back as before.
//!
//! # Pages under a host import
//!
//! The GPU reads an imported page with no CPU access, so nothing faults. Such
//! a page is guarded only when both of these hold:
//!
//! - The provider said the host's imports outlive the closing of their pages
//!   (`TuxBoxGuardHeldPages`). On a host that takes every imported page again
//!   with each submission, a closed page fails the submission.
//! - The imports reach none of the guard's bytes. A hold counts as the whole
//!   of its pages until the provider names the bytes its buffers cover
//!   (`TuxBoxNoteImportBytes`), and then as the hull of all it named. The
//!   comparison is by physical page, so another mapping of the same page does
//!   not escape it.
//!
//! A new import opens the pages it takes first, like any acquire, and its
//! hold counts whole from the moment it exists.
//!
//! # Pages shared with other textures
//!
//! A guard knows which bytes of its pages are its own. A provider that works
//! on other bytes of the same pages (`TuxBoxAcquirePhysicalBeside`) leaves the
//! guard closed and goes through `TuxBoxCopyClosedBytes`, which opens the page
//! for the copy under the guard lock. While such a hold lives no page under it
//! can be closed, so a page found open stays open.
//!
//! # Locks
//!
//! Guard state has a lock of its own, taken after the pool lock and never
//! before it. The fault handler, the store and the open take only this lock,
//! and the provider is called with no lock held. So a fault taken by XMem's
//! own code while it holds the pool lock (saving a page it unmaps, filling a
//! new view, a DirectStorage write to physical pages) is served like the
//! title's, and no XMem path needs to know about guards to read fresh bytes.
//!
//! # What cannot fault
//!
//! - The operating system refuses a protected page instead of faulting
//!   (`ReadFile`, `ReadProcessMemory`). Providers reach title memory through
//!   an acquire, which opens the guards of the pages it resolves first.
//! - A page discarded without being read (freed, or unmapped unsaved) has no
//!   bytes left to bring up to date. `Pool::touch`, which every change to a
//!   page's mappings or backing calls, drops such a page from its guards and
//!   sets [`LOST`] in their cells.
//!
//! # A store is not atomic
//!
//! The provider's bytes are stored one 64 KiB page at a time: the page is
//! opened, stored and closed under the guard lock, and the whole range opens
//! only once every byte is in place. A second thread that reads the very page
//! being stored can see part of it updated. Any other access waits.
use super::backing::{BackingRun, PageBacking};
use super::{PAGE, Pool, shared_pages};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use windows_sys::Win32::System::Memory::{MEM_COMMIT, PAGE_NOACCESS, PAGE_READWRITE};

/// Cell bit: a page left the guard without its bytes being brought up to
/// date, because the title discarded it or the provider could not open it.
pub const LOST: u32 = 1;

/// Why a range is not guarded. Zero is guarded.
pub const REFUSED_UNMAPPED: u32 = 1;
pub const REFUSED_SECTION: u32 = 2;
pub const REFUSED_HELD: u32 = 3;
pub const REFUSED_OWN: u32 = 4;
pub const REFUSED_NO_VIEW: u32 = 5;
/// No page of the range is one of XMem's physical pages.
pub const REFUSED_FOREIGN: u32 = 6;
pub const REFUSED_FAILED: u32 = 7;
pub const REFUSED_GUARDED: u32 = 8;
/// A host import may reach the bytes.
pub const REFUSED_IMPORTED: u32 = 9;

/// The provider's function, with a guard's cookie and why its pages are
/// needed: [`FAULT`] or [`ACQUIRE`].
type Callback = unsafe extern "system" fn(u64, u32);
pub const FAULT: u32 = 0;
pub const ACQUIRE: u32 = 1;
/// A provider is about to work on bytes of the guard, through
/// `TuxBoxCopyClosedBytes` where the guard stays closed. The guard may.
pub const BESIDE: u32 = 2;

/// The guard `cookie` covers bytes `lo..hi` of a page.
#[derive(Clone, Copy)]
struct Span {
    cookie: u64,
    lo: usize,
    hi: usize,
}

struct Guard {
    /// Boxed so that its address outlives moves of the map that owns it.
    cell: Box<AtomicU32>,
    /// Guest page and the view that holds its bytes, by guest page.
    pages: Vec<(usize, usize)>,
}

#[derive(Default)]
struct State {
    guards: HashMap<u64, Guard>,
    /// Protected view pages: the token whose bytes each holds, and its guards.
    views: HashMap<usize, (u64, Vec<Span>)>,
    tokens: HashMap<u64, usize>,
    /// Every view page that was ever protected. A thread whose fault was
    /// answered by another thread's finds its page here.
    ever: HashSet<usize>,
}

static GUARDS: Mutex<Option<State>> = Mutex::new(None);
/// Protected view pages. Zero keeps the fault handler and `touch` off the lock.
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
static EVER: AtomicUsize = AtomicUsize::new(0);
static CALLBACK: AtomicUsize = AtomicUsize::new(0);
/// The host's imports outlive the closing of their pages.
static CLOSE_HELD: AtomicBool = AtomicBool::new(false);

fn lock() -> std::sync::MutexGuard<'static, Option<State>> {
    GUARDS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Protects each run of adjacent pages with one call. Returns how many pages
/// were done when a call fails.
fn protect(views: &mut [usize], protection: u32) -> Result<(), usize> {
    views.sort_unstable();
    let mut first = 0;
    while first < views.len() {
        let mut last = first + 1;
        while last < views.len() && views[last] == views[last - 1] + PAGE {
            last += 1;
        }
        shared_pages::protect_private_range(views[first], (last - first) * PAGE, protection).map_err(|_| first)?;
        first = last;
    }
    Ok(())
}

impl State {
    /// Takes `view` out of every guard over it. The caller sets its protection.
    fn drop_view(&mut self, view: usize, lost: bool) {
        let Some((token, cookies)) = self.views.remove(&view) else { return };
        self.tokens.remove(&token);
        ACTIVE.fetch_sub(1, Ordering::AcqRel);
        for Span { cookie, .. } in cookies {
            if let Some(guard) = self.guards.get_mut(&cookie) {
                guard.pages.retain(|page| page.1 != view);
                if lost {
                    guard.cell.fetch_or(LOST, Ordering::AcqRel);
                }
            }
        }
    }

    /// Releases a guard and returns the views nothing guards any more.
    fn release(&mut self, cookie: u64) -> Vec<usize> {
        let Some(guard) = self.guards.remove(&cookie) else { return Vec::new() };
        let mut open = Vec::new();
        for (_, view) in guard.pages {
            let Some((token, cookies)) = self.views.get_mut(&view) else { continue };
            cookies.retain(|other| other.cookie != cookie);
            if cookies.is_empty() {
                let token = *token;
                self.views.remove(&view);
                self.tokens.remove(&token);
                ACTIVE.fetch_sub(1, Ordering::AcqRel);
                open.push(view);
            }
        }
        open
    }
}

impl Pool {
    /// Records an import hold's views, whole pages until its bytes are noted.
    /// Nothing is recorded while held pages are never closed: a view with
    /// fewer records than import holds is then refused.
    pub(super) fn note_import_hold(&mut self, hold: u64, record: &super::backing::HoldRecord) {
        if CLOSE_HELD.load(Ordering::Acquire) {
            for &view in &record.pinned_views {
                self.import_bytes.insert((view, hold), (0, PAGE));
            }
        }
    }

    pub(super) fn drop_import_hold(&mut self, hold: u64, record: &super::backing::HoldRecord) {
        if !self.import_bytes.is_empty() {
            for &view in &record.pinned_views {
                self.import_bytes.remove(&(view, hold));
            }
        }
    }

    /// Adds `first..end`, from the start of what `hold` acquired, to the bytes
    /// its buffers cover. The first call replaces the whole pages.
    fn note_import_bytes(&mut self, hold: u64, first: usize, end: usize) {
        let Some(record) = self.holds.get_mut(&hold).filter(|record| record.import && !record.tokens.is_empty()) else { return };
        let (first, end) = record.bytes.map_or((first, end), |(lo, hi)| (lo.min(first), hi.max(end)));
        record.bytes = Some((first, end));
        let mut spans: HashMap<usize, (usize, usize)> = HashMap::new();
        for (index, token) in record.tokens.iter().enumerate() {
            let Some(PageBacking::PrivateView(view)) = self.pages.get(token).map(|page| &page.backing) else { continue };
            let lo = first.saturating_sub(index * PAGE).min(PAGE);
            let hi = end.saturating_sub(index * PAGE).min(PAGE);
            if lo < hi {
                let span = spans.entry(*view).or_insert((lo, hi));
                *span = (span.0.min(lo), span.1.max(hi));
            } else {
                spans.entry(*view).or_insert((PAGE, 0));
            }
        }
        for (view, span) in spans {
            // A view this hold did not pin stays what it is.
            if let Some(entry) = self.import_bytes.get_mut(&(view, hold)) {
                *entry = span;
            }
        }
    }

    /// Why the bytes `lo..hi` of a view cannot be closed under its holds.
    fn unheld(&self, view: usize, lo: usize, hi: usize) -> Result<(), u32> {
        let holds = self.view_holds.get(&view).copied().unwrap_or(0);
        if holds == 0 {
            return Ok(());
        }
        let imports = self.tracking.import_views.get(&view).copied().unwrap_or(0);
        if holds > imports || !CLOSE_HELD.load(Ordering::Acquire) {
            return Err(REFUSED_HELD);
        }
        let (mut known, mut clear) = (0, true);
        for (_, &(from, to)) in self.import_bytes.range((view, 0)..=(view, u64::MAX)) {
            known += 1;
            clear &= hi <= from || to <= lo;
        }
        if known == imports && clear { Ok(()) } else { Err(REFUSED_IMPORTED) }
    }

    /// The view that alone holds the bytes of the page mapped at `at`, to
    /// close for its bytes `lo..hi`.
    fn guardable(&self, at: usize, lo: usize, hi: usize) -> Result<(u64, usize), u32> {
        let token = *self.mappings.get(&at).ok_or(REFUSED_UNMAPPED)?;
        let page = self.pages.get(&token).ok_or(REFUSED_UNMAPPED)?;
        if page.mapped {
            return Err(REFUSED_OWN);
        }
        match &page.backing {
            PageBacking::PrivateView(view) => {
                if self.deferred_unmaps.contains_key(view) {
                    return Err(REFUSED_HELD);
                }
                self.unheld(*view, lo, hi)?;
                Ok((token, *view))
            }
            PageBacking::SharedSection => Err(REFUSED_SECTION),
            PageBacking::PrivateArena { .. } | PageBacking::Unbacked => Err(REFUSED_NO_VIEW),
        }
    }

    /// Guards the pages around `first..last`, whose own bytes those are.
    fn guard(&self, first: usize, last: usize, cookie: u64) -> Result<*const AtomicU32, u32> {
        let start = first & !(PAGE - 1);
        let pages = (last - start).div_ceil(PAGE);
        let mut found = Vec::new();
        found.try_reserve_exact(pages).map_err(|_| REFUSED_FAILED)?;
        if !(0..pages).any(|index| self.mappings.contains_key(&(start + index * PAGE))) {
            return Err(REFUSED_FOREIGN);
        }
        for index in 0..pages {
            let at = start + index * PAGE;
            let (lo, hi) = (first.max(at) - at, last.min(at + PAGE) - at);
            let (token, view) = self.guardable(at, lo, hi)?;
            found.push((at, token, view, lo, hi));
        }
        let mut slot = lock();
        let state = slot.get_or_insert_with(State::default);
        if state.guards.contains_key(&cookie) {
            return Err(REFUSED_GUARDED);
        }
        let mut fresh: Vec<usize> = found.iter().map(|page| page.2).filter(|view| !state.views.contains_key(view)).collect();
        fresh.sort_unstable();
        fresh.dedup();
        state.guards.try_reserve(1).map_err(|_| REFUSED_FAILED)?;
        state.views.try_reserve(fresh.len()).map_err(|_| REFUSED_FAILED)?;
        state.tokens.try_reserve(fresh.len()).map_err(|_| REFUSED_FAILED)?;
        state.ever.try_reserve(fresh.len()).map_err(|_| REFUSED_FAILED)?;
        super::private_views::ensure_secondary_alias_veh();
        if let Err(done) = protect(&mut fresh, PAGE_NOACCESS) {
            let _ = protect(&mut fresh[..done], PAGE_READWRITE);
            return Err(REFUSED_FAILED);
        }
        ACTIVE.fetch_add(fresh.len(), Ordering::AcqRel);
        for &(_, token, view, lo, hi) in &found {
            let entry = state.views.entry(view).or_insert_with(|| (token, Vec::new()));
            // Two mappings of one page in the range cover it between them.
            match entry.1.iter_mut().find(|span| span.cookie == cookie) {
                Some(span) => (span.lo, span.hi) = (span.lo.min(lo), span.hi.max(hi)),
                None => entry.1.push(Span { cookie, lo, hi }),
            }
            state.tokens.insert(token, view);
            state.ever.insert(view);
        }
        EVER.store(state.ever.len(), Ordering::Release);
        let cell = Box::new(AtomicU32::new(0));
        let pointer: *const AtomicU32 = &*cell;
        state.guards.insert(cookie, Guard { cell, pages: found.into_iter().map(|(at, _, view, _, _)| (at, view)).collect() });
        Ok(pointer)
    }
}

/// Part of `Pool::touch`: something changed about `token`. A guard over it
/// holds only while its view is still the one place its bytes live.
pub(super) fn touched(pool: &Pool, token: u64) {
    if ACTIVE.load(Ordering::Acquire) == 0 {
        return;
    }
    let mut slot = lock();
    let Some(state) = slot.as_mut() else { return };
    let Some(&view) = state.tokens.get(&token) else { return };
    let intact = pool.mappings.get(&view) == Some(&token)
        && pool
            .pages
            .get(&token)
            .is_some_and(|page| !page.mapped && matches!(page.backing, PageBacking::PrivateView(at) if at == view));
    if !intact {
        // The page was discarded unread, or its bytes were read and moved, in
        // which case that read opened the guard and nothing is left here. Its
        // protection belongs to whatever the address is now.
        state.drop_view(view, true);
        // Unless a host import keeps the memory: the GPU may go on using it,
        // and nothing else resets its protection.
        if pool.view_holds.contains_key(&view) {
            let _ = protect(&mut [view], PAGE_READWRITE);
        }
    }
}

/// The guards over the pages of `runs`, which an acquire resolved.
pub(super) fn over(runs: &[BackingRun]) -> Vec<u64> {
    let mut cookies = Vec::new();
    if ACTIVE.load(Ordering::Acquire) == 0 {
        return cookies;
    }
    let slot = lock();
    let Some(state) = slot.as_ref() else { return cookies };
    for run in runs.iter().filter(|run| run.address != 0) {
        for view in (run.address as usize..(run.address + run.bytes) as usize).step_by(PAGE) {
            if let Some((_, guards)) = state.views.get(&view) {
                cookies.extend(guards.iter().map(|span| span.cookie).filter(|cookie| !cookies.contains(cookie)).collect::<Vec<_>>());
            }
        }
    }
    cookies
}

/// The guards that cover any byte of `first..end` in `runs`, which an acquire
/// resolved from the guest page `start`, and whether any page is closed.
pub(super) fn over_bytes(runs: &[BackingRun], start: usize, first: usize, end: usize) -> (Vec<u64>, bool) {
    let (mut cookies, mut closed, mut at) = (Vec::new(), false, start);
    if ACTIVE.load(Ordering::Acquire) == 0 {
        return (cookies, closed);
    }
    let slot = lock();
    let Some(state) = slot.as_ref() else { return (cookies, closed) };
    for run in runs {
        for offset in (0..run.bytes as usize).step_by(PAGE) {
            let (lo, hi) = (first.max(at), end.min(at + PAGE));
            if run.address != 0
                && let Some((_, guards)) = state.views.get(&(run.address as usize + offset))
            {
                closed = true;
                for span in guards {
                    if lo < hi && lo - at < span.hi && span.lo < hi - at && !cookies.contains(&span.cookie) {
                        cookies.push(span.cookie);
                    }
                }
            }
            at += PAGE;
        }
    }
    (cookies, closed)
}

/// Tells the provider that the pages of `cookies` are needed. Call it with no
/// lock held.
pub(super) fn ask(cookies: &[u64], reason: u32) {
    let raw = CALLBACK.load(Ordering::Acquire);
    if raw != 0 {
        // SAFETY: `raw` was stored from a `Callback`.
        let callback: Callback = unsafe { core::mem::transmute(raw) };
        for &cookie in cookies {
            // SAFETY: the provider takes any cookie, known to it or not.
            unsafe { callback(cookie, reason) };
        }
    }
}

/// Has the provider bring the pages of `cookies` up to date and open them.
/// Call it with no lock held. What the provider leaves guarded is opened as
/// it is and marked lost: the caller is about to use the pages either way.
pub(super) fn publish(cookies: &[u64], reason: u32) {
    ask(cookies, reason);
    let mut slot = lock();
    let Some(state) = slot.as_mut() else { return };
    let mut open = Vec::new();
    for cookie in cookies {
        let Some(guard) = state.guards.get(cookie) else { continue };
        let views: Vec<usize> = guard.pages.iter().map(|page| page.1).collect();
        for view in views {
            state.drop_view(view, true);
            open.push(view);
        }
    }
    let _ = protect(&mut open, PAGE_READWRITE);
}

/// Serves a fault at `page`. `Some` when the page was guarded, or was until
/// another thread's fault opened it: the faulting instruction runs again.
pub(super) fn fault(page: usize) -> Option<i32> {
    if EVER.load(Ordering::Acquire) == 0 {
        return None;
    }
    let cookies = {
        let slot = lock();
        let state = slot.as_ref()?;
        match state.views.get(&page) {
            Some((_, spans)) => spans.iter().map(|span| span.cookie).collect::<Vec<_>>(),
            None if state.ever.contains(&page) => {
                drop(slot);
                // Opened since the fault was raised, by another thread's.
                let info = shared_pages::region(page).ok()?;
                return (info.State == MEM_COMMIT && info.Protect == PAGE_READWRITE).then_some(-1);
            }
            None => return None,
        }
    };
    publish(&cookies, FAULT);
    // `publish` leaves no page of these guards protected, but the page may
    // have been guarded again since. Then the instruction faults again.
    Some(-1)
}

fn page_range(address: u64, bytes: u64) -> Option<(usize, usize)> {
    let (address, bytes) = (usize::try_from(address).ok()?, usize::try_from(bytes).ok()?);
    let end = address.checked_add(bytes)?.checked_next_multiple_of(PAGE)?;
    let start = address & !(PAGE - 1);
    (bytes != 0 && start != 0).then_some((start, end))
}

/// Registers the provider's function that brings a guard's pages up to date
/// (`TuxBoxStoreGuardedBytes`) and opens it (`TuxBoxOpenGuard`). XMem calls
/// it with the guard's cookie, the reason and no lock held, from the thread whose access
/// needs the pages: a faulting title thread, or a caller of an XMem export.
/// It must not call an XMem export other than those two.
#[unsafe(export_name = "TuxBoxSetGuardCallback")]
pub extern "system" fn set_guard_callback(callback: Option<Callback>) {
    CALLBACK.store(callback.map_or(0, |f| f as usize), Ordering::Release);
}

/// Makes `address..address + bytes`, widened to 64 KiB pages, inaccessible to
/// the CPU until the guard is opened. All of it or none: returns zero and
/// writes the guard's cell, or returns why a page cannot be guarded. The cell
/// stays readable until `TuxBoxOpenGuard`; [`LOST`] in it means a page left
/// the guard on its own.
///
/// # Safety
/// `cell` must be a writable pointer.
#[unsafe(export_name = "TuxBoxGuardPhysicalRange")]
pub unsafe extern "system" fn guard_physical_range(address: u64, bytes: u64, cookie: u64, cell: *mut *const AtomicU32) -> u32 {
    let Some((start, _)) = page_range(address, bytes) else { return REFUSED_FAILED };
    if cell.is_null() {
        return REFUSED_FAILED;
    }
    let pool = super::POOL.lock().unwrap_or_else(|e| e.into_inner());
    let first = start + (address as usize & (PAGE - 1));
    match pool.guard(first, first + bytes as usize, cookie) {
        Ok(pointer) => {
            // SAFETY: the caller's output.
            unsafe { cell.write_unaligned(pointer) };
            0
        }
        Err(reason) => reason,
    }
}

/// How many pages a guard still protects.
#[unsafe(export_name = "TuxBoxGuardedPages")]
pub extern "system" fn guarded_pages(cookie: u64) -> u64 {
    lock().as_ref().and_then(|state| state.guards.get(&cookie)).map_or(0, |guard| guard.pages.len() as u64)
}

/// Stores `data` at guest address `address`, inside a guard's range, while the
/// pages stay guarded. With `runs`, sorted `[offset, length]` pairs into
/// `data`, only those bytes are stored, and the rest of `data` is filled from
/// the memory instead: either way `data` ends as the memory's contents.
/// Returns 1 when every page of the range was stored, and 0 when one had left
/// the guard, whose part of `data` is left as it was.
///
/// # Safety
/// `data` must be writable for `len` bytes, and `runs` readable for `count`
/// pairs when it is not null.
#[unsafe(export_name = "TuxBoxStoreGuardedBytes")]
pub unsafe extern "system" fn store_guarded_bytes(cookie: u64, address: u64, data: *mut u8, len: usize, runs: *const [u64; 2], count: usize) -> i32 {
    let Ok(address) = usize::try_from(address) else { return 0 };
    if data.is_null() || address.checked_add(len).is_none() {
        return 0;
    }
    // SAFETY: the caller's array.
    let runs = (!runs.is_null()).then(|| unsafe { core::slice::from_raw_parts(runs, count) });
    let slot = lock();
    let Some(guard) = slot.as_ref().and_then(|state| state.guards.get(&cookie)) else { return 0 };
    let (mut complete, mut next) = (1, 0);
    let mut at = address;
    while at < address + len {
        let page = at & !(PAGE - 1);
        let stop = (page + PAGE).min(address + len);
        let Ok(index) = guard.pages.binary_search_by_key(&page, |entry| entry.0) else {
            complete = 0;
            at = stop;
            continue;
        };
        let host = guard.pages[index].1 + (at - page);
        if shared_pages::protect_private_range(guard.pages[index].1, PAGE, PAGE_READWRITE).is_err() {
            complete = 0;
            at = stop;
            continue;
        }
        let (lo, hi) = (at - address, stop - address);
        // SAFETY: `data[lo..hi]` is the caller's, and the page is committed
        // and writable until it is closed below, under the guard lock.
        unsafe {
            let (memory, bytes) = (host as *mut u8, data.add(lo));
            match runs {
                None => core::ptr::copy_nonoverlapping(bytes, memory, hi - lo),
                Some(runs) => {
                    let mut cursor = lo;
                    while cursor < hi {
                        while next < runs.len() && (runs[next][0] + runs[next][1]) as usize <= cursor {
                            next += 1;
                        }
                        let (from, to) = runs.get(next).map_or((hi, hi), |run| {
                            ((run[0] as usize).clamp(cursor, hi), ((run[0] + run[1]) as usize).min(hi))
                        });
                        // What no run covers comes from the memory.
                        core::ptr::copy_nonoverlapping(memory.add(cursor - lo), bytes.add(cursor - lo), from - cursor);
                        core::ptr::copy_nonoverlapping(bytes.add(from - lo), memory.add(from - lo), to - from);
                        cursor = to.max(from);
                        if from == hi {
                            break;
                        }
                    }
                }
            }
        }
        let _ = shared_pages::protect_private_range(guard.pages[index].1, PAGE, PAGE_NOACCESS);
        at = stop;
    }
    complete
}

/// Copies `len` bytes between `data` and `host`, an address inside one page of
/// a run that `TuxBoxAcquirePhysicalBeside` returned under a live hold, when
/// that page is closed. `write` is nonzero to store. Returns 0, with nothing
/// copied, when the page is open, which it then stays until the hold is
/// released. The guards over the page stay closed: the caller keeps off their
/// bytes, or orders itself against them.
///
/// # Safety
/// `data` must be valid for `len` bytes.
#[unsafe(export_name = "TuxBoxCopyClosedBytes")]
pub unsafe extern "system" fn copy_closed_bytes(host: u64, data: *mut u8, len: usize, write: i32) -> i32 {
    let Ok(host) = usize::try_from(host) else { return 0 };
    let page = host & !(PAGE - 1);
    if data.is_null() || len > page + PAGE - host || ACTIVE.load(Ordering::Acquire) == 0 {
        return 0;
    }
    let slot = lock();
    if !slot.as_ref().is_some_and(|state| state.views.contains_key(&page)) {
        return 0;
    }
    if shared_pages::protect_private_range(page, PAGE, PAGE_READWRITE).is_err() {
        return 0;
    }
    // SAFETY: the page is committed and accessible until it is closed below,
    // under the guard lock, and the caller's bytes are valid.
    unsafe {
        if write != 0 {
            core::ptr::copy_nonoverlapping(data, host as *mut u8, len);
        } else {
            core::ptr::copy_nonoverlapping(host as *const u8, data, len);
        }
    }
    let _ = shared_pages::protect_private_range(page, PAGE, PAGE_NOACCESS);
    1
}

/// Lets pages under a host import be guarded, where no import reaches the
/// guard's bytes. The provider says so when the host's imports outlive the
/// closing of their pages. Imports made before are taken to reach every byte.
#[unsafe(export_name = "TuxBoxGuardHeldPages")]
pub extern "system" fn guard_held_pages(allow: i32) {
    CLOSE_HELD.store(allow != 0, Ordering::Release);
}

/// Says that a buffer on the import under `hold` covers `bytes` bytes from
/// `offset`, counted from the start of the acquired range. Until the first
/// call the hold counts as all of its pages, and then as the hull of every
/// range named. A hold that is gone is ignored.
#[unsafe(export_name = "TuxBoxNoteImportBytes")]
pub extern "system" fn note_import_bytes(hold: u64, offset: u64, bytes: u64) {
    let (Ok(first), Ok(bytes)) = (usize::try_from(offset), usize::try_from(bytes)) else { return };
    let mut pool = super::POOL.lock().unwrap_or_else(|e| e.into_inner());
    pool.note_import_bytes(hold, first, first.saturating_add(bytes));
}

/// Opens a guard: its pages are accessible again, and its cell must not be
/// read afterwards.
#[unsafe(export_name = "TuxBoxOpenGuard")]
pub extern "system" fn open_guard(cookie: u64) {
    let mut slot = lock();
    let Some(state) = slot.as_mut() else { return };
    let mut open = state.release(cookie);
    let _ = protect(&mut open, PAGE_READWRITE);
}

#[cfg(test)]
#[path = "../tests/physical_guards.rs"]
mod tests;
