//! Descriptors that still name a texture when its native image ends (diagnostic).
//!
//! A descriptor keeps its image through what the provider tracks of it. One
//! that lost its tracking, or holds a view other than the one tracked, can name
//! an image that has gone. With `TUXBOX_CHECK_STALE_IMAGES=1` (and `TUXBOX_LOG`)
//! this keeps, apart from that tracking, which image each host descriptor
//! names: set where a view is created, carried by every copy, and left by an
//! eviction as the host descriptor is. An image gets a number when it is first
//! seen, and a marker on it says when the driver object ends. When the device
//! is lost, the ended images that descriptors still name are logged with those
//! descriptors, then every ended image kept.
//!
//! D3D12 gives images no GPU address. Times are the performance counter's
//! seconds, which vkd3d-proton stamps its address BIND and UNBIND reports with:
//! the image whose life and size match the reported range is the one read.
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::core::{GUID, HRESULT, IUnknown, Interface};

pub(crate) fn enabled() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| {
        crate::diagnostics::logging() && std::env::var("TUXBOX_CHECK_STALE_IMAGES").as_deref() == Ok("1")
    });
    *ON
}

/// Ended images kept for the report, and descriptors named for each.
const KEPT: usize = 32768;
const REPORTED: usize = 1024;
const NAMED: usize = 4;

/// How a descriptor came by what it names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum How {
    /// A view was created there,
    Created,
    /// ... the title's API copied one there,
    Copied,
    /// ... or one was copied into a visible heap.
    Resident,
}

#[derive(Clone, Copy, Debug)]
struct Named {
    image: u64,
    how: How,
    /// The descriptor it was copied from.
    from: usize,
    at: f64,
    /// Its table was evicted since, and its tracking was dropped with it.
    evicted: bool,
}

#[derive(Clone, Debug)]
struct Image {
    what: String,
    born: f64,
    ended: Option<f64>,
}

#[derive(Default)]
struct Shadow {
    slots: BTreeMap<usize, Named>,
    /// The descriptors that name each image.
    named: HashMap<u64, BTreeSet<usize>>,
    images: HashMap<u64, Image>,
    /// Ended images, oldest first.
    ended: VecDeque<u64>,
    /// Visible heaps, by first descriptor: the stride and end.
    heaps: BTreeMap<usize, (usize, usize)>,
}

impl Shadow {
    fn clear(&mut self, range: Range<usize>) {
        let gone: Vec<(usize, u64)> =
            self.slots.extract_if(range, |_, _| true).map(|(slot, named)| (slot, named.image)).collect();
        for (slot, image) in gone {
            if let Some(slots) = self.named.get_mut(&image) {
                slots.remove(&slot);
                if slots.is_empty() {
                    self.named.remove(&image);
                }
            }
        }
    }

    fn set(&mut self, slot: usize, named: Option<Named>) {
        self.clear(slot..slot + 1);
        if let Some(named) = named {
            self.named.entry(named.image).or_default().insert(slot);
            self.slots.insert(slot, named);
        }
    }

    /// The descriptors from `to` now name what those from `from` did.
    fn copy(&mut self, to: usize, from: usize, stride: usize, count: usize, how: How, at: f64) {
        // Read all before writing: the ranges may overlap.
        let named: Vec<Option<Named>> = (0..count)
            .map(|i| from + i * stride)
            .map(|from| self.slots.get(&from).map(|n| Named { how, from, at, evicted: false, ..*n }))
            .collect();
        for (i, named) in named.into_iter().enumerate() {
            self.set(to + i * stride, named);
        }
    }

    fn evict(&mut self, range: Range<usize>) {
        for (_, named) in self.slots.range_mut(range) {
            named.evicted = true;
        }
    }

    fn end(&mut self, image: u64, at: f64) {
        let Some(entry) = self.images.get_mut(&image) else { return };
        entry.ended = Some(at);
        self.ended.push_back(image);
        // An image a descriptor still names stays, whatever its age.
        while self.ended.len() > KEPT {
            let Some(oldest) = self.ended.iter().position(|old| !self.named.contains_key(old)) else { break };
            if let Some(old) = self.ended.remove(oldest) {
                self.images.remove(&old);
            }
        }
    }

    /// The ended images that descriptors still name, with those descriptors,
    /// the visible ones first.
    fn stale(&self) -> Vec<(u64, Vec<(usize, Named)>)> {
        self.ended
            .iter()
            .filter_map(|image| {
                let mut slots: Vec<(usize, Named)> =
                    self.named.get(image)?.iter().filter_map(|slot| Some((*slot, *self.slots.get(slot)?))).collect();
                slots.sort_by_key(|(_, named)| named.how != How::Resident);
                Some((*image, slots))
            })
            .collect()
    }

    /// The slot's number in its visible heap, where that heap is known.
    fn place(&self, slot: usize) -> Option<usize> {
        let (start, (stride, end)) = self.heaps.range(..=slot).next_back()?;
        (slot < *end).then(|| (slot - start) / stride)
    }

