//! Private anonymous physical backings and lifetime holds for zero-copy GPU imports (#191).
use super::{PAGE, Pool, shared_pages};
use core::ptr;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    ERROR_INVALID_ADDRESS, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_NOT_ENOUGH_MEMORY,
    ERROR_NOT_FOUND, ERROR_NOT_SUPPORTED, GetLastError, SetLastError,
};
use windows_sys::Win32::System::Diagnostics::Debug::OutputDebugStringA;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
};

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackingRun {
    pub address: u64,
    pub bytes: u64,
}

/// Owned private anonymous allocation backing GPU-only alias pages when no
/// live CPU view covers them.
pub(super) struct PrivateArena {
    base: usize,
    bytes: usize,
    /// The OS records writes to this allocation (`MEM_WRITE_WATCH`).
    watched: bool,
}

impl PrivateArena {
    pub(super) fn new(bytes: usize) -> Result<Arc<Self>, u32> {
        if bytes == 0 || !bytes.is_multiple_of(PAGE) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let flag = shared_pages::watch_flag(super::tracking::enabled());
        // SAFETY: `ptr::null()` asks the OS for a private anonymous region.
        let allocate = |flag| unsafe { VirtualAlloc(ptr::null(), bytes, MEM_RESERVE | MEM_COMMIT | flag, PAGE_READWRITE) };
        let mut base = allocate(flag);
        let watched = flag != 0 && !base.is_null();
        if base.is_null() && flag != 0 {
            let error = unsafe { GetLastError() };
            base = allocate(0);
            if base.is_null() {
                unsafe { SetLastError(error) };
            } else {
                shared_pages::watch_refused();
            }
        }
        if base.is_null() {
            return Err(match unsafe { GetLastError() } {
                0 => ERROR_NOT_ENOUGH_MEMORY,
                error => error,
            });
        }
        Ok(Arc::new(Self {
            base: base.addr(),
            bytes,
            watched,
        }))
    }

    pub(super) fn base(&self) -> usize {
        self.base
    }

    pub(super) fn bytes(&self) -> usize {
        self.bytes
    }

    pub(super) fn watched(&self) -> bool {
        self.watched
    }
}

