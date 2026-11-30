//! Keep CPU-backed tiled Xbox textures coherent with their desktop images.
mod addresses;
mod budget;
mod check_pool;
mod descriptors;
mod digest;
pub(crate) mod gpu_writes;
mod heap_writes;
mod guarded_copy;
mod guarded_digest;
mod guest_read;
mod mips;
mod narrowed;
mod overlap;
mod pending;
mod publication;
mod readback_stats;
mod regions;
mod residency;
mod spares;
mod tracking;
mod upload;
mod waits;
mod writeback;
pub(crate) use descriptors::{DescriptorMap, DescriptorRange, HeapViews, PlacedView, Views};
pub(in crate::device) use digest::{Digest, Hasher};
pub(in crate::device) use guarded_copy::{available as guarded_copy_available, read as guarded_copy_read};
pub(crate) use guarded_copy::recover as recover_guarded_copy;
pub(crate) use publication::QueueAccess;
pub(crate) use readback_stats::Source as WriteSource;
use waits::Timeline;

use super::Device;
use crate::submit_profile::{Step, Tally};
use std::sync::atomic::AtomicU64;
use core::{ffi::c_void, ops::Range};
use std::collections::{BTreeMap, btree_map::Entry};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use tuxbox_xg_layout::{Desc, Plane};
use windows::Win32::Foundation::{E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{HRESULT, Interface, Result};

/// Passes on whether this device's imports leave the OS write watch alone
/// (`host_profile::quiet_imports`), which decides whether a placed texture
/// over imported pages can be left unchecked.
pub(super) fn held_pages_watchable(quiet: impl FnOnce() -> bool) {
    tracking::watch_held_pages(quiet);
}

pub(crate) fn supported_state(state: D3D12_RESOURCE_STATES, flags: D3D12_RESOURCE_FLAGS) -> bool {
    let allowed = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE
        | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE
        | D3D12_RESOURCE_STATE_COPY_SOURCE;
    state == D3D12_RESOURCE_STATE_COPY_DEST
        || state == D3D12_RESOURCE_STATE_RENDER_TARGET && flags.contains(D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET)
        || state.0 & !allowed.0 == 0
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|error| error.into_inner())
}

/// A committed buffer in default memory, in COMMON, charged to `category`.
pub(crate) fn charged_buffer(
    device: &ID3D12Device,
    category: crate::device::charges::Category,
    desc: &D3D12_RESOURCE_DESC,
) -> Result<ID3D12Resource> {
    committed(device, category, D3D12_HEAP_TYPE_DEFAULT, desc, D3D12_RESOURCE_STATE_COMMON, None)
}

fn committed(
    device: &ID3D12Device,
    category: crate::device::charges::Category,
    kind: D3D12_HEAP_TYPE,
    desc: &D3D12_RESOURCE_DESC,
    initial: D3D12_RESOURCE_STATES,
    clear: Option<&D3D12_CLEAR_VALUE>,
) -> Result<ID3D12Resource> {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: kind,
        CreationNodeMask: 1,
        VisibleNodeMask: 1,
        ..Default::default()
    };
    let mut native = None;
    // SAFETY: D3D12 only borrows the input structures during creation.
    if super::allocation::needs_packed_uav_cast(device, desc.Format, desc.Flags) {
        use windows::core::Interface;
        let api: ID3D12Device10 = device.cast().map_err(|_| windows::core::Error::from(E_NOTIMPL))?;
        let layout = super::allocation::initial_barrier_layout(initial)
            .ok_or_else(|| windows::core::Error::from(E_NOTIMPL))?;
        let desc1 = super::allocation::resource_desc1(desc);
        let formats = super::allocation::packed_uav_formats(desc.Format, desc.Flags);
        // SAFETY: `api` and the heap properties, description and formats are live for the call, and `native`
        // is a local `Option` the call fills.
        unsafe {
            api.CreateCommittedResource3::<_, ID3D12Resource>(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc1,
                layout,
                clear.map(core::ptr::from_ref),
                None,
                Some(formats),
                &mut native,
            )?;
        }
    } else {
        // SAFETY: `device` and the heap properties and description are live for the call, and `native` is a
        // local `Option` the call fills.
        unsafe {
            device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                desc,
                initial,
                clear.map(core::ptr::from_ref),
                &mut native,
            )?;
        }
    }
    let native: ID3D12Resource = native.ok_or_else(|| windows::core::Error::from(E_POINTER))?;
    crate::device::charges::committed(device, &native, &heap, category);
    Ok(native)
}

/// A texture's geometry: the size it occupies, the alignment it needs, and the
/// subresources it describes. Views of the same subresources share a Planned.
struct Planned {
    size: u64,
    alignment: u64,
    pitch: Option<u64>,
    plane: Option<Plane>,
    host: D3D12_RESOURCE_DESC,
    mips: Vec<Mip>,
}

struct Mip {
    slice: u32,
    level: u32,
    source: Range<u64>,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    elements: u32,
    element_bytes: u32,
    rows: u32,
    bytes: u64,
}

/// Whether two computed plans describe the same subresources, which is what
/// lets two textures share one native image. The format is deliberately
/// ignored: the views differ in format by definition, and a compatible view
/// of the same subresources is exactly what the sharing is for.
fn same_mips(a: &[Mip], b: &[Mip]) -> bool {
    if a.len() != b.len() { return false; }
    a.iter().zip(b).all(|(x, y)| {
        let footprint = |f: &D3D12_PLACED_SUBRESOURCE_FOOTPRINT| {
            (f.Offset, f.Footprint.Width, f.Footprint.Height, f.Footprint.Depth, f.Footprint.RowPitch)
        };
        x.slice == y.slice
            && x.level == y.level
            && x.source == y.source
            && footprint(&x.footprint) == footprint(&y.footprint)
            && x.elements == y.elements
            && x.element_bytes == y.element_bytes
            && x.rows == y.rows
            && x.bytes == y.bytes
    })
}

