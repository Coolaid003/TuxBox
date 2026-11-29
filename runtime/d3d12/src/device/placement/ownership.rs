//! Leave a texture the GPU wrote on the GPU until something looks at its
//! memory.
//!
//! A batch that may write a placed texture used to copy it back to the title's
//! pages when it finished, and the queue waited for that. Most such textures
//! are render targets and compute outputs that the title never reads on the
//! CPU, and a batch can name hundreds of megabytes of them.
//!
//! A texture is *owned* by the GPU from a batch that may write it until its
//! pages are next looked at. While it is owned its title memory is stale, and
//! XMem keeps the pages closed to the CPU (`xmem/src/physical_pages/guards.rs`),
//! so nothing can read the stale bytes or write over them unseen. The provider
//! does not check an owned texture against title memory, and does not copy it
//! back.
//!
//! The first access brings the memory up to date: `publish` copies the image
//! to a readback buffer on a copy queue of the provider's own, after the last
//! batch that wrote it, waits for that, and hands the bytes to XMem, which
//! stores them and opens the pages. Who asks:
//!
//! - XMem, when the CPU faults on a closed page, the title's or XMem's own,
//!   or when a provider acquires the pages to read them or import them;
//! - a look at a texture whose guard lost a page, because the title freed or
//!   remapped it (`settle`, `sweep`).
//!
//! A CPU write is the same path: the texture is brought up to date, the
//! store then lands in open memory, and the next use finds it as it finds
//! any title write.
//!
//! The pages are closed after the batch has checked the texture against
//! them, and a store by the title can land in between. So closing them
//! compares the memory with what was uploaded once more (`as_uploaded`), and
//! a texture that differs stays the title's for this batch.
//!
//! # Batches behind a label wait
//!
//! A look waits for the texture's last write to finish on the GPU. A batch
//! with a label wait, or behind one, may not run until the title acts, and
//! the thread that looks may be the one that would let it run. Such a batch
//! therefore still records its copy back, as every batch used to, and is not
//! noted as the texture's last write. When it is done, a texture that is
//! still owned keeps its texels on the GPU and the copy is dropped
//! (`eager_route`); one that was looked at in the meantime, and so opened
//! with the texels from before the batch, is stored from the copy as ever.
//!
//! # What stays as it was
//!
//! Copied back after every batch:
//!
//! - a texture XMem will not close: section-backed pages, pages with no CPU
//!   view, unmapped mips, memory that is not XMem's;
//! - a texture over bytes an imported buffer covers, which the GPU reads with
//!   no CPU access, and any texture over imported pages where the host's
//!   imports do not outlive their closing (`host_profile::closable_imports`);
//! - a texture with bytes in common with another live placed texture, whose
//!   contents the provider reads from those bytes;
//! - a texture whose pages were looked at [`STRIKES`] times while owned. A
//!   title that reads a texture's memory every frame is better served by the
//!   copy after each batch;
//! - NV12 planes;
//! - everything, unless `TUXBOX_GPU_OWNED=1`.
//!
//! # Pages shared with something else
//!
//! A closed page can hold bytes of other textures, and of imported buffers.
//!
//! The provider refreshes and publishes the other textures around the guard
//! (`backing::texture_runs`), by XMem's comparison of physical bytes: the
//! owned texture is asked for only when its own bytes are concerned. The GPU
//! uses the buffers through their import, which a closed page does not stop on
//! the hosts where this is allowed, and reads only the bytes a buffer covers,
//! which are not the texture's. This is the rule `gpu_writes` keeps too, and
//! what the texture's owner has to hold: a shader that reads through an
//! address past the end of its buffer is not promised the texture's texels.
//!
//! # Who may wait for the GPU
//!
//! A look waits for the texture's last write. That batch may itself wait for a
//! publication worker, which needs the `own` of every texture in its job. So a
//! look waits without `own`, and a worker never waits: it brings an owned
//! texture up to date only when its last write is done (`on_worker`), and
//! otherwise stores around the guard. The owned texture is published later and
//! was written by the GPU no earlier than the worker's batch.
//!
//! `publish` runs on whichever thread needs the pages, possibly inside a
//! fault and possibly while that thread holds XMem's pool lock or the
//! provider's placement lock. It takes the texture's `own`, then the owner
//! queue or the texture's `contents`, and calls only XMem's guard exports,
//! which take neither of those locks.
use super::writeback::{Readback, Spares};
use super::{Digest, Images, Texture, lock};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::core::{Result, s, w};

/// Looks at an owned texture's memory after which it is copied back after
/// every batch instead.
const STRIKES: u32 = 4;

