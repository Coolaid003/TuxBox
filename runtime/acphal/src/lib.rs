//! Rust provider for the Xbox audio processor heap and AcpHal entry points Frosty imports.
// Every unsafe block outside tests says why it is sound (rust-skills `unsafe-safety-comment`).
#![cfg_attr(not(test), deny(clippy::undocumented_unsafe_blocks, clippy::unwrap_used, clippy::cast_possible_truncation, clippy::cast_possible_wrap, clippy::cast_sign_loss, clippy::cast_lossless))]

use core::{ffi::c_void, mem::size_of, ptr};
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
#[cfg(windows)]
use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};

const S_OK: i32 = 0;
const E_INVALIDARG: i32 = 0x8007_0057u32.cast_signed();
const E_NOTIMPL: i32 = 0x8000_4001u32.cast_signed();
const E_OUTOFMEMORY: i32 = 0x8007_000Eu32.cast_signed();
// apu.h: APUERROR(n) is MAKE_HRESULT(SEVERITY_ERROR, FACILITY_APU = 0xACA, n). Compiling
// `static_assert(APU_E_HEAP_ALREADY_ALLOCATED == 0x8ACA0001)` against the 26100 header fixes
// the encoding: the facility sits in bits 16-27, so the value is 0x8ACA0001, not 0x800ACA01.
const APU_E_HEAP_ALREADY_ALLOCATED: i32 = 0x8ACA_0001u32.cast_signed();
const APU_E_HEAP_NOT_ALLOCATED: i32 = 0x8ACA_0002u32.cast_signed();
// apu.h: the two allocation flags, each naming one heap.
const APU_ALLOC_CACHED: u32 = 0x1;
const APU_ALLOC_NONCACHED: u32 = 0x2;
// apu.h: a nonCachedSizeInBytes of 0 asks for the default allocation of ~1MB.
const DEFAULT_NON_CACHED_SIZE: usize = 0x10_0000;
// apu.h: a call before ApuCreateHeap allocates a 64MB cached heap and a ~1MB non-cached one.
const DEFAULT_CACHED_SIZE: u32 = 64 << 20;
const DEFAULT_ALIGNMENT: usize = 16;
const SHAPE_XMA_COUNT_OFFSET: usize = 0x10;
const SHAPE_XMA_ARRAY_OFFSET: usize = 0x38;
const SHAPE_XMA_APU_ARRAY_OFFSET: usize = 0x58;
const SHAPE_XMA_CONTEXT_SIZE: usize = 64;
const HAL_VTABLE_SLOTS: usize = 32;

/// The state `ApuHeapGetState` reports for one heap.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ApuHeapState {
    /// Bytes not allocated.
    pub bytes_free: u32,
    /// Bytes allocated.
    pub bytes_allocated: u32,
    /// Bytes lost to fragmentation; always 0 here.
    pub bytes_lost: u32,
    /// The largest block that can still be allocated.
    pub maximum_block_size_available: u32,
    /// Number of live allocations.
    pub allocation_count: u32,
}

const _: () = assert!(size_of::<ApuHeapState>() == 20);

struct ApuHeap {
    base: usize,
    size: usize,
    used: usize,
    // Offset -> byte size of live allocations; coalescing free spans map offset -> length.
    allocations: BTreeMap<usize, usize>,
    free: BTreeMap<usize, usize>,
    shape_xma_offset: Option<usize>,
}

impl ApuHeap {
    fn with_range(base: usize, size: usize) -> Self {
        Self::with_span(base, 0, size)
    }

    /// A heap whose free space starts at `start` of the shared APU address space.
    fn with_span(base: usize, start: usize, size: usize) -> Self {
        let mut free = BTreeMap::new();
        if size > 0 {
            free.insert(start, size);
        }
        Self {
            base,
            size,
            used: 0,
            allocations: BTreeMap::new(),
            free,
            shape_xma_offset: None,
        }
    }

    fn alloc(&mut self, size: usize, alignment: usize) -> Option<(usize, u32)> {
        if size == 0 || !alignment.is_power_of_two() {
            return None;
        }
        let mut chosen = None;
        for (&span_start, &span_len) in &self.free {
            let abs_start = self.base.checked_add(span_start)?;
            let aligned = abs_start.checked_add(alignment - 1)? & !(alignment - 1);
            let pad = aligned - abs_start;
            let needed = pad.checked_add(size)?;
            if needed <= span_len {
                let offset = aligned - self.base;
                let apu_address = u32::try_from(offset).ok()?;
                chosen = Some((span_start, span_len, offset, pad, apu_address));
                break;
            }
        }
        let (span_start, span_len, offset, pad, apu_address) = chosen?;
        self.free.remove(&span_start);
        if pad > 0 {
            self.free.insert(span_start, pad);
        }
        let tail = span_len - pad - size;
        if tail > 0 {
            self.free.insert(offset + size, tail);
        }
        self.allocations.insert(offset, size);
        self.used += size;
        Some((self.base + offset, apu_address))
    }