#[derive(Clone)]
pub(super) struct CachedRuns {
    pub(super) map: super::heap::backing::RunMap,
    pub(super) not_xmem: bool,
    pub(super) mapping_state: u64,
}

#[derive(Default)]
struct Contents {
    // Each mip's guest bytes as last uploaded or published. `None` until then,
    // so a first upload of zeros is still observed.
    previous: Vec<Option<Digest>>,
    /// Each mip's last publication, empty before the first: the digest of the
    /// rows read back, and the baseline that `previous` was then given.
    published: Vec<Option<(Digest, Digest)>>,
    /// Reading this texture where it lies faulted, so it is read the old way
    /// until a read of every mip succeeds.
    faulted: bool,
    /// Cached host runs valid while XMem's watch or mapping seqlock holds.
    cached: Option<CachedRuns>,
}

/// What orders a texture's uploads against the queues that read it. Kept
/// apart from `Contents`: the publication worker holds a texture's contents
/// for as long as it takes to write the texture back to title memory, a
/// second for a large batch, and every submission looks at the order of every
/// texture it views.
#[derive(Default)]
struct Order {
    uploaded: u64,
    readers: Vec<(ID3D12Fence, u64)>,
}

struct Alias {
    desc: D3D12_RESOURCE_DESC,
    texture: Weak<Texture>,
}

#[derive(Default)]
struct Images {
    map: Mutex<BTreeMap<u64, Vec<Alias>>>,
    generation: AtomicU64,
}

pub(crate) struct Texture {
    pub(super) native: ID3D12Resource,
    residency: residency::Residency,
    pub(super) desc: D3D12_RESOURCE_DESC,
    pub(super) address: u64,
    plane: Option<Plane>,
    size: u64,
    mips: Vec<Mip>,
    addresses: Box<[addresses::Slot]>,
    contents: Mutex<Contents>,
    order: Mutex<Order>,
    images: Weak<Images>,
    /// Why batches since the last readback counted this texture as written,
    /// kept only for `TUXBOX_LOG`.
    sources: AtomicU8,
    /// The profile window in which this texture's backing was last counted.
    profiled: AtomicU64,
    /// XMem's write watch on the mips, made at the first refresh. `None`
    /// inside when XMem has none to give.
    watch: OnceLock<Option<tracking::Watch>>,
    /// The texture must be checked whatever its watch says: the provider wrote
    /// its memory, or its last check did not find every mip as uploaded.
    noted: AtomicBool,
    /// `gpu_writes`' counter when the last check began.
    gpu_seen: AtomicU64,
    /// Lock-free hints that `contents.cached` holds a reusable `RunMap`.
    cached_xmem: AtomicBool,
    cached_not_xmem: AtomicBool,
    cached_not_xmem_state: AtomicU64,
}

impl Drop for Texture {
    fn drop(&mut self) {
        crate::exports::profiling::mapping_released();
        let Some(images) = self.images.upgrade() else {
            return;
        };
        let mut map = lock(&images.map);
        if let Entry::Occupied(mut entry) = map.entry(self.address) {
            let before = entry.get().len();
            entry
                .get_mut()
                .retain(|alias| alias.texture.strong_count() != 0);
            if entry.get().len() != before {
                images.generation.fetch_add(1, Ordering::Release);
            }
            if entry.get().is_empty() {
                entry.remove();
            }
        }
    }
}

// XG's linear NV12 surface contains full-height luma followed by half-height
// interleaved chroma. Both use the same 256-byte-aligned row pitch.
pub(super) fn nv12_pitch(desc: &D3D12_RESOURCE_DESC) -> Option<u64> {
    (desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && desc.Format == windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12
        && desc.Layout.0 == 0x100 && desc.Flags.0 == 0x300000
        && desc.Width > 0 && desc.Width <= 16384 && desc.Width.is_multiple_of(2)
        && desc.Height > 0 && desc.Height <= 16384 && desc.Height.is_multiple_of(2)
        && desc.DepthOrArraySize == 1 && desc.MipLevels == 1
        && desc.SampleDesc.Count == 1 && desc.SampleDesc.Quality == 0)
        .then(|| desc.Width.next_multiple_of(256))
}

/// Xbox layouts whose byte size comes from the XG plane calculator.
pub(super) fn console_layout(layout: i32) -> bool {
    matches!(layout, 0x100..=0x102 | 0x105 | 0x109..=0x10a | 0x111 | 0x112)
}

