//! The host memory behind a range of XMem physical pages.
//!
//! amdgpu imports only private anonymous memory as a host pointer (#191).
//! XMem can give each physical page one private backing and leave its other
//! addresses as GPU-only aliases. A GPU import of an alias must then use the
//! backing, so that every alias and the CPU see the same memory.
//!
//! The backing must also stay mapped for as long as an import of it exists.
//! RADV passes every live buffer with each submission, so one import whose
//! host pages are gone makes the kernel refuse every later submission with
//! `EFAULT`, and the device is lost. The importer therefore holds the backing
//! until its native heap is released.
//!
//! XMem provides both through two exports:
//!
//! ```text
//! BOOL TuxBoxAcquirePhysicalBacking(UINT64 address, UINT64 bytes, UINT64* backing, UINT64* hold);
//! void TuxBoxReleasePhysicalBacking(UINT64 hold);
//! ```
//!
//! For a 64 KiB-aligned range, `TuxBoxAcquirePhysicalBacking` writes the start
//! of the contiguous host range that holds the same bytes, which may equal
//! `address`, and a hold. When a range spans pages whose backings are not
//! contiguous, `TuxBoxAcquirePhysicalBackingRuns` (when exported) returns one
//! hold covering an ordered list of 64 KiB-aligned piece runs that can be bound
//! together via a reserved buffer and `UpdateTileMappings`. While a hold lives,
//! XMem keeps those host ranges mapped to private memory, even if the title
//! unmaps, remaps or frees the pages. What it contains after a remap does not
//! matter: the queue retires imports of remapped pages. Acquire fails with
//! `ERROR_NOT_FOUND` when the range holds no XMem physical page; the importer
//! then uses the address itself, as it does without the exports. Any other
//! failure fails the import.
use std::sync::{Arc, OnceLock};
use windows::Win32::Foundation::{
    E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_ADDRESS,
    ERROR_MORE_DATA, ERROR_NOT_FOUND, ERROR_NOT_SUPPORTED, GetLastError,
};
use windows::Win32::System::Diagnostics::Debug::{ReadProcessMemory, WriteProcessMemory};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::core::{HRESULT, Result, s, w};

const INLINE_RUNS: usize = 16;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct BackingRun {
    pub(in super::super) address: u64,
    pub(in super::super) bytes: u64,
}

type Acquire = unsafe extern "system" fn(u64, u64, *mut u64, *mut u64) -> i32;
type AcquireRuns =
    unsafe extern "system" fn(u64, u64, *mut BackingRun, *mut u32, *mut u64) -> i32;
type Release = unsafe extern "system" fn(u64);
type IsBacked = unsafe extern "system" fn(u64, u64) -> i32;
type Classify = unsafe extern "system" fn(u64, u64, *mut [u64; CLASSIFY_KINDS]) -> i32;

/// Kinds `TuxBoxClassifyPhysicalRange` reports, in its order: private CPU
/// view, private arena, shared section, unbacked, not mapped, held.
pub(in super::super) const CLASSIFY_KINDS: usize = 6;
/// `TuxBoxCopyClosedBytes`: host address, buffer, length, nonzero to store.
type CopyClosed = unsafe extern "system" fn(u64, *mut u8, usize, i32) -> i32;
type NoteImport = unsafe extern "system" fn(u64, u64, u64);
type SetInvalidationCallback =
    unsafe extern "system" fn(Option<unsafe extern "system" fn(u64, u64)>);

#[derive(Clone, Copy)]
pub(in super::super) struct Exports {
    acquire: Acquire,
    acquire_runs: Option<AcquireRuns>,
    release: Release,
    is_backed: Option<IsBacked>,
    classify: Option<Classify>,
    /// `TuxBoxAcquirePhysicalAccess`: runs under a hold that XMem does not
    /// take for a host import, for the provider's own short reads and writes.
    access: Option<AcquireRuns>,
    /// `TuxBoxAcquirePhysicalBeside` and `TuxBoxCopyClosedBytes`: the same
    /// around the textures the GPU owns (`placement::ownership`).
    beside: Option<(AcquireRuns, CopyClosed)>,
    /// `TuxBoxNoteImportBytes`: which bytes of an import its buffers cover.
    note_import: Option<NoteImport>,
}

