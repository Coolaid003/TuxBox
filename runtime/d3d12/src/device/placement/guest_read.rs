//! Check a placed texture against the title's memory where it lies.
//!
//! Each refresh used to copy every mip out of title memory and digest the copy,
//! and each copy resolved the mip's XMem pages on its own: two XMem lock round
//! trips and several allocations per mip, for every mip of every viewed
//! texture in every batch. Now one XMem call resolves a texture's pages, each
//! mip is digested where it lies, and only a mip whose digest changed is copied
//! out for its upload. The copy is digested again, so the digest kept is that
//! of the bytes uploaded, even when the title writes the mip in between.
//!
//! The title can unmap or protect its pages at any time, so title memory is
//! digested and copied by guarded routines, which fail rather than crash when
//! a page faults. A texture whose pages
//! are not XMem's, that XMem refuses, or whose read faulted is read the old way
//! until a read of all of it succeeds again.
use super::super::heap::backing::{self, GuestRuns, Unread};
use super::digest::{Digest, Hasher};
use super::{Mip, Texture, gpu_writes, guarded_copy, lock, tracking, upload};
use crate::submit_profile::{Count, Step, Tally};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use windows::Win32::Foundation::{E_OUTOFMEMORY, ERROR_INVALID_ADDRESS};
use windows::core::{HRESULT, Result};

/// Buffers a refresh reuses from texture to texture.
#[derive(Default)]
pub(super) struct Scratch {
    /// The front holds a mip read the old way. It only grows.
    copy: Vec<u8>,
}

/// Digests `address..address + bytes` where `runs` maps it. `None` when a page
/// faulted.
pub(super) fn digest_runs(runs: &GuestRuns, address: u64, bytes: usize) -> Option<Digest> {
    let mut hasher = Hasher::new();
    let visited = runs.visit(address, bytes, |host, _, len| {
        // SAFETY: the run stays mapped while `runs` holds it, and the caller
        // checked that the handler is installed; a fault on a page the title
        // protected is reported, not raised.
        unsafe { hasher.update_guest(host as *const u8, len) }.then_some(()).ok_or(())
    })?;
    visited.ok().map(|()| hasher.finish())
}

/// Copies `address..address + output.len()` out of title memory. False when a
/// page faulted.
fn copy_runs(runs: &GuestRuns, address: u64, output: &mut [u8]) -> bool {
    let bytes = output.len();
    let copied = runs.visit(address, bytes, |host, offset, len| {
        // SAFETY: as in `digest_runs`; `output` is ours.
        unsafe { guarded_copy::read(&mut output[offset..offset + len], host as *const u8) }.then_some(()).ok_or(())
    });
    matches!(copied, Some(Ok(())))
}

/// Which counter a failed read belongs to. Only asked while profiling, since it
/// queries the page.
fn unread_count(unread: Unread) -> Count {
    use windows::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery};
    match unread {
        Unread::Xmem(code) if code == HRESULT::from_win32(ERROR_INVALID_ADDRESS.0) => Count::UnreadUnmapped,
        Unread::Xmem(_) => Count::UnreadRefused,
        Unread::At(address) => {
            let mut info = MEMORY_BASIC_INFORMATION::default();
            // SAFETY: `info` is a writable output of the size passed.
            if unsafe { VirtualQuery(Some(address as *const _), &mut info, size_of_val(&info)) } == 0 {
                Count::UnreadOther
            } else if info.State != MEM_COMMIT {
                Count::UnreadUncommitted
            } else if info.Protect.contains(PAGE_NOACCESS) || info.Protect.contains(PAGE_GUARD) {
                Count::UnreadNoAccess
            } else {
                Count::UnreadOther
            }
        }
    }
}

/// A check that has not yet found every mip as it was uploaded. Dropped that
/// way, the texture is checked again at its next use whatever its watch says.
struct Check<'a> {
    noted: &'a std::sync::atomic::AtomicBool,
    settled: bool,
}

impl Drop for Check<'_> {
    fn drop(&mut self) {
        if !self.settled {
            self.noted.store(true, Ordering::Release);
        }
    }
}

impl Texture {
    fn mip_bytes(&self) -> u64 {
        self.mips.iter().map(|mip| mip.source.end - mip.source.start).sum()
    }