pub(super) fn color_plane(desc: &D3D12_RESOURCE_DESC) -> Result<Plane> {
    let flags = if (desc.Layout.0 == 0x105 && desc.Flags.0 & !0x300004 == 0)
        || (desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D && desc.Layout.0 == 0x105
            && desc.Flags.0 & !0x300005 == 0 && !matches!(desc.Format.0, 70..=84 | 94..=99))
    {
        0
    } else {
        desc.Flags.0.cast_unsigned()
    };
    let layout = Desc {
            dimension: desc.Dimension.0.cast_unsigned(),
            alignment: desc.Alignment,
            width: desc.Width,
            height: desc.Height,
            slices: desc.DepthOrArraySize,
            mips: desc.MipLevels,
            format: desc.Format.0.cast_unsigned(),
            samples: desc.SampleDesc.Count,
            quality: desc.SampleDesc.Quality,
            layout: desc.Layout.0.cast_unsigned(),
            flags,
        };
    if matches!(layout.layout, 257 | 258) {
        return Plane::compute_microtile(&layout).map_err(|status| HRESULT(status).into());
    }
    if matches!(layout.layout, 265 | 266 | 273 | 274) {
        // 64 KiB display swizzle. Layout 266 is the mip-chain form; 265 is one mip.
        return Plane::compute_sparse_64k(&layout).map_err(|status| HRESULT(status).into());
    }
    if desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE1D && desc.Layout.0 == 0x100
        && desc.Height == 1 && matches!(desc.Alignment, 0 | 256 | 4096 | 65536) {
        let linear = Desc { dimension: 3, alignment: 0, ..layout };
        return Plane::compute(&linear).map_err(|status| HRESULT(status).into());
    }
    if desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D && desc.Layout.0 == 0x100
        && desc.Alignment == 0 && desc.Flags.0 & !0x300004 == 0 && !matches!(desc.Format.0, 70..=84 | 94..=99)
        && desc.Width <= 2048 && desc.Height <= 2048 {
        // Same selection as XGCreateTextureComputer for a linear volume.
        let volume = Desc { dimension: 3, alignment: 0, flags: 0, ..layout };
        return Plane::compute_linear_volume(&volume).map_err(|status| HRESULT(status).into());
    }
    if desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D && desc.Layout.0 == 0x105
        && matches!(desc.Alignment, 0 | 4096) && desc.Width <= 2048 && desc.Height <= 2048 {
        // The XG volume tile calculator takes a 2D base plane and its physical depth.
        let volume = Desc { dimension: 3, alignment: 0, ..layout };
        return Plane::compute_4k_volume(&volume).map_err(|status| HRESULT(status).into());
    }
    Plane::compute(&layout).or_else(|_| Plane::compute_64k_color(&layout)).map_err(|status| HRESULT(status).into())
}

impl Texture {
    /// Guest address of a subresource's texels. On the console Map returns this
    /// memory directly; the uploader publishes CPU writes before GPU reads.
    pub(crate) fn guest_pointer(&self, subresource: u32) -> Option<u64> {
        let mip = self.mips.get(subresource as usize)?;
        self.address.checked_add(mip.source.start)
    }

    pub(crate) fn flags(&self) -> D3D12_RESOURCE_FLAGS {
        self.desc.Flags
    }

    /// Note for the readback log why a recorded command writes this texture.
    pub(crate) fn note_write(&self, source: WriteSource) {
        readback_stats::note(&self.sources, source);
    }

    /// Everything the first texture and the aliased views of it share.
    fn plan(device: &ID3D12Device, desc: &D3D12_RESOURCE_DESC) -> Result<Planned> {
        let pitch = nv12_pitch(desc);
        let plane = if pitch.is_some() { None } else { Some(color_plane(desc)?) };
        let luma_bytes = pitch.unwrap_or_default() * u64::from(desc.Height);
        let volume = desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D;
        let (size, alignment, count) = plane.as_ref().map_or(
            (luma_bytes + luma_bytes / 2, 256, 2),
            |p| (p.size, p.alignment, if volume { p.mip_count() } else { p.mip_count() * p.array_size() }));
        // A simultaneous-access texture implicitly promotes on first use and
        // decays to COMMON after ExecuteCommandLists, including copy-queue uploads.
        let host = D3D12_RESOURCE_DESC {
            Alignment: 0,
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS
                | (desc.Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS)),
            ..*desc
        };
        let mut mips = Vec::with_capacity(count as usize);
        for index in 0..count {
            let (slice, level, element_bytes, source) = if let Some(p) = &plane {
                let slice = index / p.mip_count();
                let level = index % p.mip_count();
                (slice, level, p.element_bytes(), if volume { 0..p.size } else { p.mip_range_in_slice(slice, level).ok_or(E_INVALIDARG)? })
            } else if index == 0 {
                (0, 0, 1, 0..luma_bytes)
            } else {
                (0, 0, 2, luma_bytes..size)
            };
            let footprint_host = super::allocation::needs_packed_uav_cast(device, host.Format, host.Flags)
                .then(|| super::allocation::copy_footprint_desc(&host))
                .flatten();
            let footprint_desc = footprint_host.as_ref().unwrap_or(&host);
            let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
            let (mut rows, mut row_bytes, mut bytes) = (0, 0, 0);
            // SAFETY: the description and the four outputs are locals that outlive the call.
            unsafe {
                device.GetCopyableFootprints(
                    footprint_desc,
                    index,
                    1,
                    0,
                    Some(&mut footprint),
                    Some(&mut rows),
                    Some(&mut row_bytes),
                    Some(&mut bytes),
                );
            }
            let elements = u32::try_from(row_bytes / u64::from(element_bytes))
                .map_err(|_| E_INVALIDARG)?;
            if rows == 0
                || elements == 0
                || !row_bytes.is_multiple_of(u64::from(element_bytes))
                || bytes == u64::MAX
                || !volume && plane.as_ref().is_some_and(|p| p.element_offset(level, u64::from(elements - 1), rows - 1).is_none())
                || pitch.is_some_and(|p| row_bytes > p || p * u64::from(rows) != source.end - source.start)
            {
                return Err(E_NOTIMPL.into());
            }
            mips.push(Mip {
                slice,
                level,
                source,
                element_bytes,
                footprint,
                elements,
                rows,
                bytes,
            });
        }
        Ok(Planned { size, alignment, pitch, plane, host, mips })
    }

    fn new(
        device: &ID3D12Device,
        images: &Arc<Images>,
        address: u64,
        desc: &D3D12_RESOURCE_DESC,
        clear: Option<&D3D12_CLEAR_VALUE>,
    ) -> Result<Arc<Self>> {
        let plan = Self::plan(device, desc)?;
        Self::validate(address, &plan, desc)?;
        crate::diagnostics::watch("placed texture", address, plan.size, || format!(
            "{}x{}x{} format={} layout={:#x} flags={:#x} mips={}", desc.Width, desc.Height,
            desc.DepthOrArraySize, desc.Format.0, desc.Layout.0, desc.Flags.0, desc.MipLevels));
        // Images that need castable formats or two planes keep committed memory.
        let reserved = if plan.pitch.is_none() && !super::allocation::needs_packed_uav_cast(device, plan.host.Format, plan.host.Flags) {
            residency::reserve(device, &plan.host, clear)
        } else {
            None
        };
        let (native, residency) = match reserved {
            Some(reserved) => reserved,
            None => (committed(
                device,
                crate::device::charges::Category::Placement,
                D3D12_HEAP_TYPE_DEFAULT,
                &plan.host,
                D3D12_RESOURCE_STATE_COMMON,
                clear,
            )?, residency::Residency::Committed),
        };
        Ok(Arc::new(Self::filled(
            native, residency, *desc, address, plan.plane, plan.size, plan.mips,
            Arc::downgrade(images),
        )))
    }

    /// A view onto an existing texture that describes the same subresources.
    /// The view keeps its own description, which names its own format, while
    /// the native image, backing and charge stay with the original.
    fn shared(
        images: &Arc<Images>,
        address: u64,
        desc: &D3D12_RESOURCE_DESC,
        plan: Planned,
        existing: &Arc<Self>,
    ) -> Result<Arc<Self>> {
        if plan.size != existing.size || !same_mips(&existing.mips, &plan.mips) {
            return Err(E_INVALIDARG.into());
        }
        Self::validate(address, &plan, desc)?;
        Ok(Arc::new(Self::filled(
            existing.native.clone(),
            existing.residency.clone(),
            *desc,
            address,
            plan.plane,
            plan.size,
            plan.mips,
            Arc::downgrade(images),
        )))
    }

    fn validate(address: u64, plan: &Planned, desc: &D3D12_RESOURCE_DESC) -> Result<()> {
        if address == 0
            || !address.is_multiple_of(plan.alignment)
            || !crate::exports::placement_fits(address, plan.size)
        {
            static RANGE: std::sync::Once = std::sync::Once::new();
            crate::diagnostics::log_once(&RANGE, || format!(
                "placed texture range at {address:#x}: size={:#x} alignment={:#x} fits={} {}x{} format={} layout={:#x}",
                plan.size, plan.alignment, crate::exports::placement_fits(address, plan.size),
                desc.Width, desc.Height, desc.Format.0, desc.Layout.0));
            return Err(E_INVALIDARG.into());
        }
        Ok(())
    }

    fn filled(
        native: ID3D12Resource,
        residency: residency::Residency,
        desc: D3D12_RESOURCE_DESC,
        address: u64,
        plane: Option<Plane>,
        size: u64,
        mips: Vec<Mip>,
        images: std::sync::Weak<Images>,
    ) -> Self {
        let contents = Mutex::new(Contents {
            previous: vec![None; mips.len()],
            ..Default::default()
        });
        Self {
            native,
            residency,
            desc,
            address,
            plane,
            size,
            addresses: mips.iter().map(|_| addresses::Slot::new()).collect(),
            mips,
            contents,
            order: Default::default(),
            images,
            sources: AtomicU8::new(0),
            profiled: AtomicU64::new(0),
            watch: OnceLock::new(),
            noted: AtomicBool::new(true),
            gpu_seen: AtomicU64::new(0),
            cached_xmem: AtomicBool::new(false),
            cached_not_xmem: AtomicBool::new(false),
            cached_not_xmem_state: AtomicU64::new(0),
        }
    }
}