impl Exports {
    #[cfg(test)]
    pub(in super::super) fn new(acquire: Acquire, release: Release) -> Self {
        Self { acquire, acquire_runs: None, release, is_backed: None, classify: None, access: None, beside: None, note_import: None }
    }

    /// With `TuxBoxAcquirePhysicalAccess` too.
    #[cfg(test)]
    pub(in super::super) fn with_access(acquire: Acquire, acquire_runs: AcquireRuns, access: AcquireRuns, release: Release) -> Self {
        Self { access: Some(access), ..Self::with_runs(acquire, acquire_runs, release) }
    }

    /// With `TuxBoxAcquirePhysicalBeside` and `TuxBoxCopyClosedBytes` too.
    #[cfg(test)]
    pub(in super::super) fn with_beside(self, beside: AcquireRuns, copy: CopyClosed) -> Self {
        Self { beside: Some((beside, copy)), ..self }
    }

    /// With `TuxBoxNoteImportBytes` too.
    #[cfg(test)]
    pub(in super::super) fn with_note_import(self, note: NoteImport) -> Self {
        Self { note_import: Some(note), ..self }
    }

    #[cfg(test)]
    pub(in super::super) fn with_runs(acquire: Acquire, acquire_runs: AcquireRuns, release: Release) -> Self {
        Self { acquire_runs: Some(acquire_runs), ..Self::new(acquire, release) }
    }
}

fn lookup() -> Option<Exports> {
    // SAFETY: names match the XMem physical-backing exports documented above.
    unsafe {
        let module = GetModuleHandleW(w!("xmem.dll")).ok()?;
        let acquire = GetProcAddress(module, s!("TuxBoxAcquirePhysicalBacking"))?;
        let acquire_runs = GetProcAddress(module, s!("TuxBoxAcquirePhysicalBackingRuns")).map(
            |symbol| core::mem::transmute::<unsafe extern "system" fn() -> isize, AcquireRuns>(symbol),
        );
        let release = GetProcAddress(module, s!("TuxBoxReleasePhysicalBacking"))?;
        let is_backed = GetProcAddress(module, s!("TuxBoxIsPhysicalBacked")).map(
            |symbol| core::mem::transmute::<unsafe extern "system" fn() -> isize, IsBacked>(symbol),
        );
        let classify = GetProcAddress(module, s!("TuxBoxClassifyPhysicalRange")).map(
            |symbol| core::mem::transmute::<unsafe extern "system" fn() -> isize, Classify>(symbol),
        );
        if let Some(register) = GetProcAddress(module, s!("TuxBoxSetBackingInvalidationCallback")) {
            let set_cb: SetInvalidationCallback = core::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                SetInvalidationCallback,
            >(register);
            set_cb(Some(crate::commands::page_mapping::retire_from_xmem));
        }
        Some(Exports {
            acquire: core::mem::transmute::<unsafe extern "system" fn() -> isize, Acquire>(acquire),
            acquire_runs,
            release: core::mem::transmute::<unsafe extern "system" fn() -> isize, Release>(release),
            is_backed,
            classify,
            access: GetProcAddress(module, s!("TuxBoxAcquirePhysicalAccess")).map(
                |symbol| core::mem::transmute::<unsafe extern "system" fn() -> isize, AcquireRuns>(symbol),
            ),
            beside: GetProcAddress(module, s!("TuxBoxAcquirePhysicalBeside"))
                .zip(GetProcAddress(module, s!("TuxBoxCopyClosedBytes")))
                .map(|(acquire, copy)| {
                    type Symbol = unsafe extern "system" fn() -> isize;
                    (core::mem::transmute::<Symbol, AcquireRuns>(acquire), core::mem::transmute::<Symbol, CopyClosed>(copy))
                }),
            note_import: GetProcAddress(module, s!("TuxBoxNoteImportBytes"))
                .map(|symbol| core::mem::transmute::<unsafe extern "system" fn() -> isize, NoteImport>(symbol)),
        })
    }
}