    fn free_offset(&mut self, mut offset: usize) -> bool {
        let Some(mut len) = self.allocations.remove(&offset) else {
            return false;
        };
        self.used = self.used.saturating_sub(len);
        if let Some(next_len) = self.free.remove(&(offset + len)) {
            len += next_len;
        }
        if let Some((&prev_start, prev_len)) = self.free.range_mut(..offset).next_back()
            && prev_start + *prev_len == offset
        {
            *prev_len += len;
            offset = prev_start;
            let _ = offset;
        } else {
            self.free.insert(offset, len);
        }
        true
    }

    fn contains_offset(&self, offset: usize, size: usize) -> bool {
        let Some((&start, &alloc_size)) = self.allocations.range(..=offset).next_back() else {
            return false;
        };
        let delta = offset - start;
        delta < alloc_size && size <= alloc_size - delta
    }

    fn max_free_span(&self) -> usize {
        self.free.values().copied().max().unwrap_or(0)
    }
}

static APU_HEAPS: Mutex<Option<ApuHeaps>> = Mutex::new(None);

/// The cached and non-cached heaps apu.h describes, sharing one APU address space.
struct ApuHeaps {
    cached: ApuHeap,
    non_cached: ApuHeap,
}

impl ApuHeaps {
    fn with_base(base: usize, cached_size: usize, non_cached_size: usize) -> Self {
        Self {
            cached: ApuHeap::with_range(base, cached_size),
            // Non-cached addresses follow the cached region in the same space.
            non_cached: ApuHeap::with_span(base, cached_size, non_cached_size),
        }
    }

    fn heap(&self, flags: u32) -> Option<&ApuHeap> {
        match flags {
            APU_ALLOC_CACHED => Some(&self.cached),
            APU_ALLOC_NONCACHED => Some(&self.non_cached),
            _ => None,
        }
    }

    fn heap_mut(&mut self, flags: u32) -> Option<&mut ApuHeap> {
        match flags {
            APU_ALLOC_CACHED => Some(&mut self.cached),
            APU_ALLOC_NONCACHED => Some(&mut self.non_cached),
            _ => None,
        }
    }
}

/// Host memory for the APU heaps.
///
/// The provider only ships for Windows. The Linux target exists for the unit tests, which have
/// no Win32 allocator, so the default heaps cannot be created there.
#[cfg(windows)]
fn host_alloc(size: usize) -> Option<usize> {
    // SAFETY: A null base requests a fresh region; size and protection are valid Win32 values.
    let base = unsafe { VirtualAlloc(ptr::null(), size, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) }
        as usize;
    (base != 0).then_some(base)
}

#[cfg(not(windows))]
fn host_alloc(_size: usize) -> Option<usize> {
    None
}

fn create_apu_heaps(
    heaps: &mut Option<ApuHeaps>,
    cached_size_bytes: u32,
    non_cached_size_bytes: u32,
    allocate: impl FnOnce(usize) -> Option<usize>,
) -> i32 {
    // apu.h: ApuCreateHeap documents E_INVALIDARG for `size == 0`, which is the required cached
    // size; only the non-cached size has a documented default.
    if cached_size_bytes == 0 {
        return E_INVALIDARG;
    }
    // apu.h: only one heap exists for the life of the process.
    if heaps.is_some() {
        return APU_E_HEAP_ALREADY_ALLOCATED;
    }
    let cached_size = cached_size_bytes as usize;
    let non_cached_size = match non_cached_size_bytes {
        0 => DEFAULT_NON_CACHED_SIZE,
        // A title's size is for its own blocks. ProjectScarlett leaves 0x4000 bytes over, and
        // then takes 0x5780 of SHAPE contexts (#554), so it doesn't count them: they get the
        // default heap's room on top.
        size => (size as usize).saturating_add(DEFAULT_NON_CACHED_SIZE),
    };
    let Some(base) = allocate(cached_size.saturating_add(non_cached_size)) else {
        return E_OUTOFMEMORY;
    };
    *heaps = Some(ApuHeaps::with_base(base, cached_size, non_cached_size));
    S_OK
}