#[derive(Default)]
pub(super) struct Placements {
    pub(super) views: Arc<DescriptorMap<PlacedView>>,
    pub(super) targets: Arc<Views<Texture>>,
    memory: Arc<PlacementMemory>,
}

/// # Safety
///
/// `device` must be the live guest device.
pub(crate) unsafe fn render_target(device: *mut c_void, handle: usize) -> Option<Arc<Texture>> {
    // SAFETY: `device` is the live guest device (`# Safety`), a `Device` proxy.
    let device = unsafe { &*device.cast::<Device>() };
    device.state.placements.targets.get(handle)
}

/// # Safety
///
/// `device` must be the live guest device, and `handles` hold `count` handles, one when `contiguous`.
pub(crate) unsafe fn render_targets(
    device: *mut c_void, count: u32, handles: *const D3D12_CPU_DESCRIPTOR_HANDLE, contiguous: bool,
    output: &mut Vec<Arc<Texture>>,
) -> Result<()> {
    // SAFETY: `device` is the live guest device (`# Safety`), a `Device` proxy.
    let device = unsafe { &*device.cast::<Device>() };
    output.clear();
    let stride = if contiguous && count > 1 {
        // SAFETY: the native device is live; the call only reads a constant.
        (unsafe { device.native.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) }) as usize
    } else { 0 };
    for i in 0..count as usize {
        let handle = if contiguous {
            // SAFETY: with contiguous handles, `handles` holds one (`# Safety`).
            unsafe { (*handles).ptr }.checked_add(i * stride).ok_or(E_INVALIDARG)?
        } else {
            // SAFETY: `handles` holds `count` handles (`# Safety`), and `i < count`.
            unsafe { (*handles.add(i)).ptr }
        };
        if let Some(texture) = device.state.placements.targets.get(handle) {
            output.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
            output.push(texture);
        }
    }
    Ok(())
}

#[derive(Default)]
struct PlacementMemory {
    device: OnceLock<ID3D12Device>,
    // Equal descriptors at the same VA name the same image, including writes
    // made before the title creates a second resource proxy for it.
    images: Arc<Images>,
    ledger: budget::Ledger,
    submissions: Mutex<Option<Submissions>>,
    failed: Arc<AtomicI32>,
}

// The Xbox export is process-wide. Keep only weak references so that a cache
// flush can visit each live device without extending its lifetime.
static FLUSH_DEVICES: Mutex<Vec<Weak<PlacementMemory>>> = Mutex::new(Vec::new());