/// Tests that share the fake XMem's state, which is process-wide, hold this.
#[cfg(test)]
pub(in super::super) static TEST_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
thread_local! {
    /// A fake XMem for the calling test's thread only: tests on other threads
    /// run GPU work whose imports must not meet it.
    pub(in super::super) static TEST_EXPORTS: core::cell::Cell<Option<Exports>> = const { core::cell::Cell::new(None) };
}

fn exports() -> Option<Exports> {
    #[cfg(test)]
    if let Some(exports) = TEST_EXPORTS.get() {
        return Some(exports);
    }
    // The title links XMem, so it is loaded before the first device exists.
    static EXPORTS: OnceLock<Option<Exports>> = OnceLock::new();
    *EXPORTS.get_or_init(lookup)
}

/// Keeps an XMem backing mapped. Drop it only after the native heap.
pub(in super::super) struct Hold {
    release: Release,
    cookie: u64,
}

impl Drop for Hold {
    fn drop(&mut self) {
        // SAFETY: the cookie came from the matching acquire and is released once.
        unsafe { (self.release)(self.cookie) };
    }
}

/// An import's hold, to name the bytes its buffers cover. XMem ignores it once
/// the hold is released.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct HoldName(u64);

impl HoldName {
    /// A buffer on the import covers `bytes` bytes from `offset`. Until the
    /// first call the import counts as all of its pages.
    pub(super) fn covers(self, offset: u64, bytes: u64) {
        if let Some(note) = exports().and_then(|exports| exports.note_import) {
            // SAFETY: the export takes any hold and range.
            unsafe { note(self.0, offset, bytes) };
        }
    }
}

/// Where to import a guest range from.
pub(super) struct Backing {
    pub(super) address: u64,
    /// Shared so that a new hold can outlive a cached import's reuse, until
    /// the cached import's own hold covers the new buffer.
    pub(super) hold: Option<Arc<Hold>>,
}

impl Backing {
    pub(super) fn name(&self) -> Option<HoldName> {
        self.hold.as_ref().map(|hold| HoldName(hold.cookie))
    }
}

/// Contiguous or piece-wise private host backing behind a guest range.
pub(super) enum AcquiredBacking {
    Contiguous(Backing),
    Scattered {
        runs: Vec<BackingRun>,
        hold: Hold,
    },
}

fn log_redirect(base: u64, address: u64) {
    if address != base {
        static REDIRECTED: std::sync::Once = std::sync::Once::new();
        crate::diagnostics::log_once(&REDIRECTED, || {
            "game memory is imported through its XMem backing".into()
        });
    }
}

