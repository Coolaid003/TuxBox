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
use super::{Mip, Texture, guarded_copy, lock, upload};
use crate::submit_profile::{Count, Step, Tally};
use std::sync::Arc;
use std::sync::atomic::Ordering;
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
fn digest_runs(runs: &GuestRuns, address: u64, bytes: usize) -> Option<Digest> {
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

impl Texture {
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

    /// Queues an upload of every mip whose guest bytes differ from the digest
    /// last uploaded or published.
    pub(super) fn changed(
        self: &Arc<Self>,
        changes: &mut Vec<upload::Change>,
        scratch: &mut Scratch,
        spares: &mut upload::ByteSpares,
        tally: &mut Tally,
    ) -> Result<()> {
        let mut contents = lock(&self.contents);
        if tally.is_on() {
            self.note_profile(tally);
        }
        let begin = tally.begin();
        let span = self.mip_span();
        let resolved = match span {
            Some(span) if !contents.faulted && guarded_copy::available() => {
                Some(backing::guest_runs(self.address + span.start, (span.end - span.start) as usize))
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
        let mut all_read = true;
        // Mips without memory are left for the mapping that gives them some.
        // Only single-slice chains leave any out, so the index is the level.
        let held = self.residency.first() as usize;
        for (level, mip) in self.mips.iter().enumerate().skip(held) {
            let address = self.address + mip.source.start;
            let size = (mip.source.end - mip.source.start) as usize;
            if let Some(runs) = &runs {
                let begin = tally.begin();
                let digest = digest_runs(runs, address, size);
                tally.add(begin, Step::Digest, 1, size as u64);
                if let Some(digest) = digest {
                    tally.note(Count::InPlace, 1, size as u64);
                    if contents.previous[level] == Some(digest) {
                        continue;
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
                        continue;
                    }
                }
                // A page faulted: read this texture the old way from now on.
                contents.faulted = true;
            }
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
        if runs.is_none() && all_read {
            contents.faulted = false;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "../../tests/device/placement/guest_read.rs"]
mod tests;