pub(crate) fn flush_cpu_writes() {
    crate::submit_profile::flush_call();
    // SAFETY: it only flushes the processors' write buffers.
    unsafe { windows::Win32::System::Threading::FlushProcessWriteBuffers() };
    let live: Vec<_> = {
        let mut registry = lock(&FLUSH_DEVICES);
        registry.retain(|device| device.strong_count() != 0);
        registry.iter().filter_map(Weak::upgrade).collect()
    };
    for memory in live {
        if let Err(error) = memory.flush() {
            crate::diagnostics::recording_error(format_args!(
                "placed texture cache flush: {error}"
            ));
        }
    }
}

impl PlacementMemory {
    fn flush(&self) -> Result<()> {
        let arrival = tracking::arrival_of_flush();
        let mut seen = std::collections::HashSet::new();
        let textures: Vec<_> = lock(&self.images.map)
            .values()
            .flatten()
            .filter_map(|alias| alias.texture.upgrade())
            .filter(|texture| seen.insert(texture.native.as_raw().addr()))
            .collect();
        self.flush_textures(textures, arrival)
    }

    fn flush_textures(&self, textures: Vec<Arc<Texture>>, arrival: tracking::Arrival) -> Result<()> {
        let Some(device) = self.device.get() else {
            return Ok(());
        };
        let mut tally = Tally::new();
        let begin = tally.begin();
        let count = textures.len() as u64;
        let result = self.flush_locked(device, textures, arrival, &mut tally);
        tally.add(begin, Step::Flush, count, 0);
        tally.finish();
        result
    }

    fn flush_locked(&self, device: &ID3D12Device, mut textures: Vec<Arc<Texture>>, arrival: tracking::Arrival, tally: &mut Tally) -> Result<()> {
        let mut slot = lock(&self.submissions);
        HRESULT(self.failed.load(Ordering::Acquire)).ok()?;
        let submissions = match slot.as_mut() {
            Some(submissions) => submissions,
            None if textures.is_empty() => return Ok(()),
            None => slot.insert(Submissions {
                transfer: upload::Transfer::new(device)?,
                writes: Vec::new(),
            }),
        };
        // The CPU shadow of any pending GPU write is stale until publication.
        // This includes other layouts that alias the same guest pages.
        // SAFETY: the fence is live; the call only reads its value.
        submissions.writes.retain(|write| unsafe { write.published.GetCompletedValue() } < write.tick);
        if !submissions.writes.is_empty() {
            let unpublished = pending::Overlaps::new(submissions.writes.iter().map(|write| &write.range));
            textures.retain(|texture| unpublished.of(&texture.range()).next().is_none());
        }
        submissions.transfer.back(device, &self.images, &textures)?;
        submissions.transfer.refresh(device, &textures, arrival, tally)
    }
}

impl Placements {
    pub(super) fn finish_cpu_write(&self, texture: &Arc<Texture>) -> Result<()> {
        // The title wrote through the pointer Map gave it. Other layouts over
        // the same memory hear of it too.
        texture.note_written();
        // The note alone has the texture checked: no scan is needed for it.
        self.memory.flush_textures(vec![texture.clone()], tracking::Arrival::Noted)
    }

    fn find_texture(images: &BTreeMap<u64, Vec<Alias>>, address: u64, desc: &D3D12_RESOURCE_DESC) -> Option<Arc<Texture>> {
        images.get(&address)?.iter().filter(|alias| alias.desc == *desc)
            .find_map(|alias| alias.texture.upgrade())
    }

    /// Placed image whose guest range contains `[address, address + bytes)`.
    pub(super) fn covering(&self, address: u64, bytes: u64) -> Option<Arc<Texture>> {
        let end = address.checked_add(bytes)?;
        let images = lock(&self.memory.images.map);
        let (_, aliases) = images.range(..=address).next_back()?;
        aliases.iter().filter_map(|alias| alias.texture.upgrade()).filter(|texture| {
            texture.address <= address && end <= texture.address.saturating_add(texture.size)
        }).min_by_key(|texture| texture.size)
    }

    pub(super) fn texture(
        &self,
        device: &ID3D12Device,
        address: u64,
        desc: &D3D12_RESOURCE_DESC,
        initial: D3D12_RESOURCE_STATES,
        clear: Option<&D3D12_CLEAR_VALUE>,
    ) -> Result<Arc<Texture>> {
        if !supported_state(initial, desc.Flags) {
            return Err(E_NOTIMPL.into());
        }
        if let Some(value) = clear {
            if !desc.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET) {
                return Err(E_INVALIDARG.into());
            }
            if value.Format != desc.Format {
                return Err(E_NOTIMPL.into());
            }
        }
        let mut images = lock(&self.memory.images.map);
        // An optimized clear value is a creation hint. Reopening a placed
        // texture with another hint must preserve its GPU and CPU contents.
        if let Some(texture) = Self::find_texture(&images, address, desc) {
            return Ok(texture);
        }
        // Views of the same subresources at the same address share one native
        // image. The first view owns it; a later one points at it, keeping its
        // own description (which names its own format).
        let plan = Texture::plan(device, desc)?;
        let existing = images.get(&address).and_then(|aliases| {
            aliases
                .iter()
                .filter_map(|alias| alias.texture.upgrade())
                .find(|alias| alias.size == plan.size && same_mips(&alias.mips, &plan.mips))
        });
        if let Some(existing) = existing {
            // A view that shares nothing with the existing image degrades to its
            // own memory rather than failing the title.
            let shared_texture = Texture::shared(&self.memory.images, address, desc, plan, &existing);
            match shared_texture {
                Ok(texture) => {
                    self.memory.device.get_or_init(|| {
                        let mut registry = lock(&FLUSH_DEVICES);
                        registry.retain(|device| device.strong_count() != 0);
                        registry.push(Arc::downgrade(&self.memory));
                        device.clone()
                    });
                    images.entry(address).or_default().push(Alias {
                        desc: *desc,
                        texture: Arc::downgrade(&texture),
                    });
                    return Ok(texture);
                }
                Err(error) => {
                    crate::diagnostics::log(&format!("placed texture view not shared: {error}"));
                }
            }
        }
        let texture = Texture::new(device, &self.memory.images, address, desc, clear)?;
        self.memory.device.get_or_init(|| {
            let mut registry = lock(&FLUSH_DEVICES);
            registry.retain(|device| device.strong_count() != 0);
            registry.push(Arc::downgrade(&self.memory));
            device.clone()
        });
        images.entry(address).or_default().push(Alias {
            desc: *desc,
            texture: Arc::downgrade(&texture),
        });
        self.memory.images.generation.fetch_add(1, Ordering::Release);
        Ok(texture)
    }
}