    fn describe(&self, image: u64) -> String {
        let Some(entry) = self.images.get(&image) else { return format!("#{image} unknown") };
        let ended = entry.ended.map_or(String::from("live"), |at| format!("{at:.6}"));
        format!("#{image} {} from {:.6} to {ended}", entry.what, entry.born)
    }
}

static SHADOW: LazyLock<Mutex<Shadow>> = LazyLock::new(Default::default);

fn with<R>(act: impl FnOnce(&mut Shadow) -> R) -> R {
    act(&mut SHADOW.lock().unwrap_or_else(|e| e.into_inner()))
}

/// The performance counter in seconds, as vkd3d-proton stamps its log.
fn now() -> f64 {
    let (mut count, mut frequency) = (0, 0);
    // SAFETY: both calls only write the integer they are given.
    let read = unsafe { QueryPerformanceFrequency(&mut frequency).and(QueryPerformanceCounter(&mut count)) };
    if read.is_err() || frequency == 0 { 0.0 } else { count as f64 / frequency as f64 }
}

// The number of an image, and the marker that ends with it.
const NUMBER: GUID = GUID::from_u128(0x5d8e0f0a_6b0a_4c57_9d5e_2f7c9b3a1e01);
const NUMBER_BYTES: u32 = u64::BITS / 8;
const MARKER: GUID = GUID::from_u128(0x5d8e0f0a_6b0a_4c57_9d5e_2f7c9b3a1e02);

struct Life(u64);

impl Drop for Life {
    fn drop(&mut self) {
        let at = now();
        with(|shadow| shadow.end(self.0, at));
    }
}

/// # Safety
///
/// `this` must be a live `Life` marker, `iid` null or readable, and `out` null or valid for a pointer write.
unsafe extern "system" fn query(
    this: *mut crate::proxy::Proxy<(), Life>,
    iid: *const GUID,
    out: *mut *mut core::ffi::c_void,
) -> HRESULT {
    use windows::Win32::Foundation::{E_NOINTERFACE, E_POINTER, S_OK};
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: `out` is not null, so it is valid for the write (`# Safety`).
    unsafe { out.write(core::ptr::null_mut()) };
    // SAFETY: `iid` is not null here, so it is readable (`# Safety`).
    if iid.is_null() || unsafe { iid.read_unaligned() } != IUnknown::IID {
        return E_NOINTERFACE;
    }
    // SAFETY: `this` is live and `out` valid for the write (`# Safety`).
    unsafe {
        crate::proxy::add_ref(this);
        out.write(this.cast());
    }
    S_OK
}

static LIFE: crate::proxy::Slots<3> = [
    crate::slot!(query),
    crate::slot!(crate::proxy::add_ref::<(), Life>),
    crate::slot!(crate::proxy::release::<(), Life>),
];

/// The number of the image `native`, given now if it has none. `guest` is the
/// title's address for it, 0 where the caller has none.
fn number(native: &ID3D12Resource, guest: u64) -> Option<u64> {
    static NUMBERING: Mutex<()> = Mutex::new(());
    // Two threads that number one image would each name it differently.
    let _numbering = NUMBERING.lock().unwrap_or_else(|e| e.into_inner());
    let mut number = 0u64;
    let mut size = NUMBER_BYTES;
    // SAFETY: `size` bytes are written to `number` at most.
    if unsafe { native.GetPrivateData(&NUMBER, &mut size, Some((&raw mut number).cast())) }.is_ok() {
        return Some(number);
    }
    // SAFETY: plain query of a live resource.
    let desc = unsafe { native.GetDesc() };
    if desc.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        return None;
    }
    static LAST: AtomicU64 = AtomicU64::new(0);
    let number = LAST.fetch_add(1, Ordering::Relaxed) + 1;
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: the resource is live for this call.
    let device = unsafe { native.GetDevice(&mut device) }.ok().and(device);
    let mut tiles = 0u32;
    if let Some(device) = &device {
        watch(device.clone());
        if desc.Layout == D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE {
            // SAFETY: only the total tile count is requested.
            unsafe { device.GetResourceTiling(native, Some(&mut tiles), None, None, None, 0, core::ptr::null_mut()) };
        }
    }
    let kind = match (tiles, guest) {
        (0, _) => String::from("committed or placed"),
        (tiles, 0) => format!("reserved {:#x}", u64::from(tiles) << 16),
        (tiles, guest) => format!("reserved {:#x} of title {guest:#x}", u64::from(tiles) << 16),
    };
    let what = format!(
        "{kind} {}x{}x{} mips={} format={} flags={:#x}",
        desc.Width, desc.Height, desc.DepthOrArraySize, desc.MipLevels, desc.Format.0, desc.Flags.0
    );
    let born = now();
    with(|shadow| shadow.images.insert(number, Image { what, born, ended: None }));
    let mut out = core::ptr::null_mut();
    // SAFETY: `LIFE` is an IUnknown table for `Proxy<(), Life>`, which owns the
    // number and frees it on its final release; the data is copied.
    unsafe {
        if crate::proxy::allocate(&LIFE, &[], (), None, Life(number), &mut out).is_err() || out.is_null() {
            return None;
        }
        let marker = IUnknown::from_raw(out);
        let _ = native.SetPrivateDataInterface(&MARKER, &marker);
        let _ = native.SetPrivateData(&NUMBER, NUMBER_BYTES, Some((&raw const number).cast()));
    }
    Some(number)
}