/// Allocate the heaps apu.h describes when an APU method runs before ApuCreateHeap.
///
/// apu.h:66-70: "If any ACP HAL (AcpHal.h) or APU methods are called before this method, a
/// cached heap of 64MB, and a non-cached heap of ~1MB will be allocated and subsequent calls to
/// this method will fail with APU_E_HEAP_ALREADY_ALLOCATED." TuxBox allocates them from the
/// methods that use heap memory (ApuAlloc, ApuHeapGetState and AcpHalAllocateShapeContexts).
/// The address queries and ApuFree answer "nothing is allocated" without allocating, which
/// matches what a fresh default heap would answer and leaves a later ApuCreateHeap able to
/// honour the sizes a title asks for.
fn ensure_default_heaps(
    heaps: &mut Option<ApuHeaps>,
    allocate: impl FnOnce(usize) -> Option<usize>,
) -> bool {
    heaps.is_some() || create_apu_heaps(heaps, DEFAULT_CACHED_SIZE, 0, allocate) == S_OK
}

fn allocate_block(
    size: usize,
    alignment: usize,
    flags: u32,
    allocate: impl FnOnce(usize) -> Option<usize>,
) -> Option<(usize, u32)> {
    let mut heaps = APU_HEAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !ensure_default_heaps(&mut heaps, allocate) {
        return None;
    }
    heaps.as_mut()?.heap_mut(flags)?.alloc(size, alignment)
}

/// Create the host-backed memory region shared by the cached and non-cached APU heaps.
#[unsafe(export_name = "ApuCreateHeap")]
pub extern "system" fn apu_create_heap(
    cached_size_bytes: u32,
    non_cached_size_bytes: u32,
) -> i32 {
    let mut heaps = APU_HEAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    create_apu_heaps(
        &mut heaps,
        cached_size_bytes,
        non_cached_size_bytes,
        host_alloc,
    )
}

/// Allocate a block from the heap the flags name and return its 32-bit APU address.
///
/// # Safety
/// Each non-null output must point to a writable pointer-sized or 32-bit value, respectively.
#[unsafe(export_name = "ApuAlloc")]
pub unsafe extern "system" fn apu_alloc(
    block_out: *mut *mut c_void,
    address_out: *mut u32,
    size: u32,
    alignment: u32,
    flags: u32,
) -> i32 {
    if block_out.is_null() || size == 0 {
        return E_INVALIDARG;
    }
    // apu.h: alignment 0, (alignment & 0x3) != 0 or a non-power-of-two is E_INVALIDARG.
    let alignment = alignment as usize;
    if alignment < 4 || !alignment.is_power_of_two() {
        return E_INVALIDARG;
    }
    // apu.h: only APU_ALLOC_CACHED or APU_ALLOC_NONCACHED names a heap.
    if flags != APU_ALLOC_CACHED && flags != APU_ALLOC_NONCACHED {
        return E_INVALIDARG;
    }
    let Some((block, address)) = allocate_block(size as usize, alignment, flags, host_alloc) else {
        return E_OUTOFMEMORY;
    };
    // SAFETY: The caller's output pointers are required writable by this function's contract.
    unsafe {
        ptr::write_unaligned(block_out, block as *mut c_void);
        if !address_out.is_null() {
            ptr::write_unaligned(address_out, address);
        }
    }
    S_OK
}

fn apu_offset(block: *const c_void, size: usize) -> Option<u32> {
    let heaps = APU_HEAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let heaps = heaps.as_ref()?;
    for heap in [&heaps.cached, &heaps.non_cached] {
        let Some(offset) = (block as usize).checked_sub(heap.base) else {
            continue;
        };
        if heap.contains_offset(offset, size) {
            return u32::try_from(offset).ok();
        }
    }
    None
}

/// Whether `block` lies in an APU heap and, for an alignment above 1, whether its APU address is a
/// multiple of `physical_alignment`.
#[unsafe(export_name = "ApuIsVirtualAddressValid")]
#[must_use]
pub extern "system" fn apu_is_virtual_address_valid(
    block: *const c_void,
    physical_alignment: u32,
) -> bool {
    let Some(apu_addr) = apu_offset(block, 1) else {
        return false;
    };
    if physical_alignment <= 1 {
        return true;
    }
    physical_alignment.is_power_of_two() && (apu_addr & (physical_alignment - 1)) == 0
}