struct PendingWrite {
    // The readback job owns the image only through native completion. An idle
    // queue need not keep its last frame's GPU allocations alive indefinitely.
    texture: Weak<Texture>,
    range: Range<u64>,
    published: ID3D12Fence,
    /// The writing queue's reader fence, which `published` follows.
    reader: ID3D12Fence,
    tick: u64,
}

struct Submissions {
    transfer: upload::Transfer,
    writes: Vec<PendingWrite>,
}

impl Texture {
    fn range(&self) -> Range<u64> {
        // The entire range was checked during construction.
        self.address..self.address + self.size
    }

    /// A known writer wrote this texture's guest memory. Call it after the
    /// write: every texture over that memory is then checked at its next use,
    /// whatever its write watch saw.
    fn note_written(&self) {
        self.noted.store(true, Ordering::Release);
        tracking::note(self.address, self.size);
    }
}

/// Queue work that sits behind a title fence label wait. Another queue must not
/// be made to wait for it: the label may be written by that other queue, so the
/// two would wait on each other until the title's GPU watchdog fired. The title
/// orders this work itself with its labels and fences.
pub(crate) mod held {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use windows::Win32::Graphics::Direct3D12::ID3D12Fence;
    use windows::core::Interface;

    /// The label waits of one batch that are not yet released.
    pub(crate) type Waits = Arc<AtomicUsize>;

    /// Reader fence, the first value behind the waits, and the waits.
    static HELD: Mutex<Vec<(usize, u64, Waits)>> = Mutex::new(Vec::new());

    pub(super) fn register(reader: &ID3D12Fence, tick: u64, waits: &Waits) {
        HELD.lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((reader.as_raw().addr(), tick, waits.clone()));
    }

    /// Whether `reader` reaching `value` needs a label wait to be released.
    pub(super) fn blocked(reader: &ID3D12Fence, value: u64) -> bool {
        let key = reader.as_raw().addr();
        let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
        held.retain(|(_, _, waits)| waits.load(Ordering::Acquire) != 0);
        let blocked = held.iter().any(|(fence, tick, _)| *fence == key && value >= *tick);
        if blocked {
            static COUNT: AtomicUsize = AtomicUsize::new(0);
            let count = COUNT.fetch_add(1, Ordering::Relaxed) + 1;
            if count <= 8 || count.is_power_of_two() {
                crate::diagnostics::log(&format!(
                    "texture dependency on work behind a label wait left to the title (#{count})"
                ));
            }
        }
        blocked
    }
}

/// Report an aliasing case that is handled by degrading, a bounded number of times.
fn report_alias(what: &str) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static REPORTED: AtomicUsize = AtomicUsize::new(0);
    let count = REPORTED.fetch_add(1, Ordering::Relaxed) + 1;
    if count <= 16 || count.is_power_of_two() {
        crate::diagnostics::log(&format!("placed texture alias handled without failing the queue (#{count}): {what}"));
    }
}

fn overlaps(a: &Range<u64>, b: &Range<u64>) -> bool {
    a.start < b.end && b.start < a.end
}

/// The latest upload any of `textures` waits for.
fn latest_upload(textures: &[Arc<Texture>]) -> u64 {
    textures.iter().map(|texture| lock(&texture.order).uploaded).max().unwrap_or(0)
}

/// Notes that `reader` reads `textures` until it reaches `tick`.
fn note_readers(textures: &[Arc<Texture>], reader: &ID3D12Fence, tick: u64) {
    // A handful of queues read tens of thousands of textures: ask each fence
    // how far it has got once, not once per texture.
    let mut reached: Vec<(ID3D12Fence, u64)> = Vec::new();
    for texture in textures {
        let mut order = lock(&texture.order);
        order.readers.retain(|(fence, value)| {
            if fence.same(reader) {
                return false;
            }
            let completed = match reached.iter().find(|(known, _)| known.same(fence)) {
                Some((_, completed)) => *completed,
                None => {
                    // SAFETY: the fence is live; the call only reads its value.
                    let completed = unsafe { fence.GetCompletedValue() };
                    reached.push((fence.clone(), completed));
                    completed
                }
            };
            completed < *value
        });
        order.readers.push((reader.clone(), tick));
    }
}

/// What a batch of the queue with fence `reader` waits for before it writes
/// `writes`: the other queues' reads of them that are still to finish.
fn other_readers(writes: &[Arc<Texture>], reader: &ID3D12Fence) -> Vec<(ID3D12Fence, u64)> {
    let mut reader_waits = Vec::new();
    for texture in writes {
        for (fence, value) in &lock(&texture.order).readers {
            if !fence.same(reader)
                // SAFETY: the fence is live; the call only reads its value.
                && unsafe { fence.GetCompletedValue() } < *value
                && !held::blocked(fence, *value)
            {
                waits::include(&mut reader_waits, fence, *value);
            }
        }
    }
    reader_waits
}

fn unique(textures: &mut Vec<Arc<Texture>>) {
    textures.sort_unstable_by_key(Arc::as_ptr);
    textures.dedup_by(|a, b| Arc::ptr_eq(a, b));
}