/// `holes` allows runs at address zero, which `TuxBoxAcquirePhysicalAccess`
/// returns for the stretches of a range where nothing is mapped.
fn acquire_runs_list(
    acquire_runs: impl Fn(u64, u64, *mut BackingRun, *mut u32, *mut u64) -> i32,
    release: Release,
    base: u64,
    size: u64,
    holes: bool,
) -> Result<Option<AcquiredBacking>> {
    let mut inline = [BackingRun { address: 0, bytes: 0 }; INLINE_RUNS];
    let mut overflow = Vec::new();
    let mut count = inline.len() as u32;
    let mut cookie = 0u64;
    // `inline` has `count` writable `BackingRun` slots.
    let slice = if acquire_runs(base, size, inline.as_mut_ptr(), &mut count, &mut cookie) != 0 {
        &inline[..]
    } else {
        let error = unsafe { GetLastError() };
        if error == ERROR_NOT_FOUND {
            return Ok(None);
        }
        if !matches!(error, ERROR_MORE_DATA | ERROR_INSUFFICIENT_BUFFER) || count <= inline.len() as u32 {
            return Err(HRESULT::from_win32(error.0).into());
        }
        if u64::from(count) > size / 65536 {
            return Err(E_INVALIDARG.into());
        }
        overflow.try_reserve_exact(count as usize).map_err(|_| E_OUTOFMEMORY)?;
        overflow.resize(count as usize, BackingRun { address: 0, bytes: 0 });
        // `overflow` has `count` writable `BackingRun` slots.
        if acquire_runs(base, size, overflow.as_mut_ptr(), &mut count, &mut cookie) == 0 {
            let retry_error = unsafe { GetLastError() };
            return if retry_error == ERROR_NOT_FOUND {
                Ok(None)
            } else {
                Err(HRESULT::from_win32(retry_error.0).into())
            };
        }
        &overflow[..]
    };
    let hold = Hold { release, cookie };
    let used = count as usize;
    if used == 0 || used > slice.len() {
        return Err(E_INVALIDARG.into());
    }
    let slice = &slice[..used];
    let mut total = 0u64;
    for run in slice {
        if (run.address == 0 && !holes)
            || !run.address.is_multiple_of(65536)
            || run.bytes == 0
            || !run.bytes.is_multiple_of(65536)
            || run.address.checked_add(run.bytes).is_none()
        {
            return Err(E_INVALIDARG.into());
        }
        total = total.checked_add(run.bytes).ok_or(E_INVALIDARG)?;
    }
    if total != size {
        return Err(E_INVALIDARG.into());
    }
    if slice.len() == 1 {
        let address = slice[0].address;
        log_redirect(base, address);
        return Ok(Some(AcquiredBacking::Contiguous(Backing { address, hold: Some(Arc::new(hold)) })));
    }
    let mut runs = Vec::new();
    runs.try_reserve_exact(slice.len()).map_err(|_| E_OUTOFMEMORY)?;
    runs.extend_from_slice(slice);
    static SCATTERED: std::sync::Once = std::sync::Once::new();
    crate::diagnostics::log_once(&SCATTERED, || {
        "game memory is imported through non-contiguous XMem backings".into()
    });
    Ok(Some(AcquiredBacking::Scattered { runs, hold }))
}

/// Resolve `base..base + size` to contiguous or piece-wise host memory for the GPU.
pub(super) fn acquire_backing(base: u64, size: u64) -> Result<AcquiredBacking> {
    let identity = || AcquiredBacking::Contiguous(Backing { address: base, hold: None });
    let Some(exports) = exports() else { return Ok(identity()) };
    let (mut address, mut cookie) = (0u64, 0u64);
    // SAFETY: both outputs are writable locals.
    if unsafe { (exports.acquire)(base, size, &mut address, &mut cookie) } != 0 {
        let hold = Hold { release: exports.release, cookie };
        if address == 0 || !address.is_multiple_of(65536) {
            return Err(E_INVALIDARG.into());
        }
        log_redirect(base, address);
        return Ok(AcquiredBacking::Contiguous(Backing { address, hold: Some(Arc::new(hold)) }));
    }
    let error = unsafe { GetLastError() };
    if error == ERROR_NOT_FOUND {
        return Ok(identity());
    }
    if error == ERROR_NOT_SUPPORTED
        && let Some(acquire_runs) = exports.acquire_runs
    {
        // SAFETY: the list passes writable outputs.
        let acquire_runs = |base, size, runs, count, hold| unsafe { acquire_runs(base, size, runs, count, hold) };
        return acquire_runs_list(acquire_runs, exports.release, base, size, false).map(|found| found.unwrap_or_else(identity));
    }
    Err(HRESULT::from_win32(error.0).into())
}

/// Resolve `base..base + size` to a single contiguous host backing range.
#[cfg(test)]
pub(super) fn acquire(base: u64, size: u64) -> Result<Backing> {
    match acquire_backing(base, size)? {
        AcquiredBacking::Contiguous(backing) => Ok(backing),
        AcquiredBacking::Scattered { .. } => Err(windows::Win32::Foundation::E_NOTIMPL.into()),
    }
}

fn acquired_runs(base: u64, size: u64) -> Result<Option<(Vec<BackingRun>, Arc<Hold>)>> {
    match acquire_backing(base, size)? {
        AcquiredBacking::Contiguous(Backing { hold: None, .. }) => Ok(None),
        AcquiredBacking::Contiguous(Backing { address, hold: Some(hold) }) => {
            Ok(Some((vec![BackingRun { address, bytes: size }], hold)))
        }
        AcquiredBacking::Scattered { runs, hold } => Ok(Some((runs, Arc::new(hold)))),
    }
}