/// How long a look at an owned texture's memory waits for the GPU to finish
/// the texture's last write.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(10);

/// Waits a little for `fence` to reach `value`.
fn wait(fence: &ID3D12Fence, value: u64) {
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    // SAFETY: the event is this call's own.
    unsafe {
        match CreateEventW(None, false, false, None) {
            Ok(event) => {
                if fence.SetEventOnCompletion(value, event).is_ok() {
                    WaitForSingleObject(event, 100);
                }
                let _ = windows::Win32::Foundation::CloseHandle(event);
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(1)),
        }
    }
}

/// Waits for `fence` to reach `value`, and says whether it did.
///
/// A batch that left a texture owned was not behind a label wait when it was
/// submitted, so the GPU gets to it without the title's help. Should the title
/// hold its queue some other way, this thread may be the one that lets it go:
/// give up rather than hang it.
fn wait_for(fence: &ID3D12Fence, value: u64) -> bool {
    let begin = std::time::Instant::now();
    // SAFETY: the fence is a live COM object.
    while unsafe { fence.GetCompletedValue() } < value {
        if begin.elapsed() > PATIENCE {
            count(Tally::TimedOut, 1);
            return false;
        }
        wait(fence, value);
    }
    true
}

/// XMem's cell bit for a guard that lost a page.
const LOST: u32 = 1;

type Guard = unsafe extern "system" fn(u64, u64, u64, *mut *const AtomicU32) -> u32;
type Store = unsafe extern "system" fn(u64, u64, *mut u8, usize, *const [u64; 2], usize) -> i32;
type Open = unsafe extern "system" fn(u64);
type Pages = unsafe extern "system" fn(u64) -> u64;
type Callback = unsafe extern "system" fn(u64, u32);
type GuardHeld = unsafe extern "system" fn(i32);
type SetCallback = unsafe extern "system" fn(Option<Callback>);

/// XMem's guard exports.
#[derive(Clone, Copy)]
pub(in super::super) struct Exports {
    pub(in super::super) guard: Guard,
    pub(in super::super) store: Store,
    pub(in super::super) open: Open,
    pub(in super::super) pages: Pages,
    /// `TuxBoxGuardHeldPages`.
    pub(in super::super) guard_held: GuardHeld,
}

fn lookup() -> Option<Exports> {
    if std::env::var("TUXBOX_GPU_OWNED").as_deref() != Ok("1") {
        return None;
    }
    // SAFETY: the names and signatures are XMem's guard exports.
    unsafe {
        let module = GetModuleHandleW(w!("xmem.dll")).ok()?;
        type Symbol = unsafe extern "system" fn() -> isize;
        let exports = Exports {
            guard: core::mem::transmute::<Symbol, Guard>(GetProcAddress(module, s!("TuxBoxGuardPhysicalRange"))?),
            store: core::mem::transmute::<Symbol, Store>(GetProcAddress(module, s!("TuxBoxStoreGuardedBytes"))?),
            open: core::mem::transmute::<Symbol, Open>(GetProcAddress(module, s!("TuxBoxOpenGuard"))?),
            pages: core::mem::transmute::<Symbol, Pages>(GetProcAddress(module, s!("TuxBoxGuardedPages"))?),
            guard_held: core::mem::transmute::<Symbol, GuardHeld>(GetProcAddress(module, s!("TuxBoxGuardHeldPages"))?),
        };
        // What works around a closed page.
        GetProcAddress(module, s!("TuxBoxAcquirePhysicalBeside"))?;
        GetProcAddress(module, s!("TuxBoxCopyClosedBytes"))?;
        let set = core::mem::transmute::<Symbol, SetCallback>(GetProcAddress(module, s!("TuxBoxSetGuardCallback"))?);
        set(Some(guard_callback));
        Some(exports)
    }
}