/// The APU address of `block`, or 0 when it is not in an APU heap.
#[unsafe(export_name = "ApuMapVirtualAddress")]
#[must_use]
pub extern "system" fn apu_map_virtual_address(block: *const c_void) -> u32 {
    apu_offset(block, 1).unwrap_or(0)
}

/// The CPU address of APU address `address`, or null when no heap holds it.
#[unsafe(export_name = "ApuMapApuAddress")]
pub extern "system" fn apu_map_apu_address(address: u32) -> *mut c_void {
    let heaps = APU_HEAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(heaps) = heaps.as_ref() else {
        return ptr::null_mut();
    };
    for heap in [&heaps.cached, &heaps.non_cached] {
        if heap.contains_offset(address as usize, 1) {
            return (heap.base + address as usize) as *mut c_void;
        }
    }
    ptr::null_mut()
}

/// Read the state fields of the heap the flag names.
fn heap_state(
    heaps: &mut Option<ApuHeaps>,
    flags: u32,
    allocate: impl FnOnce(usize) -> Option<usize>,
) -> Result<ApuHeapState, i32> {
    // apu.h: flags must name the cached or non-cached heap.
    if flags != APU_ALLOC_CACHED && flags != APU_ALLOC_NONCACHED {
        return Err(E_INVALIDARG);
    }
    // apu.h: a call before ApuCreateHeap allocates the default heaps. Its list of results for
    // this query has no E_OUTOFMEMORY, so a default heap that cannot be allocated is reported
    // as a heap that has not been allocated.
    if !ensure_default_heaps(heaps, allocate) {
        return Err(APU_E_HEAP_NOT_ALLOCATED);
    }
    match heaps.as_ref().and_then(|heaps| heaps.heap(flags)) {
        Some(heap) => Ok(ApuHeapState {
            bytes_free: u32::try_from(heap.size.saturating_sub(heap.used)).unwrap_or(u32::MAX),
            bytes_allocated: u32::try_from(heap.used).unwrap_or(u32::MAX),
            bytes_lost: 0,
            maximum_block_size_available: u32::try_from(heap.max_free_span()).unwrap_or(u32::MAX),
            allocation_count: u32::try_from(heap.allocations.len()).unwrap_or(u32::MAX),
        }),
        None => Err(APU_E_HEAP_NOT_ALLOCATED),
    }
}

/// # Safety
/// `state_out`, when non-null, must point to a writable 20-byte `ApuHeapState`.
#[unsafe(export_name = "ApuHeapGetState")]
pub unsafe extern "system" fn apu_heap_get_state(
    state_out: *mut ApuHeapState,
    flags: u32,
) -> i32 {
    if state_out.is_null() {
        return E_INVALIDARG;
    }
    let mut heaps = APU_HEAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let state = match heap_state(&mut heaps, flags, host_alloc) {
        Ok(state) => state,
        Err(status) => return status,
    };
    // SAFETY: The caller's contract provides a writable 20-byte `ApuHeapState`.
    unsafe { ptr::write_unaligned(state_out, state) };
    S_OK
}

/// Free a previously allocated block back into the free list of its heap.
#[unsafe(export_name = "ApuFree")]
pub extern "system" fn apu_free(block: *mut c_void) -> i32 {
    if block.is_null() {
        return S_OK;
    }
    let mut heaps = APU_HEAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(heaps) = heaps.as_mut() else {
        return S_OK;
    };
    for heap in [&mut heaps.cached, &mut heaps.non_cached] {
        if let Some(offset) = (block as usize).checked_sub(heap.base)
            && heap.free_offset(offset)
        {
            break;
        }
    }
    S_OK
}