/// A guest range resolved once to the XMem host runs that hold its bytes. The
/// runs stay mapped to the same memory while this lives.
pub(in super::super) struct GuestRuns {
    start: u64,
    end: u64,
    runs: Vec<BackingRun>,
    /// Set when a page may be closed to the CPU because the GPU owns a texture
    /// beside this range. No page of it is closed while `_hold` lives.
    closed: Option<CopyClosed>,
    _hold: Arc<Hold>,
}

impl GuestRuns {
    /// Whether a page of the range was closed when it was resolved.
    pub(in super::super) fn closed(&self) -> bool {
        self.closed.is_some()
    }

    /// Calls `f` for each piece of `host..host + len`, which `visit` gave: with
    /// true and the offset of a piece copied through a closed page between
    /// `data` and memory, or false and that of one whose page is open, which
    /// `f` then reads or writes itself.
    fn pieces<E>(
        &self,
        host: u64,
        data: *mut u8,
        len: usize,
        write: bool,
        mut f: impl FnMut(bool, usize, usize) -> core::result::Result<(), E>,
    ) -> core::result::Result<(), E> {
        let Some(copy) = self.closed else { return f(false, 0, len) };
        let mut at = 0;
        while at < len {
            let page = 65536 - ((host + at as u64) & 0xffff) as usize;
            let bytes = page.min(len - at);
            // SAFETY: `data` is valid for `len` bytes, and the hold lives.
            let done = unsafe { copy(host + at as u64, data.wrapping_add(at), bytes, write.into()) } != 0;
            f(done, at, bytes)?;
            at += bytes;
        }
        Ok(())
    }

    /// Reads `len` bytes at `host`, which `visit` gave, into `data`. Pieces in
    /// closed pages are read here, and `open` reads the others.
    pub(in super::super) fn read_pieces<E>(
        &self,
        host: u64,
        data: &mut [u8],
        mut open: impl FnMut(u64, &mut [u8]) -> core::result::Result<(), E>,
    ) -> core::result::Result<(), E> {
        let (pointer, len) = (data.as_mut_ptr(), data.len());
        self.pieces(host, pointer, len, false, |done, at, bytes| {
            // SAFETY: the piece lies in `data`, which nothing else uses now.
            let piece = unsafe { core::slice::from_raw_parts_mut(pointer.add(at), bytes) };
            if done { Ok(()) } else { open(host + at as u64, piece) }
        })
    }

    fn write_pieces<E>(
        &self,
        host: u64,
        data: &[u8],
        mut open: impl FnMut(u64, &[u8]) -> core::result::Result<(), E>,
    ) -> core::result::Result<(), E> {
        // The bytes are only read when storing.
        self.pieces(host, data.as_ptr().cast_mut(), data.len(), true, |done, at, bytes| {
            if done { Ok(()) } else { open(host + at as u64, &data[at..at + bytes]) }
        })
    }

    /// Whether every page of `address..address + bytes`, which must lie in the
    /// resolved range, is mapped.
    pub(in super::super) fn mapped(&self, address: u64, bytes: usize) -> bool {
        let end = address.saturating_add(bytes as u64);
        let mut cursor = self.start;
        self.runs.iter().all(|run| {
            let (from, to) = (cursor, cursor.saturating_add(run.bytes));
            cursor = to;
            run.address != 0 || to <= address || end <= from
        })
    }

    /// Visits the host pieces of `address..address + bytes`, which must lie in
    /// the resolved range, in guest order: `f(host, offset, len)`, with
    /// `offset` relative to `address`. Stops at the first error.
    pub(in super::super) fn visit<E>(
        &self,
        address: u64,
        bytes: usize,
        mut f: impl FnMut(u64, usize, usize) -> core::result::Result<(), E>,
    ) -> Option<core::result::Result<(), E>> {
        let end = address.checked_add(bytes as u64)?;
        if address < self.start || end > self.end {
            return None;
        }
        let mut guest_cursor = self.start;
        for run in &self.runs {
            let guest_next = guest_cursor.checked_add(run.bytes)?;
            let copy_lo = guest_cursor.max(address);
            let copy_hi = guest_next.min(end);
            if copy_lo < copy_hi {
                if run.address == 0 {
                    // Nothing is mapped here; see `mapped`.
                    return None;
                }
                let len = (copy_hi - copy_lo) as usize;
                let offset = (copy_lo - address) as usize;
                if let Err(error) = f(run.address + (copy_lo - guest_cursor), offset, len) {
                    return Some(Err(error));
                }
            }
            if guest_next >= end {
                break;
            }
            guest_cursor = guest_next;
        }
        Some(Ok(()))
    }
}

