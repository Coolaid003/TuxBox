//! Private anonymous placeholder mappings and VEH-triggered lazy section
//! promotion for XMem physical pages with one canonical `MEM_PRIVATE` backing.
use super::backing::{DeferredKind, PageBacking};
use super::{PAGE, POOL, Pool, PrivateSpan, shared_pages};
use core::ptr;
use std::collections::HashSet;
use std::sync::Once;
use windows_sys::Win32::Foundation::{
    ERROR_BUSY, ERROR_INVALID_ADDRESS, ERROR_INVALID_PARAMETER, ERROR_NOT_ENOUGH_MEMORY, EXCEPTION_ACCESS_VIOLATION,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, EXCEPTION_POINTERS, OutputDebugStringA,
};
use windows_sys::Win32::System::Memory::{
    MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
};

/// Aligned placeholder chunk reserved per `PrivateSpan` (4 MiB = 64 pages)
/// so individual 64 KiB mappings share one OS allocation and write-watch VMA.
const PRIVATE_SPAN_CHUNK: usize = 64 * PAGE;

#[derive(Clone, Copy)]
enum SlotRole {
    GpuAlias,
    Canonical,
    Upgrade(usize),
    SecondaryAlias,
}

static VEH_INIT: Once = Once::new();

pub(super) fn ensure_secondary_alias_veh() {
    VEH_INIT.call_once(|| {
        // SAFETY: `secondary_alias_veh` has the handler signature and lives as long as the process: the title
        // imports xmem, so it is never unloaded.
        unsafe { AddVectoredExceptionHandler(1, Some(secondary_alias_veh)) };
    });
}