#[cfg(test)]
thread_local! {
    /// A fake for the calling test's thread only, as `tracking::TEST_EXPORTS`.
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

/// Whether textures can be owned at all on this host.
pub(in super::super) fn enabled() -> bool {
    exports().is_some()
}

/// Tells XMem whether pages under a host import may be closed: whether this
/// host's imports outlive that. Only asked where textures can be owned, and
/// XMem is only told when the answer is new.
pub(in super::super) fn held_pages_closable(closable: impl FnOnce() -> bool) {
    static TOLD: AtomicU32 = AtomicU32::new(0);
    let Some(exports) = exports() else { return };
    let closable = closable();
    if TOLD.swap(1 + u32::from(closable), Ordering::AcqRel) != 1 + u32::from(closable) {
        // SAFETY: the export takes a flag.
        unsafe { (exports.guard_held)(closable.into()) };
    }
}

thread_local! {
    static WORKER: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

/// Marks the calling thread as a publication worker, which must not wait for
/// the GPU on an owned texture's behalf.
pub(super) fn on_worker() {
    WORKER.set(true);
}

/// What happened, since the process started. `TuxBoxPlacementOwnership`
/// reports these in this order, and the submit profile the change per window.
#[derive(Clone, Copy)]
#[repr(usize)]
pub(crate) enum Tally {
    /// Textures a batch may have written that stayed on the GPU, and the bytes
    /// a copy back would have read.
    Owned,
    OwnedBytes,
    /// Textures copied back after their batch, and those bytes.
    Eager,
    EagerBytes,
    /// Owned textures brought up to date because the CPU touched their pages,
    Faulted,
    /// ... a provider acquired their pages,
    Acquired,
    /// ... or a page left the guard, a batch copied them back, or their
    /// guard could not be closed again.
    Settled,
    /// The bytes those read back, and the time they took in nanoseconds.
    PublishedBytes,
    PublishedTime,
    /// Why a written texture was copied back: XMem refused its pages,
    Refused,
    /// ... another placed texture has bytes in common with it,
    Shared,
    /// ... its pages were looked at too often,
    Struck,
    /// ... or its batch has a label wait or sits behind one. Such a copy is
    /// recorded even for a texture that stays owned.
    Held,
    /// Copies back dropped because their texture was still owned when its
    /// batch, one with a label wait, was done.
    Kept,
    /// Textures copied back because the title wrote them while they were being
    /// closed, or something was waiting to look at them.
    Raced,
    /// Owned textures whose last write did not finish in time to be read back.
    TimedOut,
    /// `Refused` by XMem's reason: a page of the texture is not mapped,
    RefusedUnmapped,
    /// ... is section-backed, with more than one CPU view,
    RefusedSection,
    /// ... is under a hold, such as a host import's,
    RefusedHeld,
    /// ... or the texture's memory is not XMem's physical pages at all.
    RefusedForeign,
    /// The bytes a copy back reads for the refused textures.
    RefusedBytes,
    /// More of XMem's reasons: a page is in a reservation of the title's own,
    RefusedOwn,
    /// ... has no CPU view, only a backing for the GPU,
    RefusedNoView,
    /// ... is under a host import that reaches the texture's bytes,
    RefusedImported,
    /// ... or something else.
    RefusedOther,
    /// The bytes behind `Shared`, `Struck` and each reason.
    SharedBytes,
    StruckBytes,
    UnmappedBytes,
    SectionBytes,
    HeldBytes,
    ForeignBytes,
    OwnBytes,
    NoViewBytes,
    ImportedBytes,
    OtherBytes,
    /// Of `Owned`, textures that share a page with another placed texture.
    Beside,
}

pub(crate) const TALLIES: usize = 36;
const TALLY_NAMES: [&str; TALLIES] = [
    "owned", "owned-bytes", "eager", "eager-bytes", "faulted", "acquired", "settled", "published-bytes", "published-ns",
    "refused", "shared", "struck", "held", "kept", "raced", "timed-out",
    "refused-unmapped", "refused-section", "refused-held", "refused-foreign", "refused-bytes",
    "refused-own", "refused-no-view", "refused-imported", "refused-other",
    "shared-bytes", "struck-bytes", "refused-unmapped-bytes", "refused-section-bytes", "refused-held-bytes",
    "refused-foreign-bytes", "refused-own-bytes", "refused-no-view-bytes", "refused-imported-bytes", "refused-other-bytes",
    "beside",
];
static TALLY: [AtomicU64; TALLIES] = [const { AtomicU64::new(0) }; TALLIES];
static REPORTED: [AtomicU64; TALLIES] = [const { AtomicU64::new(0) }; TALLIES];

pub(super) fn count(tally: Tally, amount: u64) {
    TALLY[tally as usize].fetch_add(amount, Ordering::Relaxed);
}

/// Whether textures can be owned, and the counters.
pub(crate) fn tallies() -> (bool, [u64; TALLIES]) {
    (enabled(), core::array::from_fn(|index| TALLY[index].load(Ordering::Relaxed)))
}

/// What changed since the last call, for the submit profile: a line for what
/// was owned and looked at, and one for what was copied back and why. Empty
/// when nothing changed.
pub(crate) fn window_lines() -> Vec<String> {
    use std::fmt::Write;
    let delta: [u64; TALLIES] = core::array::from_fn(|index| {
        let now = TALLY[index].load(Ordering::Relaxed);
        now - REPORTED[index].swap(now, Ordering::Relaxed)
    });
    if delta.iter().all(|&value| value == 0) {
        return Vec::new();
    }
    let line = |title: &str, tallies: &[Tally]| {
        let mut line = String::from(title);
        for &tally in tallies {
            let (name, value) = (TALLY_NAMES[tally as usize], delta[tally as usize]);
            if let Some(name) = name.strip_suffix("-bytes") {
                let _ = write!(line, " {name}-mib={:.1}", value as f64 / 1048576.0);
            } else if let Some(name) = name.strip_suffix("-ns") {
                let _ = write!(line, " {name}-ms={:.3}", value as f64 * 1e-6);
            } else {
                let _ = write!(line, " {name}={value}");
            }
        }
        line
    };
    use Tally::*;
    vec![
        line("owned:", &[Owned, OwnedBytes, Beside, Kept, Faulted, Acquired, Settled, PublishedBytes, PublishedTime, Raced, TimedOut]),
        line("copied back:", &[
            Eager, EagerBytes, Held, Shared, SharedBytes, Struck, StruckBytes, Refused, RefusedBytes, RefusedUnmapped,
            UnmappedBytes, RefusedSection, SectionBytes, RefusedHeld, HeldBytes, RefusedImported, ImportedBytes,
            RefusedForeign, ForeignBytes, RefusedOwn, OwnBytes, RefusedNoView, NoViewBytes, RefusedOther, OtherBytes,
        ]),
    ]
}

/// How other placed textures lie to a texture.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Relation {
    /// No other has bytes in its pages.
    Alone,
    /// Another has bytes in its pages, and none has any of its bytes.
    Beside,
    /// Another has some of its bytes.
    Aliased,
}

/// `range` widened to 64 KiB pages.
fn pages(range: &core::ops::Range<u64>) -> core::ops::Range<u64> {
    range.start & !0xffff..range.end.next_multiple_of(0x10000)
}

/// How textures at `others` lie to one at `bytes`.
pub(super) fn relation(bytes: &core::ops::Range<u64>, others: impl Iterator<Item = core::ops::Range<u64>>) -> Relation {
    let (pages_of, mut relation) = (pages(bytes), Relation::Alone);
    for other in others {
        if super::overlaps(&other, bytes) {
            return Relation::Aliased;
        }
        if super::overlaps(&pages(&other), &pages_of) {
            relation = Relation::Beside;
        }
    }
    relation
}

/// Why a texture is being brought up to date.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Trigger {
    Fault,
    Acquire,
    Settle,
}