/// Resolve the 64 KiB pages around `address..address + bytes` with one XMem
/// call. `Ok(None)` when they are not XMem's; an error when XMem refuses them,
/// for example because one of them is not mapped.
pub(in super::super) fn guest_runs(address: u64, bytes: usize) -> Result<Option<GuestRuns>> {
    match guest_runs_mapped(address, bytes)? {
        Some(runs) if runs.runs.iter().any(|run| run.address == 0) => Err(HRESULT::from_win32(ERROR_INVALID_ADDRESS.0).into()),
        runs => Ok(runs),
    }
}

/// `guest_runs` that accepts unmapped pages, where XMem can say which they
/// are, as long as one page is mapped. Ask `GuestRuns::mapped` before visiting
/// a part of the range.
pub(in super::super) fn guest_runs_mapped(address: u64, bytes: usize) -> Result<Option<GuestRuns>> {
    let end = address.checked_add(bytes as u64).ok_or(E_INVALIDARG)?;
    let start = address & !0xffff;
    let end = end.checked_next_multiple_of(65536).ok_or(E_INVALIDARG)?;
    // The caller reads or writes these runs itself and lets go at once. Say
    // so where XMem can hear it: a hold for a host import ends write tracking
    // of the pages, since the GPU can write them.
    let runs = match exports().and_then(|exports| Some((exports.access?, exports.release))) {
        // SAFETY: the list passes writable outputs.
        Some((access, release)) => match acquire_runs_list(
            |base, size, runs, count, hold| unsafe { access(base, size, runs, count, hold) },
            release,
            start,
            end - start,
            true,
        )? {
            Some(AcquiredBacking::Contiguous(Backing { address, hold: Some(hold) })) => {
                Some((vec![BackingRun { address, bytes: end - start }], hold))
            }
            Some(AcquiredBacking::Scattered { runs, hold }) => Some((runs, Arc::new(hold))),
            _ => None,
        },
        None => acquired_runs(start, end - start)?,
    };
    Ok(runs.map(|(runs, hold)| GuestRuns { start, end, runs, closed: None, _hold: hold }))
}

/// `guest_runs_mapped` for the bytes of a placed texture, when textures can be
/// left on the GPU: the pages of one beside it stay closed, and its own bytes
/// are worked on around it.
pub(in super::super) fn texture_runs(address: u64, bytes: usize) -> Result<Option<GuestRuns>> {
    let beside = exports().and_then(|exports| Some((exports.beside?, exports.release)));
    let Some(((beside, copy), release)) = beside.filter(|_| super::super::placement::ownership::enabled()) else {
        return guest_runs_mapped(address, bytes);
    };
    let end = address.checked_add(bytes as u64).ok_or(E_INVALIDARG)?;
    let start = address & !0xffff;
    let end = end.checked_next_multiple_of(65536).ok_or(E_INVALIDARG)?;
    let found = std::cell::Cell::new(0);
    let acquire = |_: u64, _: u64, runs: *mut BackingRun, count: *mut u32, hold: *mut u64| {
        // SAFETY: the caller passes writable outputs.
        let result = unsafe { beside(address, bytes as u64, runs, count, hold) };
        found.set(result);
        result
    };
    let (runs, hold) = match acquire_runs_list(acquire, release, start, end - start, true)? {
        Some(AcquiredBacking::Contiguous(Backing { address, hold: Some(hold) })) => {
            (vec![BackingRun { address, bytes: end - start }], hold)
        }
        Some(AcquiredBacking::Scattered { runs, hold }) => (runs, Arc::new(hold)),
        _ => return Ok(None),
    };
    Ok(Some(GuestRuns { start, end, runs, closed: (found.get() == 2).then_some(copy), _hold: hold }))
}