// Descriptor contents may change after command-list Close. Resolve SRVs in the
// shader-visible heaps that actually participated in a draw or dispatch.
// The batch cannot write through `read_heaps`, so a writable view there is a read.
/// # Safety
///
/// `device` must be the live guest device that owns `queue`.
pub(crate) unsafe fn submit(
    device: *mut c_void,
    queue: &ID3D12CommandQueue,
    access: &QueueAccess,
    textures: &mut Vec<Arc<Texture>>,
    writes: &mut Vec<Arc<Texture>>,
    heaps: &[Range<usize>],
    read_heaps: &[Range<usize>],
    bitmaps: &[crate::commands::heap_writes::Use],
    holds: Option<held::Waits>,
    tally: &mut Tally,
    execute: impl FnOnce() -> Result<()>,
) -> Result<()> {
    // SAFETY: `device` is the live guest device (`# Safety`), a `Device` proxy.
    let device = unsafe { &*device.cast::<Device>() };
    let placements = &device.state.placements;
    placements.memory.ledger.report(&device.native, &placements.memory.images);
    let begin = tally.begin();
    let first = writes.len();
    placements.views.gather(heaps, read_heaps, textures, writes);
    for texture in &writes[first..] {
        texture.note_write(WriteSource::HeapView);
    }
    unique(writes);
    textures
        .try_reserve(writes.len())
        .map_err(|_| E_OUTOFMEMORY)?;
    textures.extend(writes.iter().cloned());
    // A batch with label waits is tracked even without textures, since this
    // queue's later work sits behind it.
    if textures.is_empty() && holds.is_none() {
        tally.add(begin, Step::Gather, 0, 0);
        return execute();
    }
    unique(textures);
    // The writable views of heaps whose draws record their image stores in a
    // bitmap: each may be written. A texture this batch writes anyway is read
    // back with the others.
    let mut candidates = Vec::new();
    if !bitmaps.is_empty() {
        let ranges: Vec<Range<usize>> = bitmaps.iter().flat_map(|used| used.heaps.iter().map(|heap| heap.range.clone())).collect();
        placements.views.writable(&ranges, &mut candidates);
        let written: std::collections::HashSet<*const Texture> = writes.iter().map(Arc::as_ptr).collect();
        candidates.retain(|(_, texture)| !written.contains(&Arc::as_ptr(texture)));
    }
    // What this batch may write, for the waits and records a write takes.
    let mut may_write: Vec<Arc<Texture>> = writes.clone();
    may_write.extend(candidates.iter().map(|(_, texture)| texture.clone()));
    unique(&mut may_write);
    let considered = textures.iter().map(|t| t.size).sum();
    tally.add(begin, Step::Gather, textures.len() as u64, considered);
    // Distinct images over the same guest memory cannot be ordered inside one
    // submission. Each is refreshed from guest memory and the writer publishes
    // afterwards, so a pass that really reads data another pass wrote in this
    // same batch sees the earlier contents. Failing the batch would poison the
    // queue and fail the title's Present, which is worse. Stale descriptors
    // left in a participating heap also land here.
    for writer in writes.iter() {
        if textures
            .iter()
            .any(|t| !Arc::ptr_eq(writer, t) && overlaps(&writer.range(), &t.range()))
        {
            report_alias("overlapping placed texture layouts in one GPU write batch");
            break;
        }
    }

    let arrival = tracking::arrival();
    let mut slot = lock(&placements.memory.submissions);
    HRESULT(placements.memory.failed.load(Ordering::Acquire)).ok()?;
    let submission = match slot.as_mut() {
        Some(s) => s,
        None => slot.insert(Submissions {
            transfer: upload::Transfer::new(&device.native)?,
            writes: Vec::new(),
        }),
    };
    let reader = access.reader(&device.native)?;
    let begin = tally.begin();
    submission
        .writes
        // SAFETY: the fence is live; the call only reads its value.
        .retain(|w| unsafe { w.published.GetCompletedValue() } < w.tick);
    let mut refresh = Vec::new();
    refresh
        .try_reserve(textures.len())
        .map_err(|_| E_OUTOFMEMORY)?;
    let mut publication_waits = Vec::new();
    let mut waits_issued = 0;
    let unpublished = pending::Overlaps::new(submission.writes.iter().map(|write| &write.range));
    for texture in textures.iter() {
        let mut pending = false;
        let range = texture.range();
        for write in unpublished.of(&range).map(|index| &submission.writes[index]) {
            if Arc::as_ptr(texture) != write.texture.as_ptr() {
                // Another image wrote this memory and has not published it yet.
                // Refreshing now would read the old guest bytes, and waiting
                // here for the publication can deadlock: that write may sit
                // behind GPU work that waits on a fence this thread signals
                // only after submit returns. Keep the current image for this
                // batch; the next batch refreshes it once the write has landed
                // and left `submission.writes`.
                report_alias("placed texture refresh deferred until an overlapping write is published");
                pending = true;
                continue;
            }
            // CPU bytes still contain the old version. The native image contains
            // the ordered GPU write and can be read directly by the next batch.
            if !held::blocked(&write.reader, write.tick) {
                waits::include(&mut publication_waits, &write.published, write.tick);
            }
            pending = true;
        }
        if !pending {
            refresh.push(texture.clone());
        }
    }

    tally.add(begin, Step::Pending, refresh.len() as u64, refresh.iter().map(|t| t.size).sum());
    let begin = tally.begin();
    for (fence, value) in publication_waits {
        waits_issued += 1;
        // SAFETY: `queue` and the fence are live, and the wait takes a value.
        unsafe { queue.Wait(&fence, value)? };
        crate::commands::queue_trace::waited(queue, "wait for an earlier texture publication", &fence, value);
    }
    tally.add(begin, Step::Waits, 0, 0);
    let transfer = &mut submission.transfer;
    // Every image this batch reads, writes or copies gets its memory first.
    for texture in may_write.iter() {
        texture.residency.need_whole();
    }
    transfer.back(&device.native, &placements.memory.images, textures)?;
    transfer.refresh(&device.native, &refresh, arrival, tally)?;
    let begin = tally.begin();
    let required = latest_upload(textures);
    // SAFETY: the fence is live; the call only reads its value.
    if unsafe { transfer.fence.GetCompletedValue() } < required {
        waits_issued += 1;
        // SAFETY: `queue` and the fence are live, and the wait takes a value.
        unsafe { queue.Wait(&transfer.fence, required)? };
        crate::commands::queue_trace::waited(queue, "wait for texture uploads", &transfer.fence, required);
    }
    for (fence, value) in other_readers(&may_write, reader) {
        waits_issued += 1;
        // SAFETY: `queue` and the fence are live, and the wait takes a value.
        unsafe { queue.Wait(&fence, value)? };
        crate::commands::queue_trace::waited(queue, "wait for another queue's texture reads", &fence, value);
    }
    tally.add(begin, Step::Waits, waits_issued, 0);
    let tick = transfer.tick()?;
    let publication = if may_write.is_empty() {
        None
    } else {
        submission
            .writes
            .try_reserve(may_write.len())
            .map_err(|_| E_OUTOFMEMORY)?;
        let begin = tally.begin();
        let worker = access.worker(&device.native, &placements.memory.failed)?;
        // SAFETY: `queue` is live; `GetDesc` only reads it.
        let kind = unsafe { queue.GetDesc() }.Type;
        let readback = if writes.is_empty() {
            None
        } else {
            Some(writeback::Readback::record(&device.native, kind, writes, &worker.spares)?)
        };
        let deferred = if candidates.is_empty() {
            None
        } else {
            candidates.sort_unstable_by_key(|(handle, _)| *handle);
            Some(heap_writes::Deferred::record(&device.native, kind, bitmaps, candidates, &worker.bitmaps)?)
        };
        tally.add(begin, Step::Readback, writes.len() as u64, writes.iter().map(|t| t.size).sum());
        Some((worker, readback, deferred))
    };
    let check = if narrowed::enabled() && holds.is_none() {
        let doubted = placements.views.doubted(heaps, read_heaps);
        // Textures a heap write bitmap may name are published, not doubted.
        let (chosen, held) = narrowed::choose(doubted, &may_write, &submission.writes);
        if chosen.is_empty() {
            None
        } else {
            let worker = access.worker(&device.native, &placements.memory.failed)?;
            // SAFETY: `queue` is live; `GetDesc` only reads it.
            let kind = unsafe { queue.GetDesc() }.Type;
            Some((writeback::Readback::record_alone(&device.native, kind, &chosen, &worker.spares)?, held, worker))
        }
    } else {
        None
    };
    if let Some(waits) = &holds {
        held::register(reader, tick, waits);
    }
    execute()?;
    if let Some((readback, ..)) = &check {
        // SAFETY: `queue` is live, and the readback list was recorded and closed for it.
        unsafe { queue.ExecuteCommandLists(&[Some(readback.list.clone())]) };
    }
    if let Some((_, readback, deferred)) = &publication {
        // Separate ExecuteCommandLists calls allow simultaneous-access textures
        // to decay to COMMON between the guest batch and this copy.
        if let Some(readback) = readback {
            // SAFETY: `queue` is live, and the readback list was recorded and closed for it.
            unsafe { queue.ExecuteCommandLists(&[Some(readback.list.clone())]) };
        }
        if let Some(deferred) = deferred {
            // SAFETY: `queue` is live, and the deferred list was recorded and closed for it.
            unsafe { queue.ExecuteCommandLists(&[Some(deferred.list.clone())]) };
        }
    }
    // SAFETY: `queue` and `reader` are live, and the call takes a value.
    if let Err(error) = unsafe { queue.Signal(reader, tick) } {
        transfer.failed = Some(error.code());
        // A failed signal supplies no proof that the GPU released the recording.
        // Retry once to retire it, or retain it for the lifetime of a live driver.
        if let Some((readback, ..)) = check {
            // The GPU may still own the recording.
            std::mem::forget(readback);
        }
        if let Some((worker, readback, deferred)) = publication {
            // SAFETY: `queue` and `reader` are live, and the call takes a value.
            if unsafe { queue.Signal(reader, tick) }.is_ok() {
                worker.enqueue(readback, deferred, reader, tick)?;
            // SAFETY: the native device is live; the call only reads its state.
            } else if unsafe { device.native.GetDeviceRemovedReason() }.is_ok() {
                std::mem::forget((readback, deferred));
            }
        }
        return Err(error);
    }
    if let Some((worker, readback, deferred)) = publication {
        if let Err(error) = worker.enqueue(readback, deferred, reader, tick) {
            transfer.failed = Some(error.code());
            return Err(error);
        }
        // A guest fence signaled after this operation must include the CPU
        // publication. The submitting CPU thread remains free to signal fences.
        // The next readback of this queue may copy into the same buffer, which
        // this wait keeps until the worker has published from it.
        // SAFETY: `queue` and the worker's fence are live, and the wait takes a value.
        if let Err(error) = unsafe { queue.Wait(&worker.published, tick) } {
            transfer.failed = Some(error.code());
            return Err(error);
        }
        crate::commands::queue_trace::waited(queue, "wait for this batch's texture publication", &worker.published, tick);
        for texture in may_write.iter() {
            submission.writes.push(PendingWrite {
                texture: Arc::downgrade(texture),
                range: texture.range(),
                published: worker.published.clone(),
                reader: reader.clone(),
                tick,
            });
        }
    }
    if let Some((readback, held, worker)) = check {
        worker.check(readback, held, reader, tick)?;
    }
    let begin = tally.begin();
    note_readers(textures, reader, tick);
    tally.add(begin, Step::Readers, textures.len() as u64, 0);
    Ok(())
}

#[cfg(test)]
#[path = "../tests/device/placement/contents.rs"]
mod tests;