/// The ownership of one texture. Its lock orders everything that closes,
/// stores to or opens the texture's pages.
#[derive(Default)]
pub(super) struct Own {
    /// XMem's cell for the guard over the pages, while they are closed.
    cell: Option<Cell>,
    /// The last batch that may have written the texture while it was owned:
    /// its queue's reader fence, and the value that fence reaches when the
    /// batch is done.
    written: Option<(ID3D12Fence, u64)>,
    /// How often the texture's pages were looked at while it was owned, or
    /// written while they were being closed.
    strikes: u32,
    /// How many threads wait for the last write to bring the memory up to
    /// date. A batch meanwhile is not left owned, or they might wait for ever.
    looking: u32,
}

struct Cell(*const AtomicU32);
// SAFETY: the cell is an atomic that XMem keeps alive until the guard opens.
unsafe impl Send for Cell {}

/// What a batch's copy back of one texture does with its bytes.
pub(super) enum Route {
    /// The pages are open: stored as ever.
    Plain,
    /// The pages are closed, so nothing has looked at them since they were:
    /// the texture stays owned, and the copy is dropped.
    Keep,
}

/// The copy queue that reads owned textures back, one per device.
pub(super) struct Owner {
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    next: u64,
    spares: Arc<Spares>,
}

// SAFETY: D3D12 queues and fences are free-threaded.
unsafe impl Send for Owner {}

impl Owner {
    fn new(device: &ID3D12Device) -> Result<Self> {
        let desc = D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COPY, ..Default::default() };
        // SAFETY: the queue and fence belong to this live device.
        Ok(Self {
            queue: unsafe { device.CreateCommandQueue(&desc)? },
            fence: unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE)? },
            next: 0,
            spares: Arc::default(),
        })
    }
}

/// What a device's placed textures share for ownership.
#[derive(Default)]
pub(super) struct Shared {
    /// Counts the textures made and dropped, which is when `relation` can change.
    pub(super) generation: AtomicU64,
    /// The most pages one texture covers, in bytes.
    pub(super) widest: AtomicU64,
    owner: Mutex<Option<Owner>>,
}