/// Whether a page under `address..address + bytes`, a texture's, is closed
/// because the GPU owns one beside it.
pub(in super::super) fn closed_beside(address: u64, bytes: usize) -> bool {
    super::super::placement::ownership::enabled()
        && matches!(texture_runs(address, bytes), Ok(Some(runs)) if runs.closed())
}

fn visit_xmem_runs(
    address: u64,
    bytes: usize,
    f: impl FnMut(u64, usize, usize) -> Result<()>,
) -> Option<Result<()>> {
    if bytes == 0 {
        return Some(Ok(()));
    }
    match guest_runs(address, bytes) {
        Ok(Some(runs)) => Some(runs.visit(address, bytes, f).unwrap_or_else(|| Err(E_INVALIDARG.into()))),
        Ok(None) => None,
        Err(error) => Some(Err(error)),
    }
}

pub(in super::super) fn is_backed_range(start: u64, end: u64) -> bool {
    if end <= start {
        return false;
    }
    let page_start = start & !0xffff;
    let Some(page_end) = end.checked_next_multiple_of(65536) else {
        return false;
    };
    let Some(exports) = exports() else {
        return false;
    };
    if let Some(is_backed) = exports.is_backed {
        return unsafe { is_backed(page_start, page_end - page_start) != 0 };
    }
    matches!(acquired_runs(page_start, page_end - page_start), Ok(Some(_)))
}

/// Why guest bytes could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Unread {
    /// XMem refused the range, with this error: `ERROR_INVALID_ADDRESS` when
    /// a page of it is not mapped.
    Xmem(HRESULT),
    /// The read failed at this host address.
    At(u64),
}

fn read_host(host: u64, dst: &mut [u8]) -> core::result::Result<(), Unread> {
    let mut got = 0usize;
    let read = unsafe {
        ReadProcessMemory(GetCurrentProcess(), host as *const _, dst.as_mut_ptr().cast(), dst.len(), Some(&mut got))
    };
    if read.is_err() || got != dst.len() {
        return Err(Unread::At(host));
    }
    Ok(())
}

pub(in super::super) fn try_read_xmem_bytes(address: u64, dst: &mut [u8]) -> Option<bool> {
    try_read_xmem(address, dst).map(|res| res.is_ok())
}

fn try_read_xmem(address: u64, dst: &mut [u8]) -> Option<core::result::Result<(), Unread>> {
    if dst.is_empty() {
        return Some(Ok(()));
    }
    let runs = match guest_runs(address, dst.len()) {
        Ok(Some(runs)) => runs,
        Ok(None) => return None,
        Err(error) => return Some(Err(Unread::Xmem(error.code()))),
    };
    Some(
        runs.visit(address, dst.len(), |host, offset, len| read_host(host, &mut dst[offset..offset + len]))
            .unwrap_or(Err(Unread::Xmem(E_INVALIDARG))),
    )
}

/// `read_guest` for the bytes of a placed texture, around the pages of those
/// the GPU owns beside it.
pub(in super::super) fn read_texture(address: u64, dst: &mut [u8]) -> core::result::Result<(), Unread> {
    if dst.is_empty() || !super::super::placement::ownership::enabled() {
        return read_guest(address, dst);
    }
    match texture_runs(address, dst.len()) {
        Ok(None) => read_host(address, dst),
        Ok(Some(runs)) if runs.mapped(address, dst.len()) => runs
            .visit(address, dst.len(), |host, offset, len| runs.read_pieces(host, &mut dst[offset..offset + len], read_host))
            .unwrap_or(Err(Unread::Xmem(E_INVALIDARG))),
        Ok(Some(_)) => Err(Unread::Xmem(HRESULT::from_win32(ERROR_INVALID_ADDRESS.0))),
        Err(error) => Err(Unread::Xmem(error.code())),
    }
}

/// Reads guest bytes through their XMem backing, or at `address` when XMem
/// does not own it, and says why a read failed.
pub(in super::super) fn read_guest(address: u64, dst: &mut [u8]) -> core::result::Result<(), Unread> {
    if let Some(result) = try_read_xmem(address, dst) {
        return result;
    }
    if dst.is_empty() {
        return Ok(());
    }
    read_host(address, dst)
}