impl Drop for PrivateArena {
    fn drop(&mut self) {
        if self.base != 0 {
            // SAFETY: `self.base` was committed via `VirtualAlloc(MEM_RESERVE | MEM_COMMIT)` above.
            let _ = unsafe { VirtualFree(self.base as _, 0, MEM_RELEASE) };
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BackingOrigin {
    PrivateView,
    PrivateArena(usize),
    SharedSection,
}

#[derive(Clone, Default)]
pub(super) enum PageBacking {
    #[default]
    Unbacked,
    PrivateView(usize),
    PrivateArena {
        arena: Arc<PrivateArena>,
        offset: usize,
    },
    SharedSection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeferredKind {
    PrivatePlaceholder,
    SectionPlaceholder,
    LegacyCommit,
}

pub(super) struct HoldRecord {
    pub(super) arenas: Vec<Arc<PrivateArena>>,
    pub(super) pinned_views: Vec<usize>,
    /// The pages resolved. Kept for an import, whose release they hear of.
    pub(super) tokens: Vec<u64>,
    /// A host import may live as long as this hold, so the GPU can write the
    /// memory with no CPU store. False for a short read or write by a caller
    /// that notes its own writes.
    pub(super) import: bool,
    /// The bytes of the import its buffers cover, from its start, once the
    /// provider named some (`TuxBoxNoteImportBytes`).
    pub(super) bytes: Option<(usize, usize)>,
}

fn failure(code: u32) -> i32 {
    unsafe { SetLastError(code) };
    0
}

pub(super) type BackingInvalidationCallback = unsafe extern "system" fn(u64, u64);

static BACKING_INVALIDATION_CB: AtomicUsize = AtomicUsize::new(0);

pub(super) fn notify_backing_invalidated(vas: &[usize]) {
    let raw = BACKING_INVALIDATION_CB.load(Ordering::Acquire);
    if raw == 0 || vas.is_empty() {
        return;
    }
    // SAFETY: `raw` was stored from a valid `BackingInvalidationCallback` pointer.
    let cb: BackingInvalidationCallback = unsafe { core::mem::transmute(raw) };
    for &va in vas {
        unsafe { cb(va as u64, PAGE as u64) };
    }
}

impl Pool {
    pub(super) fn has_hold(&self, start: usize, end: usize) -> bool {
        (start..end)
            .step_by(PAGE)
            .any(|va| self.view_holds.get(&va).copied().unwrap_or(0) > 0)
    }

    pub(super) fn arena_has_hold(&self, base: usize) -> bool {
        self.arena_holds.get(&base).copied().unwrap_or(0) > 0
    }

    /// Resolve a 64 KiB-aligned guest range into canonical `MEM_PRIVATE` host
    /// runs (promoting GPU-alias-only unbacked tokens into a private arena once)
    /// and a `HoldRecord` that keeps every backing live until released.
    pub(super) fn resolve_backings(
        &mut self,
        address: usize,
        bytes: usize,
    ) -> Result<(Vec<BackingRun>, HoldRecord), u32> {
        let Some(end) = address.checked_add(bytes) else {
            return Err(ERROR_INVALID_PARAMETER);
        };
        if address == 0 || bytes == 0 || !address.is_multiple_of(PAGE) || !bytes.is_multiple_of(PAGE) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let count = bytes / PAGE;
        let mut guest_tokens = Vec::new();
        guest_tokens
            .try_reserve_exact(count)
            .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
        let mut mapped_count = 0usize;
        let mut unmapped_count = 0usize;
        for va in (address..end).step_by(PAGE) {
            match self.mappings.get(&va).copied() {
                Some(token) => {
                    mapped_count += 1;
                    guest_tokens.push((va, token));
                }
                None => unmapped_count += 1,
            }
        }
        if mapped_count == 0 {
            let in_xmem_aperture = (address..end).step_by(PAGE).any(|va| {
                self.deferred_unmaps.contains_key(&va)
                    || self.private_span(va).is_some()
                    || self.aperture(va).is_some()
            });
            return Err(if in_xmem_aperture {
                ERROR_INVALID_ADDRESS
            } else {
                ERROR_NOT_FOUND
            });
        }
        if unmapped_count != 0 {
            return Err(ERROR_INVALID_ADDRESS);
        }

        let mut seen_unbacked = HashSet::new();
        let mut unbacked = Vec::new();
        for &(_, token) in &guest_tokens {
            let page = &self.pages[&token];
            if matches!(page.backing, PageBacking::Unbacked) && seen_unbacked.insert(token) {
                unbacked.push(token);
            }
        }

        if !unbacked.is_empty() {
            let arena = PrivateArena::new(unbacked.len() * PAGE)?;
            for (slot, &token) in unbacked.iter().enumerate() {
                let page = &self.pages[&token];
                let dst = (arena.base() + slot * PAGE) as *mut u8;
                if !page.saved.is_empty() {
                    // SAFETY: `dst` points into a freshly committed `PAGE`-byte arena slot.
                    unsafe { ptr::copy_nonoverlapping(page.saved.as_ptr(), dst, PAGE) };
                } else if page.has_section_data {
                    page.section.read_into(page.offset, dst)?;
                }
            }
            for (slot, &token) in unbacked.iter().enumerate() {
                let page = self.pages.get_mut(&token).expect("mapped token exists");
                page.saved = Vec::new();
                page.backing = PageBacking::PrivateArena {
                    arena: Arc::clone(&arena),
                    offset: slot * PAGE,
                };
                self.touch(token);
            }
        }

        let mut runs: Vec<BackingRun> = Vec::new();
        let mut last_origin: Option<BackingOrigin> = None;
        let mut pinned_views = Vec::new();
        let mut pinned_set = HashSet::new();
        let mut arenas: Vec<Arc<PrivateArena>> = Vec::new();
        let mut arena_set = HashSet::new();
        for &(va, token) in &guest_tokens {
            let (host, origin) = match &self.pages[&token].backing {
                PageBacking::PrivateView(view_va) => {
                    if pinned_set.insert(*view_va) {
                        pinned_views.push(*view_va);
                    }
                    (*view_va as u64, BackingOrigin::PrivateView)
                }
                PageBacking::PrivateArena { arena, offset } => {
                    let arena_ptr = Arc::as_ptr(arena) as usize;
                    if arena_set.insert(arena_ptr) {
                        arenas.push(Arc::clone(arena));
                    }
                    ((arena.base() + *offset) as u64, BackingOrigin::PrivateArena(arena_ptr))
                }
                PageBacking::SharedSection => {
                    if pinned_set.insert(va) {
                        pinned_views.push(va);
                    }
                    (va as u64, BackingOrigin::SharedSection)
                }
                PageBacking::Unbacked => unreachable!("all unbacked tokens received a PrivateArena"),
            };
            if last_origin == Some(origin)
                && let Some(last) = runs.last_mut()
                && last.address + last.bytes == host
            {
                last.bytes += PAGE as u64;
            } else {
                runs.push(BackingRun { address: host, bytes: PAGE as u64 });
            }
            last_origin = Some(origin);
        }
        let tokens = guest_tokens.into_iter().map(|(_, token)| token).collect();
        Ok((runs, HoldRecord { arenas, pinned_views, tokens, import: true, bytes: None }))
    }

    fn trace_backing_stats(&self) {
        static ENABLED: OnceLock<bool> = OnceLock::new();
        if !*ENABLED.get_or_init(|| {
            std::env::var("TUXBOX_TRACE_XMEM_BACKING").as_deref() == Ok("1")
        }) {
            return;
        }
        static LAST_LOG: Mutex<Option<Instant>> = Mutex::new(None);
        let now = Instant::now();
        {
            let mut last = LAST_LOG.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = *last
                && now.duration_since(prev) < Duration::from_secs(5)
            {
                return;
            }
            *last = Some(now);
        }
        let mut seen_arenas: HashMap<usize, usize> = HashMap::new();
        for page in self.pages.values() {
            if let PageBacking::PrivateArena { arena, .. } = &page.backing {
                seen_arenas.entry(arena.base()).or_insert_with(|| arena.bytes());
            }
        }
        for record in self.holds.values() {
            for arena in &record.arenas {
                seen_arenas.entry(arena.base()).or_insert_with(|| arena.bytes());
            }
        }
        let arena_bytes: usize = seen_arenas.values().sum();
        let page_mib = (self.pages.len() * PAGE) >> 20;
        let view_mib = (self.view_holds.len() * PAGE) >> 20;
        let arena_mib = arena_bytes >> 20;
        let msg = format!(
            "TuxBox xmem: backing stats pages={} ({} MiB) holds={} view_holds={} ({} MiB) arena_holds={} live_arenas={} ({} MiB) deferred={}\n\0",
            self.pages.len(),
            page_mib,
            self.holds.len(),
            self.view_holds.len(),
            view_mib,
            self.arena_holds.len(),
            seen_arenas.len(),
            arena_mib,
            self.deferred_unmaps.len(),
        );
        // SAFETY: `msg` is nul-terminated.
        unsafe { OutputDebugStringA(msg.as_ptr()) };
    }

    pub(super) fn commit_hold(&mut self, mut record: HoldRecord) -> Result<u64, u32> {
        if !record.import {
            record.tokens = Vec::new();
        }
        if record.import {
            let tracking = &mut self.tracking;
            tracking
                .import_views
                .try_reserve(record.pinned_views.len())
                .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
            tracking
                .import_arenas
                .try_reserve(record.arenas.len())
                .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
            for &va in &record.pinned_views {
                *tracking.import_views.entry(va).or_insert(0) += 1;
            }
            for arena in &record.arenas {
                *tracking.import_arenas.entry(arena.base()).or_insert(0) += 1;
            }
            // The GPU can now write these pages without a CPU store.
            for index in 0..record.tokens.len() {
                self.touch(record.tokens[index]);
            }
        }
        self.next_hold += 1;
        let id = self.next_hold;
        self.holds
            .try_reserve(1)
            .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
        self.view_holds
            .try_reserve(record.pinned_views.len())
            .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
        self.arena_holds
            .try_reserve(record.arenas.len())
            .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
        for &va in &record.pinned_views {
            *self.view_holds.entry(va).or_insert(0) += 1;
        }
        for arena in &record.arenas {
            *self.arena_holds.entry(arena.base()).or_insert(0) += 1;
        }
        if record.import {
            self.note_import_hold(id, &record);
        }
        self.holds.insert(id, record);
        self.trace_backing_stats();
        Ok(id)
    }

    pub(super) fn release_hold(&mut self, id: u64) -> Option<Vec<Arc<PrivateArena>>> {
        let record = self.holds.remove(&id)?;
        if record.import {
            self.drop_import_hold(id, &record);
            // A watch over these pages is checked once more, and its rearm
            // finds them free of the import.
            for token in &record.tokens {
                self.touch(*token);
            }
            let tracking = &mut self.tracking;
            for va in &record.pinned_views {
                if let Some(count) = tracking.import_views.get_mut(va) {
                    *count -= 1;
                    if *count == 0 {
                        tracking.import_views.remove(va);
                    }
                }
            }
            for arena in &record.arenas {
                if let Some(count) = tracking.import_arenas.get_mut(&arena.base()) {
                    *count -= 1;
                    if *count == 0 {
                        tracking.import_arenas.remove(&arena.base());
                    }
                }
            }
        }
        for arena in &record.arenas {
            let base = arena.base();
            if let Some(count) = self.arena_holds.get_mut(&base) {
                *count -= 1;
                if *count == 0 {
                    self.arena_holds.remove(&base);
                }
            }
        }
        let mut released_vas = Vec::new();
        for &va in &record.pinned_views {
            if let Some(count) = self.view_holds.get_mut(&va) {
                *count -= 1;
                if *count == 0 {
                    self.view_holds.remove(&va);
                    released_vas.push(va);
                }
            }
        }
        self.flush_deferred_unmaps(&released_vas);
        self.trace_backing_stats();
        Some(record.arenas)
    }

    fn flush_deferred_unmaps(&mut self, released_vas: &[usize]) {
        if self.deferred_unmaps.is_empty() || released_vas.is_empty() {
            return;
        }
        let mut section_spans_to_clean: HashMap<usize, usize> = HashMap::new();
        let mut legacy_or_single = Vec::new();
        for &va in released_vas {
            if self.view_holds.contains_key(&va) {
                continue;
            }
            let Some(&kind) = self.deferred_unmaps.get(&va) else {
                continue;
            };
            match kind {
                DeferredKind::LegacyCommit => legacy_or_single.push((va, kind)),
                DeferredKind::SectionPlaceholder => {
                    if let Some((&lo, &hi)) = self.views.range(..=va).next_back()
                        && va < hi
                    {
                        section_spans_to_clean.insert(lo, hi);
                    } else {
                        legacy_or_single.push((va, kind));
                    }
                }
                DeferredKind::PrivatePlaceholder => {
                    if let Some((lo, mut span)) = self.private_span(va) {
                        self.deferred_unmaps.remove(&va);
                        span.deferred -= 1;
                        if span.mapped == 0 && span.deferred == 0 && !self.has_hold(lo, span.end) {
                            if let Some((base, extent)) = self.aperture(lo)
                                && shared_pages::unmap_private_range(lo, span.end - lo).is_ok()
                            {
                                self.private_views.remove(&lo);
                                self.release_aperture_pages(base, extent, (span.end - lo) / PAGE);
                            } else {
                                span.deferred += 1;
                                self.private_views.insert(lo, span);
                                self.deferred_unmaps.insert(va, kind);
                            }
                        } else if shared_pages::decommit_private_range(va, PAGE).is_ok() {
                            self.private_views.insert(lo, span);
                        } else {
                            span.deferred += 1;
                            self.private_views.insert(lo, span);
                            self.deferred_unmaps.insert(va, kind);
                        }
                    }
                }
            }
        }
        for (va, kind) in legacy_or_single {
            if self.view_holds.contains_key(&va) {
                continue;
            }
            match kind {
                DeferredKind::LegacyCommit => {
                    if unsafe { VirtualFree(va as _, PAGE, MEM_DECOMMIT) } != 0 {
                        self.deferred_unmaps.remove(&va);
                    }
                }
                DeferredKind::SectionPlaceholder => {
                    if let Some((base, extent)) = self.aperture(va)
                        && shared_pages::unmap(va).is_ok()
                    {
                        self.deferred_unmaps.remove(&va);
                        self.release_aperture_pages(base, extent, 1);
                    }
                }
                DeferredKind::PrivatePlaceholder => {}
            }
        }
        for (lo, hi) in section_spans_to_clean {
            if self.has_hold(lo, hi) {
                continue;
            }
            self.reconcile_deferred_section_span(lo, hi);
        }
    }

    pub(super) fn release_aperture_pages(&mut self, base: usize, extent: usize, count: usize) {
        if let Some(entry) = self.apertures.get_mut(&base) {
            if entry.1 <= count {
                if shared_pages::coalesce(base, extent).is_ok() {
                    self.apertures.remove(&base);
                } else {
                    entry.1 = 0;
                }
            } else {
                entry.1 -= count;
            }
        }
    }

    fn reconcile_deferred_section_span(&mut self, lo: usize, hi: usize) {
        let Some((base, extent)) = self.aperture(lo) else {
            return;
        };
        let live_runs = self.collect_live_runs(lo, hi);
        let Some(&first_token) = live_runs
            .first()
            .and_then(|&(a, _)| self.mappings.get(&a))
            .or_else(|| None)
        else {
            if shared_pages::unmap(lo).is_ok() {
                for va in (lo..hi).step_by(PAGE) {
                    self.deferred_unmaps.remove(&va);
                }
                self.views.remove(&lo);
                self.release_aperture_pages(base, extent, (hi - lo) / PAGE);
            }
            return;
        };
        let section = Arc::clone(&self.pages[&first_token].section);
        let first_offset = self.pages[&first_token].offset;
        let run_base_va = live_runs[0].0;
        if shared_pages::unmap(lo).is_err() {
            return;
        }
        for va in (lo..hi).step_by(PAGE) {
            self.deferred_unmaps.remove(&va);
        }
        self.views.remove(&lo);
        let mut restored_pages = 0usize;
        for &(r_lo, r_hi) in &live_runs {
            let offset = first_offset + (r_lo as isize - run_base_va as isize) as u64;
            if let Ok(info) = shared_pages::region(r_lo)
                && shared_pages::isolate_range(r_lo, r_hi - r_lo, &info).is_ok()
                && section.map_range(offset, r_lo, r_hi - r_lo).is_ok()
            {
                self.views.insert(r_lo, r_hi);
                restored_pages += (r_hi - r_lo) / PAGE;
            }
        }
        let dropped = (hi - lo) / PAGE - restored_pages;
        if dropped > 0 {
            self.release_aperture_pages(base, extent, dropped);
        }
    }

    pub(super) fn collect_live_runs(&self, lo: usize, hi: usize) -> Vec<(usize, usize)> {
        let mut runs = Vec::new();
        let mut cur_start: Option<usize> = None;
        for va in (lo..hi).step_by(PAGE) {
            if !self.deferred_unmaps.contains_key(&va) && self.mappings.contains_key(&va) {
                cur_start.get_or_insert(va);
            } else if let Some(start) = cur_start.take() {
                runs.push((start, va));
            }
        }
        if let Some(start) = cur_start {
            runs.push((start, hi));
        }
        runs
    }
}

/// Resolve a 64 KiB-aligned guest range to one contiguous `MEM_PRIVATE` host
/// range and pin its backing until `TuxBoxReleasePhysicalBacking(hold)`.
///
/// # Safety
/// `backing` and `hold` must be writable 8-byte aligned outputs.
#[unsafe(export_name = "TuxBoxAcquirePhysicalBacking")]
pub unsafe extern "system" fn acquire_physical_backing(
    address: u64,
    bytes: u64,
    backing: *mut u64,
    hold: *mut u64,
) -> i32 {
    if backing.is_null() || hold.is_null() {
        return failure(ERROR_INVALID_PARAMETER);
    }
    let (Ok(addr), Ok(len)) = (usize::try_from(address), usize::try_from(bytes)) else {
        return failure(ERROR_INVALID_PARAMETER);
    };
    let mut pool = super::POOL.lock().unwrap_or_else(|e| e.into_inner());
    let (runs, record) = loop {
        let resolved = match pool.resolve_backings(addr, len) {
            Ok(ok) => ok,
            Err(error) => return failure(error),
        };
        // The caller is about to read these pages, or have the GPU read them.
        let guards = super::guards::over(&resolved.0);
        if guards.is_empty() {
            break resolved;
        }
        drop(pool);
        super::guards::publish(&guards, super::guards::ACQUIRE);
        pool = super::POOL.lock().unwrap_or_else(|e| e.into_inner());
    };
    if runs.len() != 1 {
        return failure(ERROR_NOT_SUPPORTED);
    }
    let cookie = match pool.commit_hold(record) {
        Ok(cookie) => cookie,
        Err(error) => return failure(error),
    };
    unsafe {
        backing.write_unaligned(runs[0].address);
        hold.write_unaligned(cookie);
    }
    1
}

/// Resolve a 64 KiB-aligned guest range to an ordered slice of 64 KiB-aligned
/// `MEM_PRIVATE` host runs and pin all backings under a single `hold`.
///
/// # Safety
/// `count` and `hold` must be writable; `runs` must hold `*count` entries on
/// entry when non-null.
#[unsafe(export_name = "TuxBoxAcquirePhysicalBackingRuns")]
pub unsafe extern "system" fn acquire_physical_backing_runs(
    address: u64,
    bytes: u64,
    runs: *mut BackingRun,
    count: *mut u32,
    hold: *mut u64,
) -> i32 {
    unsafe { acquire_runs(address, bytes, runs, count, hold, Purpose::Import) }
}

/// `TuxBoxAcquirePhysicalBackingRuns` for a caller that reads or writes the
/// memory itself and releases the hold straight away. Two things differ.
///
/// Write watches over the pages stay tracked, which a hold for a host import
/// ends: a caller that writes through this hold calls
/// `TuxBoxNotePhysicalWrite` afterwards.
///
/// A range with unmapped pages is not refused, as long as one page is mapped:
/// a stretch with nothing mapped comes back as a run whose address is zero. A
/// title leaves the large mips of a streamed texture unmapped, and the rest of
/// the texture is still there to read.
///
/// # Safety
/// As `TuxBoxAcquirePhysicalBackingRuns`.
#[unsafe(export_name = "TuxBoxAcquirePhysicalAccess")]
pub unsafe extern "system" fn acquire_physical_access(
    address: u64,
    bytes: u64,
    runs: *mut BackingRun,
    count: *mut u32,
    hold: *mut u64,
) -> i32 {
    unsafe { acquire_runs(address, bytes, runs, count, hold, Purpose::Access) }
}

/// `TuxBoxAcquirePhysicalAccess` for the bytes `address..address + bytes`,
/// which need not be aligned; the runs cover the pages around them.
///
/// Guards over other bytes of those pages stay closed. The provider is called
/// for the guards over these bytes, with the reason 2, and may leave them
/// closed too. Returns 2 when a page is closed, which the caller then works on
/// through `TuxBoxCopyClosedBytes`, and 1 when none is. No page is closed
/// while the hold lives.
///
/// # Safety
/// As `TuxBoxAcquirePhysicalBackingRuns`.
#[unsafe(export_name = "TuxBoxAcquirePhysicalBeside")]
pub unsafe extern "system" fn acquire_physical_beside(
    address: u64,
    bytes: u64,
    runs: *mut BackingRun,
    count: *mut u32,
    hold: *mut u64,
) -> i32 {
    unsafe { acquire_runs(address, bytes, runs, count, hold, Purpose::Beside) }
}

impl Pool {
    /// `resolve_backings` over the mapped stretches of a range, with a run at
    /// address zero for each stretch where nothing is mapped.
    fn resolve_mapped_backings(&mut self, address: usize, bytes: usize) -> Result<(Vec<BackingRun>, HoldRecord), u32> {
        let whole = self.resolve_backings(address, bytes);
        if !matches!(whole, Err(ERROR_INVALID_ADDRESS)) {
            return whole;
        }
        let end = address + bytes;
        let mut runs: Vec<BackingRun> = Vec::new();
        let mut record = HoldRecord { arenas: Vec::new(), pinned_views: Vec::new(), tokens: Vec::new(), import: false, bytes: None };
        let mut at = address;
        while at < end {
            let mapped = self.mappings.contains_key(&at);
            let mut stop = at + PAGE;
            while stop < end && self.mappings.contains_key(&stop) == mapped {
                stop += PAGE;
            }
            if mapped {
                let (found, part) = self.resolve_backings(at, stop - at)?;
                runs.try_reserve(found.len()).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
                runs.extend(found);
                record.arenas.extend(part.arenas);
                record.pinned_views.extend(part.pinned_views);
            } else {
                runs.try_reserve(1).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
                runs.push(BackingRun { address: 0, bytes: (stop - at) as u64 });
            }
            at = stop;
        }
        if runs.iter().all(|run| run.address == 0) {
            return Err(ERROR_INVALID_ADDRESS);
        }
        // Two stretches can share a pinned view or an arena; count each once.
        record.pinned_views.sort_unstable();
        record.pinned_views.dedup();
        record.arenas.sort_unstable_by_key(|arena| arena.base());
        record.arenas.dedup_by_key(|arena| arena.base());
        Ok((runs, record))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    /// A host import, which may live as long as its hold.
    Import,
    /// A short read or write of the pages.
    Access,
    /// The same, of some bytes, around the guards over the others.
    Beside,
}

unsafe fn acquire_runs(
    address: u64,
    bytes: u64,
    runs: *mut BackingRun,
    count: *mut u32,
    hold: *mut u64,
    purpose: Purpose,
) -> i32 {
    let import = purpose == Purpose::Import;
    if count.is_null() || hold.is_null() {
        return failure(ERROR_INVALID_PARAMETER);
    }
    let (Ok(mut addr), Ok(mut len)) = (usize::try_from(address), usize::try_from(bytes)) else {
        return failure(ERROR_INVALID_PARAMETER);
    };
    let first = addr;
    let Some(end) = addr.checked_add(len) else { return failure(ERROR_INVALID_PARAMETER) };
    if purpose == Purpose::Beside {
        let Some(page_end) = end.checked_next_multiple_of(PAGE) else { return failure(ERROR_INVALID_PARAMETER) };
        addr &= !(PAGE - 1);
        len = page_end - addr;
    }
    let mut pool = super::POOL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut asked, mut closed) = (false, false);
    let (resolved, mut record) = loop {
        let resolved = if import { pool.resolve_backings(addr, len) } else { pool.resolve_mapped_backings(addr, len) };
        let resolved = match resolved {
            Ok(ok) => ok,
            Err(error) => return failure(error),
        };
        if purpose == Purpose::Beside {
            let (guards, any) = super::guards::over_bytes(&resolved.0, addr, first, end);
            closed = any;
            if asked || guards.is_empty() {
                break resolved;
            }
            // Once: what the provider leaves closed, the caller works around.
            asked = true;
            drop(pool);
            super::guards::ask(&guards, super::guards::BESIDE);
            pool = super::POOL.lock().unwrap_or_else(|e| e.into_inner());
            continue;
        }
        // As in `acquire_physical_backing`.
        let guards = super::guards::over(&resolved.0);
        if guards.is_empty() {
            break resolved;
        }
        drop(pool);
        super::guards::publish(&guards, super::guards::ACQUIRE);
        pool = super::POOL.lock().unwrap_or_else(|e| e.into_inner());
    };
    record.import = import;
    let needed = match u32::try_from(resolved.len()) {
        Ok(n) => n,
        Err(_) => return failure(ERROR_INVALID_PARAMETER),
    };
    let capacity = unsafe { count.read_unaligned() } as usize;
    unsafe { count.write_unaligned(needed) };
    if capacity < resolved.len() || runs.is_null() {
        return failure(ERROR_MORE_DATA);
    }
    let cookie = match pool.commit_hold(record) {
        Ok(cookie) => cookie,
        Err(error) => return failure(error),
    };
    for (i, run) in resolved.iter().enumerate() {
        unsafe { runs.add(i).write_unaligned(*run) };
    }
    unsafe { hold.write_unaligned(cookie) };
    if closed { 2 } else { 1 }
}

/// Release a hold obtained from `TuxBoxAcquirePhysicalBacking` or
/// `TuxBoxAcquirePhysicalBackingRuns`.
#[unsafe(export_name = "TuxBoxReleasePhysicalBacking")]
pub extern "system" fn release_physical_backing(hold: u64) {
    if hold == 0 {
        return;
    }
    let arenas = {
        let mut pool = super::POOL.lock().unwrap_or_else(|e| e.into_inner());
        pool.release_hold(hold)
    };
    drop(arenas);
}

/// Read-only check returning `1` when every 64 KiB page in `address..address+bytes`
/// is currently mapped in `Pool` without allocating or pinning any backing.
#[unsafe(export_name = "TuxBoxIsPhysicalBacked")]
pub unsafe extern "system" fn is_physical_backed(address: u64, bytes: u64) -> i32 {
    let (Ok(addr), Ok(len)) = (usize::try_from(address), usize::try_from(bytes)) else {
        return 0;
    };
    let Some(end) = addr.checked_add(len) else {
        return 0;
    };
    if addr == 0 || len == 0 || !addr.is_multiple_of(PAGE) || !len.is_multiple_of(PAGE) {
        return 0;
    }
    let pool = super::POOL.lock().unwrap_or_else(|e| e.into_inner());
    i32::from((addr..end).step_by(PAGE).all(|va| pool.mappings.contains_key(&va)))
}

/// Bytes of `address..address+bytes` by backing, in the order of
/// [`CLASSIFY_KINDS`]: pages with a private CPU view, a private arena, a shared
/// section or no backing yet, pages XMem does not map there, and how many of the
/// backed pages are under a hold (a host import or a transient read).
pub const CLASSIFY_KINDS: usize = 6;

/// Read-only classification of a guest range for profiling. Fails with
/// `ERROR_NOT_FOUND` when no page of the range is XMem's.
///
/// # Safety
/// `output` must be a writable array of [`CLASSIFY_KINDS`] `u64`s.
#[unsafe(export_name = "TuxBoxClassifyPhysicalRange")]
pub unsafe extern "system" fn classify_physical_range(address: u64, bytes: u64, output: *mut [u64; CLASSIFY_KINDS]) -> i32 {
    let (Ok(addr), Ok(len)) = (usize::try_from(address), usize::try_from(bytes)) else {
        return failure(ERROR_INVALID_PARAMETER);
    };
    if output.is_null() || len == 0 {
        return failure(ERROR_INVALID_PARAMETER);
    }
    let start = addr & !(PAGE - 1);
    let Some(end) = addr.checked_add(len).and_then(|end| end.checked_next_multiple_of(PAGE)) else {
        return failure(ERROR_INVALID_PARAMETER);
    };
    let mut kinds = [0u64; CLASSIFY_KINDS];
    let pool = super::POOL.lock().unwrap_or_else(|e| e.into_inner());
    for va in (start..end).step_by(PAGE) {
        let Some(page) = pool.mappings.get(&va).and_then(|token| pool.pages.get(token)) else {
            kinds[4] += PAGE as u64;
            continue;
        };
        let (kind, held) = match &page.backing {
            PageBacking::PrivateView(view) => (0, pool.view_holds.contains_key(view)),
            PageBacking::PrivateArena { arena, .. } => (1, pool.arena_has_hold(arena.base())),
            PageBacking::SharedSection => (2, pool.view_holds.contains_key(&va)),
            PageBacking::Unbacked => (3, false),
        };
        kinds[kind] += PAGE as u64;
        if held {
            kinds[5] += PAGE as u64;
        }
    }
    drop(pool);
    if kinds[4] == (end - start) as u64 {
        return failure(ERROR_NOT_FOUND);
    }
    unsafe { output.write_unaligned(kinds) };
    1
}

/// Register or clear the callback notified when lazy section promotion retires
/// a held `PrivateArena` backing at one or more guest virtual addresses.
#[unsafe(export_name = "TuxBoxSetBackingInvalidationCallback")]
pub extern "system" fn set_backing_invalidation_callback(
    callback: Option<BackingInvalidationCallback>,
) {
    BACKING_INVALIDATION_CB.store(callback.map_or(0, |f| f as usize), Ordering::Release);
}

#[cfg(test)]
#[path = "../tests/physical_backing.rs"]
mod tests;