impl Shared {
    /// Notes a texture that was made or dropped.
    pub(super) fn changed(&self, texture: &Texture) {
        let pages = texture.pages();
        self.widest.fetch_max(pages.end - pages.start, Ordering::AcqRel);
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
}

/// Owned textures by the cookie of their guard. An owned texture stays alive
/// when the title releases it: its image is the only copy of its texels.
static OWNED: Mutex<Option<HashMap<u64, Arc<Texture>>>> = Mutex::new(None);
static COOKIES: AtomicU64 = AtomicU64::new(0);
/// How many textures are owned, to keep `sweep` off the lock.
static LIVE: AtomicU64 = AtomicU64::new(0);

pub(super) fn cookie() -> u64 {
    COOKIES.fetch_add(1, Ordering::Relaxed) + 1
}

/// A fault is served on a thread of the provider's own. The faulting thread
/// is inside its exception handler, on a stack sized by the title for the
/// title's work, and waits here.
type Look = (Arc<Texture>, std::sync::mpsc::SyncSender<()>);
static LOOKS: OnceLock<Option<std::sync::mpsc::Sender<Look>>> = OnceLock::new();

fn looks() -> Option<&'static std::sync::mpsc::Sender<Look>> {
    LOOKS
        .get_or_init(|| {
            let (sender, looks) = std::sync::mpsc::channel::<Look>();
            std::thread::Builder::new()
                .name("TuxBox texture owner".into())
                .spawn(move || {
                    for (texture, done) in looks {
                        texture.publish(Trigger::Fault);
                        let _ = done.send(());
                    }
                })
                .ok()
                .map(|_| sender)
        })
        .as_ref()
}

/// XMem needs the pages of `cookie`: `reason` is 0 for a CPU fault, 1 for a
/// provider's acquire, and 2 for this provider's own work on the texture's
/// bytes, which XMem lets go on around the guard if it stays closed.
unsafe extern "system" fn guard_callback(cookie: u64, reason: u32) {
    let texture = OWNED.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|owned| owned.get(&cookie).cloned());
    let Some(texture) = texture else { return };
    if reason == 2 && WORKER.get() {
        return texture.publish_if_written(Trigger::Acquire);
    }
    if reason != 0 {
        return texture.publish(Trigger::Acquire);
    }
    let (done, wait) = std::sync::mpsc::sync_channel(1);
    match looks().map(|looks| looks.send((texture.clone(), done))) {
        Some(Ok(())) => {
            let _ = wait.recv();
        }
        _ => texture.publish(Trigger::Fault),
    }
}

/// Brings up to date every owned texture whose guard lost a page: the title
/// freed or remapped it, and what is mapped there now is not the texture's.
pub(super) fn sweep() {
    if LIVE.load(Ordering::Acquire) == 0 {
        return;
    }
    let owned: Vec<Arc<Texture>> = match OWNED.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        Some(owned) => owned.values().cloned().collect(),
        None => return,
    };
    for texture in owned {
        texture.settle();
    }
}

impl Texture {
    /// The texture's range widened to 64 KiB pages: what a guard closes.
    pub(super) fn pages(&self) -> core::ops::Range<u64> {
        pages(&self.range())
    }

    /// How other live placed textures lie to this one's bytes and pages.
    fn relation(self: &Arc<Self>, images: &Images) -> Relation {
        // Zero is "not worked out yet".
        let generation = images.1.generation.load(Ordering::Acquire) + 1;
        let cached = self.relation.load(Ordering::Acquire);
        if cached >> 2 == generation {
            return match cached & 3 {
                0 => Relation::Alone,
                1 => Relation::Beside,
                _ => Relation::Aliased,
            };
        }
        let pages = self.pages();
        let widest = images.1.widest.load(Ordering::Acquire);
        // The references outlive the lock: dropping a last one takes it.
        let others: Vec<Arc<Texture>> = lock(&images.0)
            .range(pages.start.saturating_sub(widest)..pages.end)
            .flat_map(|(_, aliases)| aliases)
            .filter_map(|alias| alias.texture.upgrade())
            .filter(|other| !Arc::ptr_eq(other, self))
            .collect();
        let relation = relation(&self.range(), others.iter().map(|other| other.range()));
        self.relation.store(generation << 2 | relation as u64, Ordering::Release);
        relation
    }

    fn copy_bytes(&self) -> u64 {
        self.mips.iter().map(|mip| mip.bytes).sum()
    }