pub(in super::super) fn read_guest_bytes(address: u64, dst: &mut [u8]) -> bool {
    read_guest(address, dst).is_ok()
}

/// Bytes of the range by XMem backing, in the order of [`CLASSIFY_KINDS`].
/// `None` when the range is not XMem's or XMem cannot say.
pub(in super::super) fn classify_range(address: u64, bytes: u64) -> Option<[u64; CLASSIFY_KINDS]> {
    let classify = exports()?.classify?;
    let mut kinds = [0; CLASSIFY_KINDS];
    // SAFETY: `kinds` is a writable array of the size the export writes.
    (unsafe { classify(address, bytes, &mut kinds) } != 0).then_some(kinds)
}

fn write_host_slice(host_addr: u64, slice: &[u8]) -> Result<()> {
    let mut written = 0usize;
    unsafe {
        WriteProcessMemory(
            GetCurrentProcess(),
            host_addr as *const _,
            slice.as_ptr().cast(),
            slice.len(),
            Some(&mut written),
        )
    }?;
    if written != slice.len() {
        return Err(E_FAIL.into());
    }
    Ok(())
}

pub(in super::super) fn try_write_xmem_bytes(address: u64, src: &[u8]) -> Option<Result<()>> {
    match visit_xmem_runs(address, src.len(), |host_addr, buf_off, len| {
        write_host_slice(host_addr, &src[buf_off..buf_off + len])
    }) {
        Some(Err(err)) if err.code() == HRESULT::from_win32(ERROR_INVALID_ADDRESS.0) => {
            let end = address.checked_add(src.len() as u64)?;
            let page_start = address & !0xffff;
            let page_end = end.checked_next_multiple_of(65536)?;
            for page in (page_start..page_end).step_by(65536) {
                let copy_lo = page.max(address);
                let copy_hi = (page + 65536).min(end);
                let slice = &src[(copy_lo - address) as usize..(copy_hi - address) as usize];
                match acquired_runs(page, 65536) {
                    Ok(Some((runs, _hold))) => {
                        if let Some(run) = runs.first()
                            && let Err(err) = write_host_slice(run.address + (copy_lo - page), slice)
                        {
                            return Some(Err(err));
                        }
                    }
                    Err(e) if e.code() == HRESULT::from_win32(ERROR_INVALID_ADDRESS.0) => continue,
                    Ok(None) => continue,
                    Err(other) => return Some(Err(other)),
                }
            }
            Some(Ok(()))
        }
        other => other,
    }
}

/// `try_write_xmem_bytes` for the bytes of a placed texture, around the pages
/// of those the GPU owns beside it.
pub(in super::super) fn try_write_texture(address: u64, src: &[u8]) -> Option<Result<()>> {
    if !super::super::placement::ownership::enabled() || src.is_empty() {
        return try_write_xmem_bytes(address, src);
    }
    let runs = match texture_runs(address, src.len()) {
        Ok(runs) => runs?,
        // No page of it is mapped, so there is nothing to write.
        Err(error) if error.code() == HRESULT::from_win32(ERROR_INVALID_ADDRESS.0) => return Some(Ok(())),
        Err(error) => return Some(Err(error)),
    };
    let write = |from: usize, to: usize| {
        runs.visit(address + from as u64, to - from, |host, offset, len| {
            runs.write_pieces(host, &src[from + offset..from + offset + len], write_host_slice)
        })
        .unwrap_or_else(|| Err(E_INVALIDARG.into()))
    };
    if runs.mapped(address, src.len()) {
        return Some(write(0, src.len()));
    }
    let mut at = 0;
    while at < src.len() {
        let end = (at + 65536 - ((address + at as u64) & 0xffff) as usize).min(src.len());
        if runs.mapped(address + at as u64, end - at)
            && let Err(error) = write(at, end)
        {
            return Some(Err(error));
        }
        at = end;
    }
    Some(Ok(()))
}

#[cfg(test)]
#[path = "../../tests/device/heap_backing.rs"]
mod tests;