    /// Whether this texture's check can be skipped: XMem tracks every page of
    /// it and saw no write since the last check, and nobody noted one. Ask
    /// after `tracking::scan`.
    ///
    /// `gpu` is `gpu_writes::begin()` for this refresh. A texture over pages
    /// under a host import, whose CPU side XMem still watches, is unwritten
    /// when the provider recorded no GPU write to its bytes either.
    pub(super) fn unwritten(&self, gpu: u64, tally: &mut Tally) -> bool {
        let Some(span) = self.mip_span() else { return false };
        let watch = self.watch.get_or_init(|| tracking::Watch::new(self.address + span.start, span.end - span.start));
        let Some(watch) = watch else { return false };
        if self.noted.load(Ordering::Acquire) {
            return false;
        }
        let count = match watch.state() {
            tracking::State::Clean => Count::Unwritten,
            tracking::State::Held => {
                let range = self.address + span.start..self.address + span.end;
                if gpu_writes::written_since(&range, self.gpu_seen.load(Ordering::Acquire)) {
                    return false;
                }
                // Nothing up to `gpu` touched it: no need to look that far back again.
                self.gpu_seen.store(gpu, Ordering::Release);
                Count::HeldUnwritten
            }
            tracking::State::Check => return false,
        };
        if tally.is_on() {
            tally.note(count, 1, self.mip_bytes());
        }
        true
    }