    /// Whether this batch leaves the texture on the GPU. Closes its pages when
    /// they are open. Call it before the batch runs: a texture that cannot be
    /// owned is copied back, and that copy is recorded with the batch.
    pub(super) fn own(self: &Arc<Self>, images: &Images) -> bool {
        let Some(exports) = exports() else { return false };
        if self.plane.is_none() {
            return false;
        }
        if self.struck.load(Ordering::Acquire) {
            count(Tally::Struck, 1);
            count(Tally::StruckBytes, self.copy_bytes());
            return false;
        }
        let relation = self.relation(images);
        if relation == Relation::Aliased {
            count(Tally::Shared, 1);
            count(Tally::SharedBytes, self.copy_bytes());
            return false;
        }
        let mut own = lock(&self.own);
        if own.lost() {
            drop(own);
            own = self.publish_when_written(Trigger::Settle);
        }
        if own.looking != 0 {
            // Its copy is recorded, for whoever finds the pages open by then.
            count(Tally::Raced, 1);
            return false;
        }
        let owned = own.cell.is_some() || self.close(&mut own, exports);
        if owned && relation == Relation::Beside {
            count(Tally::Beside, 1);
        }
        owned
    }

    fn close(self: &Arc<Self>, own: &mut Own, exports: Exports) -> bool {
        let mut cell = core::ptr::null();
        // SAFETY: `cell` is a writable output.
        let refused = unsafe { (exports.guard)(self.address, self.size, self.cookie, &mut cell) };
        if refused != 0 || cell.is_null() {
            count(Tally::Refused, 1);
            let copied = self.copy_bytes();
            let (reason, bytes) = match refused {
                1 => (Tally::RefusedUnmapped, Tally::UnmappedBytes),
                2 => (Tally::RefusedSection, Tally::SectionBytes),
                3 => (Tally::RefusedHeld, Tally::HeldBytes),
                4 => (Tally::RefusedOwn, Tally::OwnBytes),
                5 => (Tally::RefusedNoView, Tally::NoViewBytes),
                6 => (Tally::RefusedForeign, Tally::ForeignBytes),
                9 => (Tally::RefusedImported, Tally::ImportedBytes),
                _ => (Tally::RefusedOther, Tally::OtherBytes),
            };
            count(Tally::RefusedBytes, copied);
            count(reason, 1);
            count(bytes, copied);
            return false;
        }
        own.cell = Some(Cell(cell));
        OWNED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().insert(self.cookie, self.clone());
        LIVE.fetch_add(1, Ordering::AcqRel);
        self.owned.store(true, Ordering::Release);
        if !self.as_uploaded() {
            // The title wrote the texture after this batch checked it. Its
            // bytes are not on the GPU, so the memory must stay the texture's
            // source: the next use uploads them.
            count(Tally::Raced, 1);
            self.opened(own);
            self.strike(own);
            return false;
        }
        true
    }

    /// Whether the closed pages hold each mip as it was last uploaded or
    /// published, so that the image has everything the title wrote.
    fn as_uploaded(&self) -> bool {
        thread_local! {
            static SCRATCH: core::cell::RefCell<Vec<u8>> = const { core::cell::RefCell::new(Vec::new()) };
        }
        let contents = lock(&self.contents);
        SCRATCH.with_borrow_mut(|scratch| {
            let mut checked: Option<(core::ops::Range<u64>, Digest)> = None;
            self.mips.iter().enumerate().all(|(level, mip)| {
                // The slices of a volume share one range.
                if let Some((range, digest)) = &checked
                    && *range == mip.source
                {
                    return contents.previous[level] == Some(*digest);
                }
                let size = (mip.source.end - mip.source.start) as usize;
                if scratch.len() < size {
                    if scratch.try_reserve(size - scratch.len()).is_err() {
                        return false;
                    }
                    scratch.resize(size, 0);
                }
                // With no run to store, every byte comes from the memory.
                if !self.store_guarded(self.address + mip.source.start, &mut scratch[..size], Some(&[])) {
                    return false;
                }
                let digest = Digest::of(&scratch[..size]);
                checked = Some((mip.source.clone(), digest));
                contents.previous[level] == Some(digest)
            })
        })
    }