/// The placed texture at `guest` has the image `native`.
pub(crate) fn placed(native: &ID3D12Resource, guest: u64) {
    if enabled() {
        number(native, guest);
    }
}

/// The view at `slot` is about to be of `native`, or of none.
pub(crate) fn wrote(slot: usize, native: Option<&ID3D12Resource>) {
    if !enabled() {
        return;
    }
    let image = native.and_then(|native| number(native, 0));
    let at = now();
    with(|shadow| shadow.set(slot, image.map(|image| Named { image, how: How::Created, from: 0, at, evicted: false })));
}

/// Descriptors are about to be copied to `to`.
pub(crate) fn copied(to: usize, from: usize, stride: usize, count: u32, how: How) {
    if enabled() {
        let at = now();
        with(|shadow| shadow.copy(to, from, stride, count as usize, how, at));
    }
}

/// The descriptors in `range` have null views, or their heap is gone.
pub(crate) fn cleared(range: Range<usize>) {
    if enabled() {
        with(|shadow| shadow.clear(range));
    }
}

/// The table in `range` was evicted: its descriptors stay as they are.
pub(crate) fn evicted(range: Range<usize>) {
    if enabled() {
        with(|shadow| shadow.evict(range));
    }
}

/// A paged arena's visible heap.
pub(crate) fn visible(start: usize, stride: usize, count: u32) {
    if enabled() {
        with(|shadow| shadow.heaps.insert(start, (stride, start + stride * count as usize)));
    }
}

/// The index map's entries that have no slot read visible slot 0. At most every
/// 30 s, `count` gives how many of them hold a record the title copied.
pub(crate) fn unmapped(first: Option<usize>, count: impl FnOnce() -> (usize, usize)) {
    static LAST: Mutex<f64> = Mutex::new(0.0);
    if !enabled() {
        return;
    }
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let at = now();
        if at - *last < 30.0 {
            return;
        }
        *last = at;
    }
    let (records, empty) = count();
    let slot = with(|shadow| {
        first.and_then(|slot| shadow.slots.get(&slot)).map_or(String::from("no image"), |named| {
            format!("{}{}", if named.evicted { "evicted, " } else { "" }, shadow.describe(named.image))
        })
    });
    crate::diagnostics::log(&format!(
        "stale images: unmapped indices hold {records} records and {empty} empty ones, and read slot 0: {slot}"
    ));
}

fn watch(device: ID3D12Device) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let spawned = std::thread::Builder::new().name("TuxBox stale images".into()).spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(250));
                // SAFETY: the thread holds a reference on the device.
                if unsafe { device.GetDeviceRemovedReason() }.is_err() {
                    return report();
                }
            }
        });
        if spawned.is_err() {
            crate::diagnostics::log("stale images: could not start the watcher");
        }
    });
}

/// What the descriptors named. The device is lost.
fn report() {
    let at = now();
    let lines = with(|shadow| {
        let stale = shadow.stale();
        let mut lines = vec![format!(
            "stale images: device lost, seen at {at:.3} s: {} images live, {} ended kept, {} of those named by {} descriptors, {} descriptors name an image",
            shadow.images.len() - shadow.ended.len(),
            shadow.ended.len(),
            stale.len(),
            stale.iter().map(|(_, slots)| slots.len()).sum::<usize>(),
            shadow.slots.len(),
        )];
        for (image, slots) in stale.iter().rev().take(REPORTED) {
            lines.push(format!("stale image: {}, named by {}", shadow.describe(*image), slots.len()));
            for (slot, named) in slots.iter().take(NAMED) {
                let place =
                    shadow.place(*slot).map_or(String::from("no visible heap"), |n| format!("visible slot {n}"));
                lines.push(format!(
                    "stale image: ... descriptor {slot:#x} ({place}) {:?}{} from {:#x} at {:.3}",
                    named.how,
                    if named.evicted { " evicted" } else { "" },
                    named.from,
                    named.at
                ));
            }
        }
        // Two to a line: Wine cuts longer ones short.
        let ended: Vec<u64> = shadow.ended.iter().rev().copied().collect();
        lines.extend(ended.chunks(2).map(|pair| {
            let pair: Vec<String> = pair.iter().map(|image| shadow.describe(*image)).collect();
            format!("ended image: {}", pair.join("; "))
        }));
        lines
    });
    for line in lines {
        crate::diagnostics::log(&line);
    }
    crate::diagnostics::log("stale images: end");
}

#[cfg(test)]
#[path = "../tests/device/stale_images.rs"]
mod tests;
