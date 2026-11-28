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
//! already `PAGE_NOACCESS` until a fault promotes the page) and no hold. A
//! page under a host import, which the GPU reads with no CPU access, a
//! section-backed page, a page with no view, and a page in a reservation of
//! the title's own are refused, and the provider copies such a texture back as
//! before.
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
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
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

/// The provider's function, with a guard's cookie and why its pages are
/// needed: [`FAULT`] or [`ACQUIRE`].
type Callback = unsafe extern "system" fn(u64, u32);
pub const FAULT: u32 = 0;
pub const ACQUIRE: u32 = 1;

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
    views: HashMap<usize, (u64, Vec<u64>)>,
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
        for cookie in cookies {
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
            cookies.retain(|other| *other != cookie);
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
    /// The view that alone holds the bytes of the page mapped at `at`.
    fn guardable(&self, at: usize) -> Result<(u64, usize), u32> {
        let token = *self.mappings.get(&at).ok_or(REFUSED_UNMAPPED)?;
        let page = self.pages.get(&token).ok_or(REFUSED_UNMAPPED)?;
        if page.mapped {
            return Err(REFUSED_OWN);
        }
        match &page.backing {
            PageBacking::PrivateView(view) => {
                if self.view_holds.get(view).copied().unwrap_or(0) > 0 || self.deferred_unmaps.contains_key(view) {
                    Err(REFUSED_HELD)
                } else {
                    Ok((token, *view))
                }
            }
            PageBacking::SharedSection => Err(REFUSED_SECTION),
            PageBacking::PrivateArena { .. } | PageBacking::Unbacked => Err(REFUSED_NO_VIEW),
        }
    }

    fn guard(&self, start: usize, pages: usize, cookie: u64) -> Result<*const AtomicU32, u32> {
        let mut found = Vec::new();
        found.try_reserve_exact(pages).map_err(|_| REFUSED_FAILED)?;
        if !(0..pages).any(|index| self.mappings.contains_key(&(start + index * PAGE))) {
            return Err(REFUSED_FOREIGN);
        }
        for index in 0..pages {
            let at = start + index * PAGE;
            let (token, view) = self.guardable(at)?;
            found.push((at, token, view));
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
        for &(_, token, view) in &found {
            let entry = state.views.entry(view).or_insert_with(|| (token, Vec::new()));
            if !entry.1.contains(&cookie) {
                entry.1.push(cookie);
            }
            state.tokens.insert(token, view);
            state.ever.insert(view);
        }
        EVER.store(state.ever.len(), Ordering::Release);
        let cell = Box::new(AtomicU32::new(0));
        let pointer: *const AtomicU32 = &*cell;
        state.guards.insert(cookie, Guard { cell, pages: found.into_iter().map(|(at, _, view)| (at, view)).collect() });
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
                cookies.extend(guards.iter().filter(|cookie| !cookies.contains(cookie)).copied().collect::<Vec<_>>());
            }
        }
    }
    cookies
}

/// Has the provider bring the pages of `cookies` up to date and open them.
/// Call it with no lock held. What the provider leaves guarded is opened as
/// it is and marked lost: the caller is about to use the pages either way.
pub(super) fn publish(cookies: &[u64], reason: u32) {
    let raw = CALLBACK.load(Ordering::Acquire);
    if raw != 0 {
        // SAFETY: `raw` was stored from a `Callback`.
        let callback: Callback = unsafe { core::mem::transmute(raw) };
        for &cookie in cookies {
            // SAFETY: the provider takes any cookie, known to it or not.
            unsafe { callback(cookie, reason) };
        }
    }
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
            Some((_, cookies)) => cookies.clone(),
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
    let Some((start, end)) = page_range(address, bytes) else { return REFUSED_FAILED };
    if cell.is_null() {
        return REFUSED_FAILED;
    }
    let pool = super::POOL.lock().unwrap_or_else(|e| e.into_inner());
    match pool.guard(start, (end - start) / PAGE, cookie) {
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