    /// Notes the batch that left the texture owned, once its reader fence is
    /// signalled: `reader` reaches `tick` when the batch is done.
    pub(super) fn written(self: &Arc<Self>, reader: &ID3D12Fence, tick: u64) {
        let mut own = lock(&self.own);
        if own.cell.is_some() {
            own.written = Some((reader.clone(), tick));
            return;
        }
        // Something looked at the pages while the batch was being submitted,
        // which opened them. Close them again, or copy the batch's work back
        // now: no copy was recorded with it.
        let closed = !self.struck.load(Ordering::Acquire) && exports().is_some_and(|exports| self.close(&mut own, exports));
        if closed {
            own.written = Some((reader.clone(), tick));
            return;
        }
        count(Tally::Settled, 1);
        // The batch may wait for a worker that needs this texture.
        drop(own);
        wait_for(reader, tick);
        let _own = lock(&self.own);
        if let Err(error) = self.read_back(reader, tick, false) {
            crate::diagnostics::recording_error(format_args!(
                "placed texture at {:#x} could not be copied back after its batch: {:?}",
                self.address,
                error.code()
            ));
        }
    }

    /// Whether the texture is owned, so that its title memory must not be
    /// read. A texture whose guard lost a page is brought up to date first.
    pub(super) fn settle(self: &Arc<Self>) -> bool {
        if !self.owned.load(Ordering::Acquire) {
            return false;
        }
        let own = lock(&self.own);
        if own.lost() {
            drop(own);
            drop(self.publish_when_written(Trigger::Settle));
            return false;
        }
        own.cell.is_some()
    }

    /// Brings the title's memory up to date and opens it.
    pub(super) fn publish(self: &Arc<Self>, trigger: Trigger) {
        drop(self.publish_when_written(trigger));
    }