/// # Safety
///
/// Only the OS calls this, as a vectored exception handler, with the pointers it documents for one.
unsafe extern "system" fn secondary_alias_veh(info: *mut EXCEPTION_POINTERS) -> i32 {
    if info.is_null() {
        return 0;
    }
    // SAFETY: `info` is non-null, and the OS passes a vectored handler a valid `EXCEPTION_POINTERS`.
    let record = unsafe { (*info).ExceptionRecord };
    if record.is_null() {
        return 0;
    }
    // SAFETY: `record` is non-null and is the OS's record of this fault, alive while the handler runs.
    let rec = unsafe { &*record };
    if rec.ExceptionCode != EXCEPTION_ACCESS_VIOLATION || rec.NumberParameters < 2 {
        return 0;
    }
    let write = rec.ExceptionInformation[0] != 0;
    let fault_page = rec.ExceptionInformation[1] & !(PAGE - 1);
    const MAX_TRANSIENT_RETRIES: u32 = 50;
    for attempt in 0..=MAX_TRANSIENT_RETRIES {
        let retry_transient = {
            let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
            if !pool.secondary_aliases.contains(&fault_page) {
                return 0;
            }
            let result = {
                let _mutation = super::backing::MappingMutationGuard::enter();
                pool.promote_faulting_alias(fault_page)
            };
            match result {
                Ok(invalidated) => {
                    drop(pool);
                    super::backing::notify_backing_invalidated(&invalidated);
                    return -1;
                }
                Err(ERROR_BUSY) => {
                    if attempt < MAX_TRANSIENT_RETRIES && pool.is_transient_promotion_hold(fault_page) {
                        true
                    } else {
                        let handoff = {
                            let _mutation = super::backing::MappingMutationGuard::enter();
                            pool.handoff_private_backing(fault_page)
                        };
                        if let Ok(invalidated) = handoff {
                            drop(pool);
                            super::backing::notify_backing_invalidated(&invalidated);
                            return -1;
                        } else if !write && pool.mirror_readonly_secondary_alias(fault_page).is_ok() {
                            return -1;
                        }
                        pool.log_veh_failure(fault_page, write, ERROR_BUSY);
                        false
                    }
                }
                Err(err) => {
                    pool.log_veh_failure(fault_page, write, err);
                    false
                }
            }
        };
        if !retry_transient {
            return 0;
        }
        if attempt < 10 {
            std::thread::yield_now();
        } else {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    0
}

fn protect_runs(pages: &mut [usize], protect: u32) -> Result<(), u32> {
    if pages.is_empty() {
        return Ok(());
    }
    pages.sort_unstable();
    let mut run_lo = pages[0];
    let mut run_len = PAGE;
    for &va in &pages[1..] {
        if va == run_lo + run_len {
            run_len += PAGE;
        } else {
            shared_pages::protect_private_range(run_lo, run_len, protect)?;
            run_lo = va;
            run_len = PAGE;
        }
    }
    shared_pages::protect_private_range(run_lo, run_len, protect)
}

impl Pool {
    fn private_span_bounds(&self, start: usize, end: usize, info: &MEMORY_BASIC_INFORMATION) -> (usize, usize) {
        let region_lo = info.BaseAddress.addr();
        let region_hi = region_lo + info.RegionSize;
        let aligned_lo = (start & !(PRIVATE_SPAN_CHUNK - 1)).max(region_lo);
        let aligned_hi = end.checked_next_multiple_of(PRIVATE_SPAN_CHUNK).map_or(region_hi, |hi| hi.min(region_hi));
        if aligned_lo < aligned_hi
            && self.private_views.range(aligned_lo..aligned_hi).next().is_none()
            && self.views.range(aligned_lo..aligned_hi).next().is_none()
            && self.private_views.range(..=aligned_lo).next_back().is_none_or(|(_, s)| s.end <= aligned_lo)
            && self.views.range(..=aligned_lo).next_back().is_none_or(|(_, &hi)| hi <= aligned_lo)
            && !self.deferred_unmaps.keys().any(|&va| va >= aligned_lo && va < aligned_hi)
        {
            (aligned_lo, aligned_hi)
        } else {
            (start, end)
        }
    }

    fn allocate_private_span_and_commit(
        chunk_lo: usize,
        chunk_bytes: usize,
        start: usize,
        bytes: usize,
        protect: u32,
        watch: bool,
    ) -> Result<bool, u32> {
        if chunk_lo == start && chunk_bytes == bytes {
            return shared_pages::map_private_range_protect(start, bytes, protect, watch);
        }
        let watched = shared_pages::reserve_private_range(chunk_lo, chunk_bytes, watch)?;
        if let Err(e) = shared_pages::commit_private_range_protect(start, bytes, protect) {
            let _ = shared_pages::unmap_private_range(chunk_lo, chunk_bytes);
            return Err(e);
        }
        Ok(watched)
    }

    /// Copy the token's current bytes into `dst`, from its backing, its saved
    /// copy or its section; a page with none of those is zeroed if asked.
    ///
    /// # Safety
    ///
    /// `dst` must be writable for `PAGE` bytes and must not overlap the
    /// page's backing or saved copy.
    pub(super) unsafe fn populate_page_bytes(&self, token: u64, dst: *mut u8, zero_if_empty: bool) -> Result<(), u32> {
        let page = &self.pages[&token];
        match &page.backing {
            PageBacking::PrivateView(src) => {
                // SAFETY: `src` is the canonical `PAGE_READWRITE` 64 KiB page.
                unsafe { ptr::copy_nonoverlapping(*src as *const u8, dst, PAGE) };
                Ok(())
            }
            PageBacking::PrivateArena { arena, offset } => {
                // SAFETY: the arena slot is committed read-write while the backing holds its `Arc` (the pool
                // invariants); `dst` is writable for `PAGE` bytes and does not overlap it (`# Safety`).
                unsafe { ptr::copy_nonoverlapping((arena.base() + *offset) as *const u8, dst, PAGE) };
                Ok(())
            }
            // SAFETY: `dst` is writable for `PAGE` bytes (`# Safety`), and a section-backed page was mapped
            // through `map_range`, which commits it whole in the section.
            PageBacking::SharedSection => unsafe { page.section.read_into(page.offset, dst) },
            PageBacking::Unbacked => {
                if !page.saved.is_empty() {
                    // SAFETY: `saved` holds `PAGE` bytes (the pool invariants); `dst` is writable for `PAGE`
                    // bytes and does not overlap it (`# Safety`).
                    unsafe { ptr::copy_nonoverlapping(page.saved.as_ptr(), dst, PAGE) };
                    Ok(())
                } else if page.has_section_data {
                    // SAFETY: `dst` is writable for `PAGE` bytes (`# Safety`), and the page has section data,
                    // which `read_into` needs committed (see its `# Safety` for the reserved-section
                    // exception).
                    unsafe { page.section.read_into(page.offset, dst) }
                } else {
                    if zero_if_empty {
                        // SAFETY: `dst` is writable for `PAGE` bytes (`# Safety`).
                        unsafe { ptr::write_bytes(dst, 0, PAGE) };
                    }
                    Ok(())
                }
            }
        }
    }

    fn classify_private_slot(&self, at: usize, token: u64, gpu_alias: bool) -> SlotRole {
        if gpu_alias {
            return SlotRole::GpuAlias;
        }
        let is_cpu = self.is_cpu_aperture(at);
        let page = &self.pages[&token];
        match &page.backing {
            PageBacking::Unbacked => SlotRole::Canonical,
            PageBacking::PrivateArena { arena, offset } if !self.arena_page_has_hold(arena.base() + *offset) => {
                SlotRole::Canonical
            }
            PageBacking::PrivateView(old_va) if is_cpu && !page.backing_is_cpu => SlotRole::Upgrade(*old_va),
            PageBacking::PrivateView(_) | PageBacking::PrivateArena { .. } => SlotRole::SecondaryAlias,
            PageBacking::SharedSection => unreachable!("shared section handled separately"),
        }
    }

    pub(super) fn clear_page_mapping(&mut self, at: usize, save_bytes: bool) {
        self.secondary_aliases.remove(&at);
        self.readonly_secondary_aliases.remove(&at);
        let Some(token) = self.mappings.remove(&at) else {
            return;
        };
        let was_gpu = self.gpu_aliases.remove(&at);
        let mut stale_readonly = Vec::new();
        {
            let page = self.pages.get_mut(&token).expect("mapping owns a live page");
            if matches!(page.backing, PageBacking::PrivateView(view_va) if view_va == at) {
                if save_bytes {
                    let mut saved = Vec::new();
                    if saved.try_reserve_exact(PAGE).is_ok() {
                        // SAFETY: `at` is this page's private view, mapped and readable for `PAGE`
                        // bytes until it is released below.
                        saved.extend_from_slice(unsafe { core::slice::from_raw_parts(at as *const u8, PAGE) });
                        page.saved = saved;
                    }
                }
                page.backing = PageBacking::Unbacked;
                page.backing_is_cpu = false;
                if !self.readonly_secondary_aliases.is_empty() {
                    stale_readonly = self
                        .readonly_secondary_aliases
                        .iter()
                        .copied()
                        .filter(|va| self.mappings.get(va) == Some(&token))
                        .collect();
                }
            }
            page.aliases -= 1;
            if !was_gpu {
                page.cpu_views -= 1;
            }
            if page.aliases == 0
                && !super::sections_only()
                && page.has_section_data
                && matches!(page.backing, PageBacking::SharedSection)
            {
                page.backing = PageBacking::Unbacked;
                page.backing_is_cpu = false;
            }
        }
        for va in stale_readonly {
            self.readonly_secondary_aliases.remove(&va);
            let _ = shared_pages::protect_private_range(va, PAGE, PAGE_NOACCESS);
        }
        self.touch(token);
    }

    pub(super) fn detach_private_slot(&mut self, at: usize, release_slot_from_aperture: bool) -> Result<(), u32> {
        let Some((lo, span)) = self.private_span(at) else {
            return Err(ERROR_INVALID_ADDRESS);
        };
        if self.has_hold(lo, span.end) || (lo..span.end).step_by(PAGE).any(|va| self.deferred_unmaps.contains_key(&va))
        {
            return Err(ERROR_BUSY);
        }
        let base_and_extent = self.aperture(lo);
        let mut live_runs = self.collect_live_runs(lo, at);
        live_runs.extend(self.collect_live_runs(at + PAGE, span.end));
        let mut snapshots = Vec::new();
        for &(r_lo, r_hi) in &live_runs {
            let sub_len = r_hi - r_lo;
            let mut buf = Vec::new();
            buf.try_reserve_exact(sub_len).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
            buf.resize(sub_len, 0);
            let mut masked = Vec::new();
            for (i, va) in (r_lo..r_hi).step_by(PAGE).enumerate() {
                if self.secondary_aliases.contains(&va) {
                    self.readonly_secondary_aliases.remove(&va);
                    masked.push(va);
                } else {
                    // SAFETY: `va` is a live page of this span and not a secondary alias, so committed
                    // read-write (the pool invariants); `buf` holds `sub_len` bytes, and page `i` lies inside
                    // them.
                    unsafe { ptr::copy_nonoverlapping(va as *const u8, buf.as_mut_ptr().add(i * PAGE), PAGE) };
                }
            }
            snapshots.push((r_lo, r_hi, buf, masked));
        }
        shared_pages::unmap_private_range(lo, span.end - lo)?;
        self.private_views.remove(&lo);
        let mut restored_pages = 0usize;
        for (sub_lo, sub_hi, buf, mut masked) in snapshots {
            let sub_len = sub_hi - sub_lo;
            shared_pages::isolate_range(sub_lo, sub_len, &shared_pages::region(sub_lo)?)?;
            let watched =
                shared_pages::map_private_range_protect(sub_lo, sub_len, PAGE_READWRITE, super::tracking::enabled())?;
            // SAFETY: `sub_lo..sub_hi` was mapped read-write just above, and `buf` holds its `sub_len` bytes.
            unsafe { ptr::copy_nonoverlapping(buf.as_ptr(), sub_lo as *mut u8, sub_len) };
            // The pages are in a new allocation, whose write watch starts over.
            for va in (sub_lo..sub_hi).step_by(PAGE) {
                if let Some(&token) = self.mappings.get(&va) {
                    self.touch(token);
                }
            }
            protect_runs(&mut masked, PAGE_NOACCESS)?;
            let count = sub_len / PAGE;
            self.private_views.insert(sub_lo, PrivateSpan { end: sub_hi, mapped: count, deferred: 0, watched });
            restored_pages += count;
        }
        if let Some((base, extent)) = base_and_extent {
            let total_pages = (span.end - lo) / PAGE;
            let keep = restored_pages + usize::from(!release_slot_from_aperture);
            if total_pages > keep {
                self.release_aperture_pages(base, extent, total_pages - keep);
            }
        }
        Ok(())
    }

    pub(super) fn has_import_hold(&self, start: usize, end: usize) -> bool {
        (start..end).step_by(PAGE).any(|va| self.tracking.import_views.get(&va).copied().unwrap_or(0) > 0)
    }

    fn is_transient_promotion_hold(&self, fault_page: usize) -> bool {
        let Some(&token) = self.mappings.get(&fault_page) else {
            return false;
        };
        let mut blocked_by_view_hold = false;
        for (&va, &t) in &self.mappings {
            if t != token {
                continue;
            }
            if let Some((lo, span)) = self.private_span(va) {
                if self.has_import_hold(lo, span.end)
                    || (lo..span.end).step_by(PAGE).any(|p| self.deferred_unmaps.contains_key(&p))
                {
                    return false;
                }
                if self.has_hold(lo, span.end) {
                    blocked_by_view_hold = true;
                }
            }
        }
        blocked_by_view_hold
    }

    fn blocking_promotion_span(&self, token: u64) -> Option<(usize, usize, usize, bool, bool, bool, usize)> {
        for (&va, &t) in &self.mappings {
            if t != token {
                continue;
            }
            if let Some((lo, span)) = self.private_span(va) {
                let def = (lo..span.end).step_by(PAGE).filter(|p| self.deferred_unmaps.contains_key(p)).count();
                let span_held = self.has_hold(lo, span.end);
                if span_held || def != 0 {
                    let page_import_held = self.has_import_hold(va, va + PAGE);
                    let span_import_held = self.has_import_hold(lo, span.end);
                    return Some((va, lo, span.end, page_import_held, span_import_held, span_held, def));
                }
            }
        }
        None
    }

    fn format_blocker(blocker: Option<(usize, usize, usize, bool, bool, bool, usize)>) -> String {
        match blocker {
            Some((va, lo, end, p_imp, s_imp, s_held, def)) => {
                format!("{va:#x}@{lo:#x}..{end:#x}(page_imp={p_imp},span_imp={s_imp},span_held={s_held},def={def})")
            }
            None => "none".into(),
        }
    }

    fn log_readonly_fallback(&self, fault_page: usize, token: u64) {
        use std::sync::atomic::{AtomicU32, Ordering};
        static LOGGED: AtomicU32 = AtomicU32::new(0);
        if LOGGED.fetch_add(1, Ordering::Relaxed) >= 64 {
            return;
        }
        let blocker = Self::format_blocker(self.blocking_promotion_span(token));
        let msg = format!(
            "TuxBox xmem: secondary alias {fault_page:#x} read mirrored as PAGE_READONLY (token={token:#x}, blocker={blocker})\n\0"
        );
        // SAFETY: `msg` is nul-terminated.
        unsafe { OutputDebugStringA(msg.as_ptr()) };
    }

    /// Populate an unheld secondary alias as `PAGE_READONLY` when a CPU read
    /// hits `ERROR_BUSY` because another alias's canonical span cannot yet
    /// promote. Keeping `fault_page` in `secondary_aliases` ensures any future
    /// CPU write still traps into `secondary_alias_veh` to promote to section.
    fn mirror_readonly_secondary_alias(&mut self, fault_page: usize) -> Result<(), u32> {
        let token = *self.mappings.get(&fault_page).ok_or(ERROR_INVALID_ADDRESS)?;
        if !self.secondary_aliases.contains(&fault_page)
            || self.private_span(fault_page).is_none()
            || self.has_import_hold(fault_page, fault_page + PAGE)
        {
            return Err(ERROR_BUSY);
        }
        if self.readonly_secondary_aliases.contains(&fault_page) {
            return Ok(());
        }
        shared_pages::protect_private_range(fault_page, PAGE, PAGE_READWRITE)?;
        // SAFETY: `fault_page` is a committed secondary alias slot, made read-write just above, and a
        // secondary alias is never a backing (the pool invariants), so the copy cannot overlap its source.
        if let Err(err) = unsafe { self.populate_page_bytes(token, fault_page as *mut u8, true) } {
            let _ = shared_pages::protect_private_range(fault_page, PAGE, PAGE_NOACCESS);
            return Err(err);
        }
        if let Err(err) = shared_pages::protect_private_range(fault_page, PAGE, PAGE_READONLY) {
            let _ = shared_pages::protect_private_range(fault_page, PAGE, PAGE_NOACCESS);
            return Err(err);
        }
        self.readonly_secondary_aliases.insert(fault_page);
        self.log_readonly_fallback(fault_page, token);
        Ok(())
    }

    fn log_private_handoff(&self, fault_page: usize, old_va: usize, token: u64) {
        use std::sync::atomic::{AtomicU32, Ordering};
        static LOGGED: AtomicU32 = AtomicU32::new(0);
        if LOGGED.fetch_add(1, Ordering::Relaxed) >= 64 {
            return;
        }
        let blocker = Self::format_blocker(self.blocking_promotion_span(token));
        let msg = format!(
            "TuxBox xmem: secondary alias {fault_page:#x} handed off private backing from {old_va:#x} (token={token:#x}, blocker={blocker})\n\0"
        );
        // SAFETY: `msg` is nul-terminated.
        unsafe { OutputDebugStringA(msg.as_ptr()) };
    }

    /// Move exclusive `PrivateView` ownership to `fault_page` when `promote_token_to_section`
    /// is blocked only by another page's hold inside an unshared sibling `PrivateSpan`.
    fn handoff_private_backing(&mut self, fault_page: usize) -> Result<Vec<usize>, u32> {
        let token = *self.mappings.get(&fault_page).ok_or(ERROR_INVALID_ADDRESS)?;
        if !self.secondary_aliases.contains(&fault_page)
            || self.gpu_aliases.contains(&fault_page)
            || self.private_span(fault_page).is_none()
            || self.has_hold(fault_page, fault_page + PAGE)
        {
            return Err(ERROR_BUSY);
        }
        let restore_protect =
            if self.readonly_secondary_aliases.contains(&fault_page) { PAGE_READONLY } else { PAGE_NOACCESS };
        let mut invalidated = Vec::new();
        let old_va = match self.pages[&token].backing.clone() {
            PageBacking::PrivateView(old_va) => {
                if old_va == fault_page
                    || self.private_span(old_va).is_none()
                    || self.gpu_aliases.contains(&old_va)
                    || self.has_hold(old_va, old_va + PAGE)
                {
                    return Err(ERROR_BUSY);
                }
                shared_pages::protect_private_range(fault_page, PAGE, PAGE_READWRITE)?;
                if let Err(err) = shared_pages::protect_private_range(old_va, PAGE, PAGE_READONLY) {
                    let _ = shared_pages::protect_private_range(fault_page, PAGE, restore_protect);
                    return Err(err);
                }
                // SAFETY: `old_va` is frozen at `PAGE_READONLY`, `fault_page` is `PAGE_READWRITE`,
                // and both are distinct mapped `PAGE`-byte allocations in this `Pool`.
                unsafe { ptr::copy_nonoverlapping(old_va as *const u8, fault_page as *mut u8, PAGE) };
                if let Err(err) = shared_pages::protect_private_range(old_va, PAGE, PAGE_NOACCESS) {
                    let _ = shared_pages::protect_private_range(old_va, PAGE, PAGE_READWRITE);
                    let _ = shared_pages::protect_private_range(fault_page, PAGE, restore_protect);
                    return Err(err);
                }
                self.secondary_aliases.insert(old_va);
                self.readonly_secondary_aliases.remove(&old_va);
                old_va
            }
            PageBacking::PrivateArena { arena, offset } => {
                let was_held = self.arena_page_has_hold(arena.base() + offset);
                shared_pages::protect_private_range(fault_page, PAGE, PAGE_READWRITE)?;
                // SAFETY: `(arena.base() + offset)` is a live committed `PAGE`-byte arena slot
                // kept alive by `arena`, and `fault_page` is a distinct `PAGE_READWRITE` page.
                unsafe { ptr::copy_nonoverlapping((arena.base() + offset) as *const u8, fault_page as *mut u8, PAGE) };
                if was_held {
                    invalidated = self.mappings.iter().filter(|&(_, &t)| t == token).map(|(&va, _)| va).collect();
                    invalidated.sort_unstable();
                }
                0
            }
            PageBacking::Unbacked | PageBacking::SharedSection => return Err(ERROR_BUSY),
        };
        let stale_readonly: Vec<usize> = self
            .readonly_secondary_aliases
            .iter()
            .copied()
            .filter(|&va| va != fault_page && va != old_va && self.mappings.get(&va) == Some(&token))
            .collect();
        for va in stale_readonly {
            self.readonly_secondary_aliases.remove(&va);
            let _ = shared_pages::protect_private_range(va, PAGE, PAGE_NOACCESS);
        }
        self.secondary_aliases.remove(&fault_page);
        self.readonly_secondary_aliases.remove(&fault_page);
        let is_cpu = self.is_cpu_aperture(fault_page);
        let page = self.pages.get_mut(&token).expect("validated token");
        page.backing = PageBacking::PrivateView(fault_page);
        page.backing_is_cpu = is_cpu;
        page.saved = Vec::new();
        self.touch(token);
        self.log_private_handoff(fault_page, old_va, token);
        Ok(invalidated)
    }

    fn log_veh_failure(&self, fault_page: usize, write: bool, err: u32) {
        use std::sync::atomic::{AtomicU32, Ordering};
        static LOGGED: AtomicU32 = AtomicU32::new(0);
        if LOGGED.fetch_add(1, Ordering::Relaxed) >= 64 {
            return;
        }
        let token = self.mappings.get(&fault_page).copied().unwrap_or(0);
        let backing_desc = match self.pages.get(&token).map(|p| &p.backing) {
            Some(PageBacking::PrivateView(va)) => format!("private({va:#x},held={})", self.has_hold(*va, *va + PAGE)),
            Some(PageBacking::PrivateArena { arena, offset }) => {
                format!("arena(held={})", self.arena_page_has_hold(arena.base() + *offset))
            }
            Some(PageBacking::SharedSection) => "section".into(),
            Some(PageBacking::Unbacked) => "unbacked".into(),
            None => "none".into(),
        };
        let (span_desc, span_import_held, span_held, deferred) = if let Some((lo, span)) = self.private_span(fault_page)
        {
            let def = (lo..span.end).step_by(PAGE).filter(|p| self.deferred_unmaps.contains_key(p)).count();
            (format!("{lo:#x}..{:#x}", span.end), self.has_import_hold(lo, span.end), self.has_hold(lo, span.end), def)
        } else {
            ("none".into(), false, false, 0)
        };
        let page_import_held = self.has_import_hold(fault_page, fault_page + PAGE);
        let page_held = self.has_hold(fault_page, fault_page + PAGE);
        let blocker = Self::format_blocker(self.blocking_promotion_span(token));
        let msg = format!(
            "TuxBox xmem: secondary alias {fault_page:#x} fault not promoted (err={err}, write={write}, token={token:#x}, backing={backing_desc}, span={span_desc}, page_import_held={page_import_held}, span_import_held={span_import_held}, page_held={page_held}, span_held={span_held}, deferred={deferred}, blocker={blocker})\n\0"
        );
        // SAFETY: `msg` is nul-terminated.
        unsafe { OutputDebugStringA(msg.as_ptr()) };
    }

    pub(super) fn promote_token_to_section(&mut self, token: u64) -> Result<Vec<usize>, u32> {
        let was_held_arena = match &self.pages.get(&token).ok_or(ERROR_INVALID_PARAMETER)?.backing {
            PageBacking::SharedSection => return Ok(Vec::new()),
            PageBacking::Unbacked => return Err(ERROR_INVALID_ADDRESS),
            PageBacking::PrivateArena { arena, offset } => self.arena_page_has_hold(arena.base() + *offset),
            PageBacking::PrivateView(_) => false,
        };
        let mut all_vas: Vec<usize> = self.mappings.iter().filter(|&(_, &t)| t == token).map(|(&va, _)| va).collect();
        all_vas.sort_unstable();
        if all_vas.is_empty() {
            return Err(ERROR_INVALID_ADDRESS);
        }
        for &va in &all_vas {
            if let Some((lo, span)) = self.private_span(va)
                && (self.has_hold(lo, span.end)
                    || (lo..span.end).step_by(PAGE).any(|p| self.deferred_unmaps.contains_key(&p)))
            {
                return Err(ERROR_BUSY);
            }
        }
        let mut saved = vec![0u8; PAGE];
        // SAFETY: `saved` is a new `PAGE`-byte buffer, which no backing overlaps.
        unsafe { self.populate_page_bytes(token, saved.as_mut_ptr(), true) }?;
        {
            let page = &self.pages[&token];
            // SAFETY: `saved` holds `PAGE` bytes.
            unsafe { page.section.write_at(page.offset, saved.as_ptr(), PAGE) }?;
        }
        for &va in &all_vas {
            if self.private_span(va).is_some() {
                self.detach_private_slot(va, false)?;
            }
        }
        for &va in &all_vas {
            let info = shared_pages::region(va)?;
            shared_pages::isolate_page(va, &info)?;
            let page = &self.pages[&token];
            page.section.map(page.offset, va)?;
            self.secondary_aliases.remove(&va);
            self.readonly_secondary_aliases.remove(&va);
        }
        let page = self.pages.get_mut(&token).expect("token validated");
        page.has_section_data = true;
        page.saved = Vec::new();
        page.backing = PageBacking::SharedSection;
        page.backing_is_cpu = false;
        self.touch(token);
        Ok(if was_held_arena { all_vas } else { Vec::new() })
    }

    pub(super) fn eager_promote_dual_cpu_aliases(&mut self, address: usize, tokens: &[u64]) -> Vec<usize> {
        let mut invalidated = Vec::new();
        for (i, &token) in tokens.iter().enumerate() {
            let at = address + i * PAGE;
            let dest_blocked = self.private_span(at).is_some_and(|(lo, span)| {
                self.has_hold(lo, span.end)
                    || (lo..span.end).step_by(PAGE).any(|p| self.deferred_unmaps.contains_key(&p))
            });
            if !dest_blocked
                && self.is_cpu_aperture(at)
                && self
                    .pages
                    .get(&token)
                    .is_some_and(|p| p.backing_is_cpu && !matches!(p.backing, PageBacking::SharedSection))
                && let Ok(inv) = self.promote_token_to_section(token)
            {
                invalidated.extend(inv);
            }
        }
        invalidated
    }

    fn promote_faulting_alias(&mut self, fault_page: usize) -> Result<Vec<usize>, u32> {
        let token = *self.mappings.get(&fault_page).ok_or(ERROR_INVALID_ADDRESS)?;
        if !self.secondary_aliases.contains(&fault_page) {
            return Err(ERROR_INVALID_ADDRESS);
        }
        match &self.pages[&token].backing {
            PageBacking::SharedSection => {
                self.secondary_aliases.remove(&fault_page);
                self.readonly_secondary_aliases.remove(&fault_page);
                Ok(Vec::new())
            }
            PageBacking::Unbacked => {
                shared_pages::protect_private_range(fault_page, PAGE, PAGE_READWRITE)?;
                // SAFETY: `fault_page` is a committed slot made read-write just above, and an unbacked page's
                // bytes come from its saved copy or section, never from a slot.
                unsafe { self.populate_page_bytes(token, fault_page as *mut u8, true) }?;
                self.secondary_aliases.remove(&fault_page);
                self.readonly_secondary_aliases.remove(&fault_page);
                let is_cpu = self.is_cpu_aperture(fault_page);
                let page = self.pages.get_mut(&token).expect("validated token");
                page.backing = PageBacking::PrivateView(fault_page);
                page.backing_is_cpu = is_cpu;
                page.saved = Vec::new();
                self.touch(token);
                Ok(Vec::new())
            }
            PageBacking::PrivateArena { .. } | PageBacking::PrivateView(_) => self.promote_token_to_section(token),
        }
    }

    fn apply_slot_role(&mut self, at: usize, token: u64, role: SlotRole) {
        self.mappings.insert(at, token);
        self.mapped_at(at, token);
        match role {
            SlotRole::GpuAlias => {
                self.gpu_aliases.insert(at);
                self.pages.get_mut(&token).expect("validated token").aliases += 1;
            }
            SlotRole::Canonical => {
                let is_cpu = self.is_cpu_aperture(at);
                let page = self.pages.get_mut(&token).expect("validated token");
                page.aliases += 1;
                page.cpu_views += 1;
                page.backing = PageBacking::PrivateView(at);
                page.backing_is_cpu = is_cpu;
                page.saved = Vec::new();
            }
            SlotRole::Upgrade(old_va) => {
                let page = self.pages.get_mut(&token).expect("validated token");
                page.aliases += 1;
                page.cpu_views += 1;
                page.backing = PageBacking::PrivateView(at);
                page.backing_is_cpu = true;
                page.saved = Vec::new();
                if !self.has_hold(old_va, old_va + PAGE) {
                    self.secondary_aliases.insert(old_va);
                }
            }
            SlotRole::SecondaryAlias => {
                let held = self.has_hold(at, at + PAGE);
                let page = self.pages.get_mut(&token).expect("validated token");
                page.aliases += 1;
                page.cpu_views += 1;
                if !held {
                    self.secondary_aliases.insert(at);
                }
            }
        }
    }

    pub(super) fn map_private_page(&mut self, at: usize, token: u64, gpu_alias: bool) -> Result<bool, u32> {
        if self.pages.get(&token).ok_or(ERROR_INVALID_PARAMETER)?.mapped {
            return Err(ERROR_BUSY);
        }
        let role = self.classify_private_slot(at, token, gpu_alias);
        let mask_slot = matches!(role, SlotRole::SecondaryAlias) && !self.has_hold(at, at + PAGE);
        let protect = if mask_slot { PAGE_NOACCESS } else { PAGE_READWRITE };
        if let Some((lo, mut span)) = self.private_span(at) {
            if self.mappings.contains_key(&at) {
                return Err(ERROR_INVALID_ADDRESS);
            }
            if matches!(self.deferred_unmaps.get(&at), Some(DeferredKind::PrivatePlaceholder)) {
                shared_pages::protect_private_range(at, PAGE, protect)?;
                if !matches!(role, SlotRole::SecondaryAlias) {
                    // SAFETY: `at` is a still-committed deferred slot given `protect` just above, read-write
                    // for any role but a secondary alias; it is unmapped (checked above), so no backing
                    // overlaps it (the pool invariants).
                    unsafe { self.populate_page_bytes(token, at as *mut u8, true) }?;
                }
                self.deferred_unmaps.remove(&at);
                span.deferred -= 1;
            } else {
                shared_pages::commit_private_range_protect(at, PAGE, protect)?;
                if !matches!(role, SlotRole::SecondaryAlias)
                    // SAFETY: `at` was committed above with `protect`, read-write for any role but a
                    // secondary alias; it is unmapped (checked above), so no backing overlaps it (the pool
                    // invariants).
                    && let Err(e) = unsafe { self.populate_page_bytes(token, at as *mut u8, false) }
                {
                    let _ = shared_pages::decommit_private_range(at, PAGE);
                    return Err(e);
                }
            }
            if let SlotRole::Upgrade(old_va) = role
                && !self.has_hold(old_va, old_va + PAGE)
            {
                shared_pages::protect_private_range(old_va, PAGE, PAGE_NOACCESS)?;
                ensure_secondary_alias_veh();
            }
            if mask_slot {
                ensure_secondary_alias_veh();
            }
            span.mapped += 1;
            self.private_views.insert(lo, span);
            self.apply_slot_role(at, token, role);
            return Ok(true);
        }
        let existing = self.aperture(at);
        let info = shared_pages::region(at)?;
        if info.State != MEM_RESERVE || info.AllocationProtect != PAGE_NOACCESS {
            return if existing.is_some() { Err(ERROR_INVALID_ADDRESS) } else { Ok(false) };
        }
        let (base, extent) = existing.unwrap_or((
            info.AllocationBase.addr(),
            info.BaseAddress.addr() + info.RegionSize - info.AllocationBase.addr(),
        ));
        let (chunk_lo, chunk_hi) = self.private_span_bounds(at, at + PAGE, &info);
        let chunk_bytes = chunk_hi - chunk_lo;
        if let Err(e) = shared_pages::isolate_range(chunk_lo, chunk_bytes, &info) {
            return if existing.is_some() { Err(e) } else { Ok(false) };
        }
        let watched = match Self::allocate_private_span_and_commit(
            chunk_lo,
            chunk_bytes,
            at,
            PAGE,
            protect,
            super::tracking::enabled(),
        ) {
            Ok(watched) => watched,
            Err(e) => {
                if existing.is_some() {
                    return Err(e);
                }
                if chunk_lo == base && chunk_bytes == extent {
                    return Ok(false);
                }
                shared_pages::coalesce(base, extent)?;
                return Err(e);
            }
        };
        if !matches!(role, SlotRole::SecondaryAlias)
            // SAFETY: `at` was committed with `protect`, read-write for any role but a secondary alias, in
            // the span just allocated, so no backing overlaps it.
            && let Err(e) = unsafe { self.populate_page_bytes(token, at as *mut u8, false) }
        {
            let _ = shared_pages::unmap_private_range(chunk_lo, chunk_bytes);
            if existing.is_none() {
                let _ = shared_pages::coalesce(base, extent);
            }
            return Err(e);
        }
        if let SlotRole::Upgrade(old_va) = role
            && !self.has_hold(old_va, old_va + PAGE)
        {
            shared_pages::protect_private_range(old_va, PAGE, PAGE_NOACCESS)?;
            ensure_secondary_alias_veh();
        }
        if mask_slot {
            ensure_secondary_alias_veh();
        }
        self.private_views.insert(chunk_lo, PrivateSpan { end: chunk_hi, mapped: 1, deferred: 0, watched });
        self.apertures.entry(base).or_insert((extent, 0)).1 += chunk_bytes / PAGE;
        self.apply_slot_role(at, token, role);
        Ok(true)
    }

    pub(super) fn map_private_contiguous(
        &mut self,
        start: usize,
        tokens: &[u64],
        gpu_alias: bool,
    ) -> Result<bool, u32> {
        if tokens.len() < 2 {
            return Ok(false);
        }
        let bytes = tokens.len() * PAGE;
        let end = start + bytes;
        let mut seen = HashSet::new();
        seen.try_reserve(tokens.len()).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
        let mut roles = Vec::new();
        roles.try_reserve_exact(tokens.len()).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
        for (i, &token) in tokens.iter().enumerate() {
            let p = &self.pages[&token];
            if p.mapped || matches!(p.backing, PageBacking::SharedSection) || !seen.insert(token) {
                return Ok(false);
            }
            roles.push(self.classify_private_slot(start + i * PAGE, token, gpu_alias));
        }

        // Partition the contiguous mapping at `PRIVATE_SPAN_CHUNK` (4 MiB) boundaries so large
        // reservations do not share one `PrivateSpan` where an unrelated GPU import hold blocks
        // secondary-alias promotion across the whole pool.
        let mut chunks = Vec::new();
        let mut cursor = start;
        let mut tok_lo = 0usize;
        while tok_lo < tokens.len() {
            let chunk_ceil = (cursor & !(PRIVATE_SPAN_CHUNK - 1)).checked_add(PRIVATE_SPAN_CHUNK).unwrap_or(end);
            let c_end = end.min(chunk_ceil);
            let count = (c_end - cursor) / PAGE;
            chunks.push((cursor, c_end, tok_lo, tok_lo + count));
            cursor = c_end;
            tok_lo += count;
        }

        // Preflight every chunk before mutating OS memory or `Pool` state.
        let mut cached_region: Option<MEMORY_BASIC_INFORMATION> = None;
        for &(c_start, c_end, _, _) in &chunks {
            if let Some((_, span)) = self.private_span(c_start) {
                if c_end > span.end || (c_start..c_end).step_by(PAGE).any(|va| self.mappings.contains_key(&va)) {
                    return Ok(false);
                }
            } else {
                if self.private_views.range(c_start..c_end).next().is_some()
                    || (c_start..c_end).step_by(PAGE).any(|va| self.deferred_unmaps.contains_key(&va))
                {
                    return Ok(false);
                }
                let info = match cached_region {
                    Some(info)
                        if c_start >= info.BaseAddress.addr() && c_end <= info.BaseAddress.addr() + info.RegionSize =>
                    {
                        info
                    }
                    _ => {
                        let queried = shared_pages::region(c_start)?;
                        cached_region = Some(queried);
                        queried
                    }
                };
                if info.State != MEM_RESERVE
                    || info.AllocationProtect != PAGE_NOACCESS
                    || c_end > info.BaseAddress.addr() + info.RegionSize
                {
                    return Ok(false);
                }
            }
        }

        enum ChunkUndo {
            ExistingSpan { lo: usize, committed_runs: Vec<(usize, usize)>, deferred_vas: Vec<usize>, count: usize },
            NewSpan { chunk_lo: usize, chunk_bytes: usize, base: usize, extent: usize },
        }

        let rollback = |pool: &mut Pool, undo: Vec<ChunkUndo>| {
            for entry in undo.into_iter().rev() {
                match entry {
                    ChunkUndo::ExistingSpan { committed_runs, .. } => {
                        for (r_lo, r_len) in committed_runs {
                            let _ = shared_pages::decommit_private_range(r_lo, r_len);
                        }
                    }
                    ChunkUndo::NewSpan { chunk_lo, chunk_bytes, base, extent } => {
                        let _ = shared_pages::unmap_private_range(chunk_lo, chunk_bytes);
                        pool.private_views.remove(&chunk_lo);
                        pool.release_aperture_pages(base, extent, chunk_bytes / PAGE);
                    }
                }
            }
        };

        let mut mask_new = Vec::new();
        let mut demote_old = Vec::new();
        let mut chunk_all_secondary = Vec::with_capacity(chunks.len());
        for &(c_start, _, tok_lo, tok_hi) in &chunks {
            let mut all_sec = true;
            for (i, &role) in roles[tok_lo..tok_hi].iter().enumerate() {
                let va = c_start + i * PAGE;
                if let SlotRole::Upgrade(old_va) = role
                    && !self.has_hold(old_va, old_va + PAGE)
                {
                    all_sec = false;
                    demote_old.push(old_va);
                } else if matches!(role, SlotRole::SecondaryAlias) && !self.has_hold(va, va + PAGE) {
                    mask_new.push(va);
                } else {
                    all_sec = false;
                }
            }
            chunk_all_secondary.push(all_sec);
        }
        let needs_veh = !gpu_alias && (!mask_new.is_empty() || !demote_old.is_empty());

        let mut undo: Vec<ChunkUndo> = Vec::new();
        for (&(c_start, c_end, c_tok_lo, c_tok_hi), &all_secondary) in chunks.iter().zip(&chunk_all_secondary) {
            let chunk_tokens = &tokens[c_tok_lo..c_tok_hi];
            let chunk_roles = &roles[c_tok_lo..c_tok_hi];
            let base_protect = if all_secondary { PAGE_NOACCESS } else { PAGE_READWRITE };

            if let Some((lo, _)) = self.private_span(c_start) {
                let mut committed_runs: Vec<(usize, usize)> = Vec::new();
                let mut run_lo: Option<usize> = None;
                let mut deferred_vas = Vec::new();
                let mut populate_deferred = Vec::new();
                for (i, va) in (c_start..c_end).step_by(PAGE).enumerate() {
                    if self.deferred_unmaps.contains_key(&va) {
                        deferred_vas.push(va);
                        if !matches!(chunk_roles[i], SlotRole::SecondaryAlias) {
                            populate_deferred.push(va);
                        }
                        if let Some(r_lo) = run_lo.take() {
                            committed_runs.push((r_lo, va - r_lo));
                        }
                    } else {
                        run_lo.get_or_insert(va);
                    }
                }
                if let Some(r_lo) = run_lo {
                    committed_runs.push((r_lo, c_end - r_lo));
                }
                for (done, &(r_lo, r_len)) in committed_runs.iter().enumerate() {
                    if let Err(e) = shared_pages::commit_private_range_protect(r_lo, r_len, base_protect) {
                        for &(p_lo, p_len) in &committed_runs[..done] {
                            let _ = shared_pages::decommit_private_range(p_lo, p_len);
                        }
                        rollback(self, undo);
                        return Err(e);
                    }
                }
                if !populate_deferred.is_empty()
                    && let Err(e) = protect_runs(&mut populate_deferred, PAGE_READWRITE)
                {
                    for &(r_lo, r_len) in &committed_runs {
                        let _ = shared_pages::decommit_private_range(r_lo, r_len);
                    }
                    rollback(self, undo);
                    return Err(e);
                }
                if !all_secondary {
                    for (i, &token) in chunk_tokens.iter().enumerate() {
                        if matches!(chunk_roles[i], SlotRole::SecondaryAlias) {
                            continue;
                        }
                        let va = c_start + i * PAGE;
                        let zero = self.deferred_unmaps.contains_key(&va);
                        // SAFETY: `c_start..c_end` was committed or reprotected read-write above; none of it was
                        // mapped (checked in preflight), so no backing overlaps `va` (the pool invariants).
                        if let Err(e) = unsafe { self.populate_page_bytes(token, va as *mut u8, zero) } {
                            for &(r_lo, r_len) in &committed_runs {
                                let _ = shared_pages::decommit_private_range(r_lo, r_len);
                            }
                            rollback(self, undo);
                            return Err(e);
                        }
                    }
                }
                undo.push(ChunkUndo::ExistingSpan { lo, committed_runs, deferred_vas, count: chunk_tokens.len() });
                continue;
            }

            let info = match shared_pages::region(c_start) {
                Ok(info) => info,
                Err(e) => {
                    rollback(self, undo);
                    return Err(e);
                }
            };
            let existing = self.aperture(c_start);
            let (base, extent) = existing.unwrap_or((
                info.AllocationBase.addr(),
                info.BaseAddress.addr() + info.RegionSize - info.AllocationBase.addr(),
            ));
            let (chunk_lo, chunk_hi) = self.private_span_bounds(c_start, c_end, &info);
            let chunk_bytes = chunk_hi - chunk_lo;
            let chunk_span_bytes = c_end - c_start;
            if shared_pages::isolate_range(chunk_lo, chunk_bytes, &info).is_err() {
                if undo.is_empty() {
                    return Ok(false);
                }
                rollback(self, undo);
                return Err(ERROR_INVALID_ADDRESS);
            }
            let watched = match Self::allocate_private_span_and_commit(
                chunk_lo,
                chunk_bytes,
                c_start,
                chunk_span_bytes,
                base_protect,
                super::tracking::enabled(),
            ) {
                Ok(watched) => watched,
                Err(e) => {
                    if undo.is_empty() && existing.is_none() && chunk_lo == base && chunk_bytes == extent {
                        return Ok(false);
                    }
                    let coalesce_whole = undo.is_empty() && existing.is_none();
                    rollback(self, undo);
                    if coalesce_whole {
                        shared_pages::coalesce(base, extent)?;
                    }
                    return Err(e);
                }
            };
            if !all_secondary {
                for (i, &token) in chunk_tokens.iter().enumerate() {
                    if matches!(chunk_roles[i], SlotRole::SecondaryAlias) {
                        continue;
                    }
                    // SAFETY: `c_start + i * PAGE` was committed read-write in the span just allocated, and no
                    // backing overlaps it (the pool invariants).
                    if let Err(e) = unsafe { self.populate_page_bytes(token, (c_start + i * PAGE) as *mut u8, false) } {
                        let _ = shared_pages::unmap_private_range(chunk_lo, chunk_bytes);
                        let coalesce_whole = undo.is_empty() && existing.is_none();
                        rollback(self, undo);
                        if coalesce_whole {
                            let _ = shared_pages::coalesce(base, extent);
                        }
                        return Err(e);
                    }
                }
            }
            self.private_views
                .insert(chunk_lo, PrivateSpan { end: chunk_hi, mapped: chunk_tokens.len(), deferred: 0, watched });
            self.apertures.entry(base).or_insert((extent, 0)).1 += chunk_bytes / PAGE;
            undo.push(ChunkUndo::NewSpan { chunk_lo, chunk_bytes, base, extent });
        }

        if let Err(e) =
            protect_runs(&mut mask_new, PAGE_NOACCESS).and_then(|()| protect_runs(&mut demote_old, PAGE_NOACCESS))
        {
            rollback(self, undo);
            return Err(e);
        }
        if needs_veh {
            ensure_secondary_alias_veh();
        }
        for entry in undo {
            if let ChunkUndo::ExistingSpan { lo, deferred_vas, count, .. } = entry {
                let Some(mut span) = self.private_views.get(&lo).copied() else {
                    continue;
                };
                for &va in &deferred_vas {
                    self.deferred_unmaps.remove(&va);
                }
                span.deferred -= deferred_vas.len();
                span.mapped += count;
                self.private_views.insert(lo, span);
            }
        }
        for (i, &token) in tokens.iter().enumerate() {
            self.apply_slot_role(start + i * PAGE, token, roles[i]);
        }
        Ok(true)
    }

    pub(super) fn unmap_private_view_range(&mut self, at: usize, bytes: usize, save_bytes: bool) -> Result<bool, u32> {
        let Some((_, first_span)) = self.private_span(at) else {
            return Ok(false);
        };
        let end = at + bytes;
        if end <= first_span.end {
            return self.unmap_single_private_span_range(at, bytes, save_bytes);
        }
        let mut segments = Vec::new();
        let mut cursor = at;
        while cursor < end {
            let Some((_, span)) = self.private_span(cursor) else {
                return Ok(false);
            };
            let seg_end = end.min(span.end);
            segments.push((cursor, seg_end - cursor));
            cursor = seg_end;
        }
        let Some((base, extent)) = self.aperture(at) else {
            return Err(ERROR_INVALID_ADDRESS);
        };
        if end > base + extent || (at..end).step_by(PAGE).any(|va| !self.mappings.contains_key(&va)) {
            return Err(ERROR_INVALID_ADDRESS);
        }
        for (seg_at, seg_bytes) in segments {
            let done = self.unmap_single_private_span_range(seg_at, seg_bytes, save_bytes)?;
            debug_assert!(done);
        }
        Ok(true)
    }

    fn unmap_single_private_span_range(&mut self, at: usize, bytes: usize, save_bytes: bool) -> Result<bool, u32> {
        let Some((lo, mut span)) = self.private_span(at) else {
            return Ok(false);
        };
        let end = at + bytes;
        if end > span.end {
            return Ok(false);
        }
        let (base, extent) = self.aperture(at).ok_or(ERROR_INVALID_ADDRESS)?;
        if (at..end).step_by(PAGE).any(|va| !self.mappings.contains_key(&va)) {
            return Err(ERROR_INVALID_ADDRESS);
        }
        let count = bytes / PAGE;
        let remaining = (span.mapped - count) + span.deferred;
        if remaining == 0 && !self.has_hold(lo, span.end) {
            for va in (at..end).step_by(PAGE) {
                self.clear_page_mapping(va, save_bytes);
            }
            shared_pages::unmap_private_range(lo, span.end - lo)?;
            self.private_views.remove(&lo);
            self.release_aperture_pages(base, extent, (span.end - lo) / PAGE);
            return Ok(true);
        }
        let mut decommit_runs: Vec<(usize, usize)> = Vec::new();
        let mut run_lo: Option<usize> = None;
        let mut deferred_added = 0usize;
        for va in (at..end).step_by(PAGE) {
            self.clear_page_mapping(va, save_bytes);
            if self.has_hold(va, va + PAGE) {
                self.deferred_unmaps.insert(va, DeferredKind::PrivatePlaceholder);
                deferred_added += 1;
                if let Some(r_lo) = run_lo.take() {
                    decommit_runs.push((r_lo, va - r_lo));
                }
            } else {
                run_lo.get_or_insert(va);
            }
        }
        if let Some(r_lo) = run_lo {
            decommit_runs.push((r_lo, end - r_lo));
        }
        for (r_lo, r_len) in decommit_runs {
            shared_pages::decommit_private_range(r_lo, r_len)?;
        }
        span.mapped -= count;
        span.deferred += deferred_added;
        self.private_views.insert(lo, span);
        Ok(true)
    }
}

#[cfg(test)]
#[path = "../tests/private_views.rs"]
mod tests;