/// Allocate the XMA context array Frosty requests in its SHAPE context record.
///
/// # Safety
/// `contexts` must point to at least `0x60` readable and writable bytes.
#[unsafe(export_name = "AcpHalAllocateShapeContexts")]
pub unsafe extern "system" fn acp_hal_allocate_shape_contexts(contexts: *mut u8) -> i32 {
    if contexts.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: The caller promises a readable 0x60-byte SHAPE context record.
    let counts = unsafe {
        [0x00, 0x04, 0x08, 0x0c, SHAPE_XMA_COUNT_OFFSET, 0x14]
            .map(|offset| ptr::read_unaligned(contexts.add(offset).cast::<u32>()))
    };
    let [source, equalizer, filter_volume, dma, xma, pcm] = counts;
    if source != 0 || equalizer != 0 || filter_volume != 0 || dma != 0 || pcm != 0 {
        return E_NOTIMPL;
    }
    if xma == 0 {
        // SAFETY: The caller promises a writable 0x60-byte SHAPE context record.
        unsafe {
            ptr::write_unaligned(
                contexts.add(SHAPE_XMA_ARRAY_OFFSET).cast::<*mut c_void>(),
                ptr::null_mut(),
            );
            ptr::write_unaligned(contexts.add(SHAPE_XMA_APU_ARRAY_OFFSET).cast::<u32>(), 0);
        }
        return S_OK;
    }

    let Some(bytes) = (xma as usize).checked_mul(SHAPE_XMA_CONTEXT_SIZE) else {
        return E_OUTOFMEMORY;
    };
    let (array, apu_address) = {
        let mut heaps = APU_HEAPS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // acphal.h: the context arrays come from the non-cached heap, whose default size is
        // large enough for the maximum number of each context type.
        if !ensure_default_heaps(&mut heaps, host_alloc) {
            return E_OUTOFMEMORY;
        }
        let Some(heaps) = heaps.as_mut() else {
            return E_OUTOFMEMORY;
        };
        // apu.h: SHAPE contexts and notifications live in the non-cached heap.
        let heap = &mut heaps.non_cached;
        if let Some(prev) = heap.shape_xma_offset.take() {
            heap.free_offset(prev);
        }
        let Some(allocated) = heap.alloc(bytes, DEFAULT_ALIGNMENT) else {
            return E_OUTOFMEMORY;
        };
        heap.shape_xma_offset = Some(allocated.1 as usize);
        allocated
    };
    // SAFETY: The caller promises the context record is writable; `array` is in the live APU heap.
    unsafe {
        ptr::write_unaligned(
            contexts.add(SHAPE_XMA_ARRAY_OFFSET).cast::<*mut c_void>(),
            array as *mut c_void,
        );
        ptr::write_unaligned(
            contexts.add(SHAPE_XMA_APU_ARRAY_OFFSET).cast::<u32>(),
            apu_address,
        );
    }
    S_OK
}

type HalMethod = unsafe extern "system" fn(*mut c_void, usize, usize, usize) -> i32;

/// # Safety
///
/// Only a HAL vtable calls this, through a slot whose arguments it ignores.
unsafe extern "system" fn inert_hal_method(
    _this: *mut c_void,
    _first: usize,
    _second: usize,
    _third: usize,
) -> i32 {
    S_OK
}

#[repr(C)]
struct HalObject {
    vtable: *const HalMethod,
}

static HAL_VTABLE: [HalMethod; HAL_VTABLE_SLOTS] = [inert_hal_method; HAL_VTABLE_SLOTS];
static HAL_OBJECT: OnceLock<usize> = OnceLock::new();

/// Return a process-lifetime inert IAcpHal object; SHAPE DSP is not implemented.
///
/// # Safety
/// `object_out` must point to a writable pointer-sized output.
#[unsafe(export_name = "AcpHalCreate")]
pub unsafe extern "system" fn acp_hal_create(object_out: *mut *mut c_void) -> i32 {
    if object_out.is_null() {
        return E_INVALIDARG;
    }
    let object = *HAL_OBJECT.get_or_init(|| {
        let object = Box::new(HalObject {
            vtable: HAL_VTABLE.as_ptr(),
        });
        Box::leak(object) as *mut HalObject as usize
    });
    // SAFETY: The caller's contract provides a writable pointer-sized output.
    unsafe { ptr::write_unaligned(object_out, object as *mut c_void) };
    S_OK
}

/// Release any SHAPE XMA context allocation back into the non-cached APU heap.
#[unsafe(export_name = "AcpHalReleaseShapeContexts")]
pub extern "system" fn acp_hal_release_shape_contexts() -> i32 {
    let mut heaps = APU_HEAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(heaps) = heaps.as_mut() {
        let heap = &mut heaps.non_cached;
        if let Some(offset) = heap.shape_xma_offset.take() {
            heap.free_offset(offset);
        }
    }
    S_OK
}

const _: () = assert!(
    SHAPE_XMA_ARRAY_OFFSET + size_of::<*mut c_void>() == 0x40
        && SHAPE_XMA_APU_ARRAY_OFFSET + size_of::<u32>() == 0x5c
);

#[cfg(test)]
#[path = "tests/lib.rs"]
mod tests;