    /// Arms the write watch and clears the note, which must come before the
    /// first read of the texture's bytes: a write that lands during the check
    /// then sets one of them again, and the next refresh checks once more.
    /// Clearing them afterwards would lose that write.
    /// The same goes for `gpu`, this refresh's `gpu_writes::begin()`: a GPU
    /// write that completes during the check is counted after it.
    fn begin_check(&self, gpu: u64, tally: &mut Tally) -> Check<'_> {
        let noted = self.noted.swap(false, Ordering::AcqRel);
        self.gpu_seen.store(gpu, Ordering::Release);
        if let Some(Some(watch)) = self.watch.get() {
            let held = watch.state() == tracking::State::Held;
            let count = match watch.rearm() {
                0 | tracking::HELD_WATCHED if noted => Count::Noted,
                // Still held and the CPU side was quiet, so the GPU wrote it.
                tracking::HELD_WATCHED if held => Count::GpuWritten,
                0 | tracking::HELD_WATCHED => Count::Written,
                tracking::HELD => Count::WatchHeld,
                tracking::SECTION => Count::WatchSection,
                tracking::UNMAPPED => {
                    self.report_untracked();
                    Count::WatchUnmapped
                }
                tracking::UNBACKED => Count::WatchUnbacked,
                _ => Count::Unwatched,
            };
            if tally.is_on() {
                tally.note(count, 1, self.mip_bytes());
            }
        }
        Check { noted: &self.noted, settled: false }
    }

    /// Logs, for the first few allocations, where a texture lies that XMem
    /// neither maps nor allocated: it is read and digested before every batch.
    fn report_untracked(&self) {
        use std::sync::atomic::AtomicUsize;
        use windows::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
        static BASES: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());
        static REPORTED: AtomicUsize = AtomicUsize::new(0);
        if REPORTED.load(Ordering::Relaxed) >= 16 || !crate::submit_profile::enabled() {
            return;
        }
        let mut info = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: `info` is a writable output of the size passed.
        if unsafe { VirtualQuery(Some(self.address as *const _), &mut info, size_of_val(&info)) } == 0 {
            return;
        }
        let mut bases = BASES.lock().unwrap_or_else(|e| e.into_inner());
        if bases.contains(&info.AllocationBase.addr()) {
            return;
        }
        bases.push(info.AllocationBase.addr());
        REPORTED.fetch_add(1, Ordering::Relaxed);
        crate::diagnostics::log(&format!(
            "placed texture at {:#x} ({} bytes) is in memory XMem does not track: allocation {:#x}, region {:#x} bytes, state {:#x}, type {:#x}, protect {:#x}, allocated as {:#x}",
            self.address, self.size, info.AllocationBase.addr(), info.RegionSize, info.State.0, info.Type.0,
            info.Protect.0, info.AllocationProtect.0,
        ));
    }

    /// Guest offsets the mips cover.
    fn mip_span(&self) -> Option<core::ops::Range<u64>> {
        let start = self.mips.iter().map(|mip| mip.source.start).min()?;
        let end = self.mips.iter().map(|mip| mip.source.end).max()?;
        Some(start..end)
    }

    /// Profile counters about this texture, its backing once per window.
    fn note_profile(&self, tally: &mut Tally) {
        let mips: u64 = self.mips.iter().map(|mip| mip.source.end - mip.source.start).sum();
        tally.note(Count::Plane, 1, self.size);
        tally.note(Count::Mips, self.mips.len() as u64, mips);
        let window = crate::submit_profile::window();
        if self.profiled.swap(window, Ordering::Relaxed) == window {
            return;
        }
        let Some(span) = self.mip_span() else { return };
        let Some(kinds) = backing::classify_range(self.address + span.start, span.end - span.start) else {
            tally.note(Count::Foreign, 1, span.end - span.start);
            return;
        };
        let counts = [Count::Private, Count::Arena, Count::Section, Count::Unbacked, Count::Unmapped, Count::Held];
        for (count, bytes) in counts.into_iter().zip(kinds) {
            if bytes != 0 {
                tally.note(count, 1, bytes);
            }
        }
    }

    /// Reads a mip the old way into the front of `copy`, which only grows.
    fn read_mip<'a>(&self, mip: &Mip, copy: &'a mut Vec<u8>, tally: &mut Tally) -> Result<Option<&'a [u8]>> {
        let size = (mip.source.end - mip.source.start) as usize;
        if copy.len() < size {
            copy.try_reserve_exact(size - copy.len()).map_err(|_| E_OUTOFMEMORY)?;
            copy.resize(size, 0);
        }
        let bytes = &mut copy[..size];
        match backing::read_guest(self.address + mip.source.start, bytes) {
            Ok(()) => Ok(Some(&*bytes)),
            Err(unread) => {
                if tally.is_on() {
                    tally.note(unread_count(unread), 1, size as u64);
                }
                Ok(None)
            }
        }
    }

    /// Checks one mip in place against `runs`. Returns `Ok(false)` on a guest page fault.
    fn check_mip_in_place(
        self: &Arc<Self>,
        runs: &GuestRuns,
        contents: &mut super::Contents,
        level: usize,
        mip: &Mip,
        changes: &mut Vec<upload::Change>,
        spares: &mut upload::ByteSpares,
        tally: &mut Tally,
    ) -> Result<bool> {
        let address = self.address + mip.source.start;
        let size = (mip.source.end - mip.source.start) as usize;
        if !runs.mapped(address, size) {
            // The title has mapped no page for part of this mip, as it
            // leaves the large mips of a streamed texture. There is
            // nothing to read or upload, and XMem marks the texture's
            // watch when a page arrives, so the check can still settle.
            tally.note(Count::UnreadUnmapped, 1, size as u64);
            contents.previous[level] = None;
            return Ok(true);
        }
        let begin = tally.begin();
        let digest = digest_runs(runs, address, size);
        tally.add(begin, Step::Digest, 1, size as u64);
        if let Some(digest) = digest {
            tally.note(Count::InPlace, 1, size as u64);
            if contents.previous[level] == Some(digest) {
                return Ok(true);
            }
            let begin = tally.begin();
            let mut bytes = spares.take(size)?;
            bytes.resize(size, 0);
            let copied = copy_runs(runs, address, &mut bytes);
            tally.add(begin, Step::Read, 1, size as u64);
            if copied {
                // The title may have written the mip since it was
                // digested: keep the digest of what is uploaded.
                let begin = tally.begin();
                let digest = Digest::of(&bytes);
                tally.add(begin, Step::Digest, 1, size as u64);
                if contents.previous[level] != Some(digest) {
                    changes.push(upload::Change { texture: self.clone(), level, bytes, digest });
                }
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Reads and digests mips `start_level..` via the XMem `read_guest` fallback path.
    fn check_fallback_mips(
        self: &Arc<Self>,
        contents: &mut super::Contents,
        start_level: usize,
        fallback: Count,
        changes: &mut Vec<upload::Change>,
        scratch: &mut Scratch,
        spares: &mut upload::ByteSpares,
        tally: &mut Tally,
    ) -> Result<bool> {
        let mut all_read = true;
        for (level, mip) in self.mips.iter().enumerate().skip(start_level) {
            let size = (mip.source.end - mip.source.start) as usize;
            tally.note(fallback, 1, size as u64);
            let begin = tally.begin();
            let read = self.read_mip(mip, &mut scratch.copy, tally)?;
            tally.add(begin, Step::Read, 1, if read.is_some() { size as u64 } else { 0 });
            let Some(bytes) = read else {
                all_read = false;
                contents.previous[level] = None;
                continue;
            };
            let begin = tally.begin();
            let digest = Digest::of(bytes);
            tally.add(begin, Step::Digest, 1, bytes.len() as u64);
            if contents.previous[level] != Some(digest) {
                // Only a changed mip is copied out of the scratch buffer.
                let mut owned = spares.take(bytes.len())?;
                owned.extend_from_slice(bytes);
                changes.push(upload::Change { texture: self.clone(), level, bytes: owned, digest });
            }
        }
        Ok(all_read)
    }

    /// Resolves and rearms on the calling thread for `CheckPool`.
    /// Returns `Some(PreparedInPlace)` when mips can be digested in parallel
    /// without XMem locks, or handles the fallback path inline and returns `None`.
    pub(super) fn prepare_parallel(
        self: &Arc<Self>,
        changes: &mut Vec<upload::Change>,
        scratch: &mut Scratch,
        spares: &mut upload::ByteSpares,
        gpu: u64,
        tally: &mut Tally,
    ) -> Result<Option<PreparedInPlace>> {
        if tally.is_on() {
            self.note_profile(tally);
        }
        let mut check = self.begin_check(gpu, tally);
        let faulted = lock(&self.contents).faulted;
        let begin = tally.begin();
        let span = self.mip_span();
        let resolved = match span {
            Some(span) if !faulted && guarded_copy::available() => {
                Some(backing::guest_runs_mapped(self.address + span.start, (span.end - span.start) as usize))
            }
            _ => None,
        };
        tally.add(begin, Step::Resolve, u64::from(resolved.is_some()), 0);
        let fallback = match resolved {
            Some(Ok(Some(runs))) => {
                // `PreparedInPlace::drop` takes over responsibility for `self.noted`.
                check.settled = true;
                return Ok(Some(PreparedInPlace {
                    texture: Arc::clone(self),
                    runs,
                    settled: AtomicBool::new(false),
                    fallback_from: AtomicUsize::new(usize::MAX),
                    had_changes: AtomicBool::new(false),
                }));
            }
            Some(Ok(None)) => Count::NotXmem,
            Some(Err(_)) => Count::Refused,
            None => Count::Faulted,
        };
        let mut contents = lock(&self.contents);
        let found = changes.len();
        let held = self.residency.first() as usize;
        let all_read = self.check_fallback_mips(
            &mut contents,
            held,
            fallback,
            changes,
            scratch,
            spares,
            tally,
        )?;
        if all_read {
            contents.faulted = false;
        }
        check.settled = all_read && changes.len() == found;
        Ok(None)
    }

    /// Queues an upload of every mip whose guest bytes differ from the digest
    /// last uploaded or published.
    pub(super) fn changed(
        self: &Arc<Self>,
        changes: &mut Vec<upload::Change>,
        scratch: &mut Scratch,
        spares: &mut upload::ByteSpares,
        gpu: u64,
        tally: &mut Tally,
    ) -> Result<()> {
        let mut contents = lock(&self.contents);
        if tally.is_on() {
            self.note_profile(tally);
        }
        let mut check = self.begin_check(gpu, tally);
        let found = changes.len();
        let begin = tally.begin();
        let span = self.mip_span();
        let resolved = match span {
            Some(span) if !contents.faulted && guarded_copy::available() => {
                Some(backing::guest_runs_mapped(self.address + span.start, (span.end - span.start) as usize))
            }
            _ => None,
        };
        tally.add(begin, Step::Resolve, u64::from(resolved.is_some()), 0);
        let (runs, fallback) = match resolved {
            Some(Ok(Some(runs))) => (Some(runs), Count::Faulted),
            Some(Ok(None)) => (None, Count::NotXmem),
            Some(Err(_)) => (None, Count::Refused),
            None => (None, Count::Faulted),
        };
        // Mips without memory are left for the mapping that gives them some.
        // Only single-slice chains leave any out, so the index is the level.
        let held = self.residency.first() as usize;
        if let Some(runs) = runs {
            for (level, mip) in self.mips.iter().enumerate().skip(held) {
                if !self.check_mip_in_place(
                    &runs,
                    &mut contents,
                    level,
                    mip,
                    changes,
                    spares,
                    tally,
                )? {
                    // A page faulted: read the remaining mips and future checks
                    // the old way until a full fallback read succeeds.
                    contents.faulted = true;
                    let all_read = self.check_fallback_mips(
                        &mut contents,
                        level,
                        fallback,
                        changes,
                        scratch,
                        spares,
                        tally,
                    )?;
                    check.settled = all_read && changes.len() == found;
                    return Ok(());
                }
            }
            check.settled = changes.len() == found;
            return Ok(());
        }
        let all_read = self.check_fallback_mips(
            &mut contents,
            held,
            fallback,
            changes,
            scratch,
            spares,
            tally,
        )?;
        if all_read {
            contents.faulted = false;
        }
        // Only a check that read every mip and found each as it was uploaded
        // lets the watch speak for the texture. One that queued an upload is
        // repeated at the next use, which then finds what was uploaded.
        check.settled = all_read && changes.len() == found;
        Ok(())
    }
}

/// A texture resolved for in-place `CheckPool` checking on worker threads.
/// Holds an `Arc<Texture>` and its sequential `GuestRuns` hold until Phase 3 drops it.
pub(super) struct PreparedInPlace {
    texture: Arc<Texture>,
    runs: GuestRuns,
    settled: AtomicBool,
    fallback_from: AtomicUsize,
    had_changes: AtomicBool,
}

impl Drop for PreparedInPlace {
    fn drop(&mut self) {
        if !self.settled.load(Ordering::Acquire) {
            self.texture.noted.store(true, Ordering::Release);
        }
    }
}

impl PreparedInPlace {
    /// Digests (and copies if changed) all mips of this texture using only the
    /// pre-resolved `GuestRuns`, without touching XMem locks.
    pub(super) fn check_in_place(
        &self,
        changes: &mut Vec<upload::Change>,
        spares: &mut upload::ByteSpares,
        tally: &mut Tally,
    ) -> Result<()> {
        let mut contents = lock(&self.texture.contents);
        let found = changes.len();
        let held = self.texture.residency.first() as usize;
        for (level, mip) in self.texture.mips.iter().enumerate().skip(held) {
            if !self.texture.check_mip_in_place(
                &self.runs,
                &mut contents,
                level,
                mip,
                changes,
                spares,
                tally,
            )? {
                contents.faulted = true;
                self.had_changes.store(changes.len() > found, Ordering::Release);
                self.fallback_from.store(level, Ordering::Release);
                return Ok(());
            }
        }
        if changes.len() == found {
            self.settled.store(true, Ordering::Release);
        }
        Ok(())
    }

    /// Completes any mip range that faulted during parallel in-place digesting
    /// via sequential XMem `read_guest` on the calling thread.
    pub(super) fn finish_fallback(
        &self,
        changes: &mut Vec<upload::Change>,
        scratch: &mut Scratch,
        spares: &mut upload::ByteSpares,
        tally: &mut Tally,
    ) -> Result<()> {
        let start_level = self.fallback_from.load(Ordering::Acquire);
        if start_level == usize::MAX {
            return Ok(());
        }
        let mut contents = lock(&self.texture.contents);
        let found = changes.len();
        let all_read = self.texture.check_fallback_mips(
            &mut contents,
            start_level,
            Count::Faulted,
            changes,
            scratch,
            spares,
            tally,
        )?;
        if all_read && !self.had_changes.load(Ordering::Acquire) && changes.len() == found {
            self.settled.store(true, Ordering::Release);
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "../../tests/device/placement/guest_read.rs"]
mod tests;