    /// `publish` once the texture's last write is done. The wait holds no
    /// lock: the write may sit behind a publication worker that needs `own`.
    fn publish_when_written(self: &Arc<Self>, trigger: Trigger) -> MutexGuard<'_, Own> {
        let mut own = lock(&self.own);
        own.looking += 1;
        while let Some((reader, tick)) = own.written.clone() {
            // SAFETY: the fence is a live COM object.
            if unsafe { reader.GetCompletedValue() } >= tick {
                break;
            }
            drop(own);
            let done = wait_for(&reader, tick);
            own = lock(&self.own);
            if !done {
                break;
            }
        }
        own.looking -= 1;
        self.publish_locked(&mut own, trigger);
        own
    }

    /// `publish` for a caller that must not wait for the GPU: only when there
    /// is nothing to wait for.
    fn publish_if_written(self: &Arc<Self>, trigger: Trigger) {
        let mut own = lock(&self.own);
        // SAFETY: the fence is a live COM object.
        if own.written.as_ref().is_none_or(|(reader, tick)| unsafe { reader.GetCompletedValue() } >= *tick) {
            self.publish_locked(&mut own, trigger);
        }
    }

    fn publish_locked(self: &Arc<Self>, own: &mut Own, trigger: Trigger) {
        if own.cell.is_none() {
            return;
        }
        let begin = std::time::Instant::now();
        let written = own.written.take();
        // SAFETY: the export takes any cookie.
        let closed = exports().map_or(0, |exports| unsafe { (exports.pages)(self.cookie) });
        if let Some((reader, tick)) = written
            && closed != 0
        {
            match self.read_back(&reader, tick, true) {
                Ok(bytes) => count(Tally::PublishedBytes, bytes),
                Err(error) => crate::diagnostics::recording_error(format_args!(
                    "GPU-owned texture at {:#x} could not be read back, so its title memory is stale: {:?}",
                    self.address,
                    error.code()
                )),
            }
        }
        self.opened(own);
        count(Tally::PublishedTime, begin.elapsed().as_nanos() as u64);
        count(
            match trigger {
                Trigger::Fault => Tally::Faulted,
                Trigger::Acquire => Tally::Acquired,
                Trigger::Settle => Tally::Settled,
            },
            1,
        );
        if trigger != Trigger::Settle {
            self.strike(own);
        }
    }

    /// Counts a time the texture could not stay owned because of what the
    /// title does with its memory. After [`STRIKES`] it is no longer tried.
    fn strike(&self, own: &mut Own) {
        own.strikes += 1;
        if own.strikes == STRIKES {
            self.struck.store(true, Ordering::Release);
            let desc = &self.desc;
            crate::diagnostics::log(&format!(
                "placed texture at {:#x} ({}x{}x{} format {} layout {:#x}) had its memory read or written {STRIKES} times while the GPU owned it; it is copied back after each batch from now on",
                self.address, desc.Width, desc.Height, desc.DepthOrArraySize, desc.Format.0, desc.Layout.0
            ));
        }
    }

    /// Opens the texture's pages. Their bytes are up to date, or gone.
    pub(super) fn opened(&self, own: &mut Own) {
        if own.cell.take().is_none() {
            return;
        }
        own.written = None;
        self.owned.store(false, Ordering::Release);
        if let Some(exports) = exports() {
            // SAFETY: the guard is this texture's, and its cell is not read again.
            unsafe { (exports.open)(self.cookie) };
        }
        let removed = OWNED.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|owned| owned.remove(&self.cookie));
        if removed.is_some() {
            LIVE.fetch_sub(1, Ordering::AcqRel);
        }
        // The caller's reference outlives the one dropped here.
    }

    /// Copies the image to a buffer after the batch that `reader` finishes at
    /// `tick`, waits for that, and stores it: through the guard when the
    /// pages are closed. The caller holds `own`.
    fn read_back(self: &Arc<Self>, reader: &ID3D12Fence, tick: u64, guarded: bool) -> Result<u64> {
        // SAFETY: the fence is a live COM object.
        if unsafe { reader.GetCompletedValue() } < tick {
            return Err(windows::core::HRESULT::from_win32(windows::Win32::Foundation::ERROR_TIMEOUT.0).into());
        }
        let images = self.images.upgrade().ok_or(E_FAIL)?;
        let mut device = None;
        // SAFETY: the image is live, and so is its device.
        unsafe { self.native.GetDevice::<ID3D12Device>(&mut device)? };
        let device = device.ok_or(E_FAIL)?;
        let (readback, fence, value) = {
            let mut slot = lock(&images.1.owner);
            let owner = match slot.as_mut() {
                Some(owner) => owner,
                None => slot.insert(Owner::new(&device)?),
            };
            let readback = Readback::record(&device, D3D12_COMMAND_LIST_TYPE_COPY, core::slice::from_ref(self), &owner.spares)?;
            // SAFETY: the queue, the fences and the closed list are live.
            unsafe {
                owner.queue.Wait(reader, tick)?;
                owner.queue.ExecuteCommandLists(&[Some(readback.list.clone())]);
                owner.next += 1;
                owner.queue.Signal(&owner.fence, owner.next)?;
            }
            (readback, owner.fence.clone(), owner.next)
        };
        // The batch is done, so this is only as long as the copy takes.
        if !wait_for(&fence, value) {
            // The GPU still owns the recording.
            std::mem::forget(readback);
            return Err(windows::core::HRESULT::from_win32(windows::Win32::Foundation::ERROR_TIMEOUT.0).into());
        }
        // A lost device completes every fence, with nothing copied.
        if unsafe { fence.GetCompletedValue() } == u64::MAX {
            std::mem::forget(readback);
            return Err(E_FAIL.into());
        }
        let bytes = readback.bytes();
        let result = readback.complete_held(guarded);
        readback.recycle();
        result.map(|()| bytes)
    }

    /// Stores `data`, a whole mip in the title's layout, at `address` through
    /// this texture's guard. With `runs` only those bytes are stored. `data`
    /// comes back as the memory holds it; false when a page was not stored.
    pub(super) fn store_guarded(&self, address: u64, data: &mut [u8], runs: Option<&[[u64; 2]]>) -> bool {
        let Some(exports) = exports() else { return false };
        let (list, count) = runs.map_or((core::ptr::null(), 0), |runs| (runs.as_ptr(), runs.len()));
        // SAFETY: `data` and `runs` are live for the call.
        unsafe { (exports.store)(self.cookie, address, data.as_mut_ptr(), data.len(), list, count) != 0 }
    }
}

impl Own {
    /// Whether the guard lost a page.
    fn lost(&self) -> bool {
        // SAFETY: the cell lives while the guard does.
        self.cell.as_ref().is_some_and(|cell| unsafe { &*cell.0 }.load(Ordering::Acquire) & LOST != 0)
    }

    /// The fence value of the write a look waits for.
    #[cfg(test)]
    pub(super) fn waits_for(&self) -> Option<u64> {
        self.written.as_ref().map(|write| write.1)
    }

    /// What becomes of a copy back that was recorded with the batch `reader`
    /// finished at `tick`. A texture that stays owned waits for that batch
    /// from now on, unless the write it already waits for is still running:
    /// this batch is done, so either way a look finds the work of both.
    pub(super) fn eager_route(&mut self, reader: &ID3D12Fence, tick: u64) -> Route {
        if self.cell.is_none() {
            return Route::Plain;
        }
        // SAFETY: the fence is a live COM object.
        let running = self.written.as_ref().is_some_and(|(fence, value)| unsafe { fence.GetCompletedValue() } < *value);
        if !running {
            self.written = Some((reader.clone(), tick));
        }
        count(Tally::Kept, 1);
        Route::Keep
    }
}
