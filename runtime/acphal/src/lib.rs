//! Rust provider for the Xbox audio processor heap and AcpHal entry points Frosty imports.

use core::{ffi::c_void, mem::size_of, ptr};
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};

const S_OK: i32 = 0;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;
const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;
const MIN_HEAP_SIZE: usize = 0x1000;
const DEFAULT_ALIGNMENT: usize = 16;
const SHAPE_XMA_COUNT_OFFSET: usize = 0x10;
const SHAPE_XMA_ARRAY_OFFSET: usize = 0x38;
const SHAPE_XMA_APU_ARRAY_OFFSET: usize = 0x58;
const SHAPE_XMA_CONTEXT_SIZE: usize = 64;
const HAL_VTABLE_SLOTS: usize = 32;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ApuHeapState {
    pub bytes_free: u32,
    pub bytes_allocated: u32,
    pub bytes_lost: u32,
    pub maximum_block_size_available: u32,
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
        let mut free = BTreeMap::new();
        if size > 0 {
            free.insert(0, size);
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

static APU_HEAP: Mutex<Option<ApuHeap>> = Mutex::new(None);

fn apu_allocate(size: usize, alignment: usize) -> Option<(usize, u32)> {
    let mut heap = APU_HEAP
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    heap.as_mut()?.alloc(size, alignment)
}

fn heap_size_bytes(cached_size_bytes: u32, non_cached_size_bytes: u32) -> usize {
    (cached_size_bytes as usize)
        .saturating_add(non_cached_size_bytes as usize)
        .max(MIN_HEAP_SIZE)
}

/// Create the host-backed memory region used for APU allocations.
#[unsafe(export_name = "ApuCreateHeap")]
pub extern "system" fn apu_create_heap(
    cached_size_bytes: u32,
    non_cached_size_bytes: u32,
) -> i32 {
    let mut heap = APU_HEAP
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if heap.is_some() {
        return S_OK;
    }

    let size = heap_size_bytes(cached_size_bytes, non_cached_size_bytes);
    // SAFETY: A null base requests a fresh region; size and protection are valid Win32 values.
    let base = unsafe { VirtualAlloc(ptr::null(), size, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) }
        as usize;
    if base == 0 {
        return E_OUTOFMEMORY;
    }
    *heap = Some(ApuHeap::with_range(base, size));
    S_OK
}

/// Allocate a block from the APU heap and return its 32-bit heap-relative address.
///
/// # Safety
/// Each non-null output must point to a writable pointer-sized or 32-bit value, respectively.
#[unsafe(export_name = "ApuAlloc")]
pub unsafe extern "system" fn apu_alloc(
    block_out: *mut *mut c_void,
    address_out: *mut u32,
    size: u32,
    alignment: u32,
    _flags: u32,
) -> i32 {
    if block_out.is_null() {
        return E_INVALIDARG;
    }
    let alignment = (alignment as usize).max(DEFAULT_ALIGNMENT);
    if size == 0 || !alignment.is_power_of_two() {
        return E_INVALIDARG;
    }
    let Some((block, address)) = apu_allocate(size as usize, alignment) else {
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
    let heap = APU_HEAP.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let heap = heap.as_ref()?;
    let offset = (block as usize).checked_sub(heap.base)?;
    if !heap.contains_offset(offset, size) {
        return None;
    }
    u32::try_from(offset).ok()
}

#[unsafe(export_name = "ApuIsVirtualAddressValid")]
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

#[unsafe(export_name = "ApuMapVirtualAddress")]
pub extern "system" fn apu_map_virtual_address(block: *const c_void) -> u32 {
    apu_offset(block, 1).unwrap_or(0)
}

#[unsafe(export_name = "ApuMapApuAddress")]
pub extern "system" fn apu_map_apu_address(address: u32) -> *mut c_void {
    let heap = APU_HEAP.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(heap) = heap.as_ref() else { return ptr::null_mut() };
    if !heap.contains_offset(address as usize, 1) {
        return ptr::null_mut();
    }
    (heap.base + address as usize) as *mut c_void
}

/// Read the state fields for the single host-backed APU heap.
///
/// # Safety
/// `state_out`, when non-null, must point to a writable 20-byte `ApuHeapState`.
#[unsafe(export_name = "ApuHeapGetState")]
pub unsafe extern "system" fn apu_heap_get_state(
    state_out: *mut ApuHeapState,
    _flags: u32,
) -> i32 {
    if state_out.is_null() {
        return E_INVALIDARG;
    }
    let heap = APU_HEAP
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let state = match heap.as_ref() {
        Some(heap) => ApuHeapState {
            bytes_free: heap.size.saturating_sub(heap.used).min(u32::MAX as usize) as u32,
            bytes_allocated: heap.used.min(u32::MAX as usize) as u32,
            bytes_lost: 0,
            maximum_block_size_available: heap.max_free_span().min(u32::MAX as usize) as u32,
            allocation_count: heap.allocations.len().min(u32::MAX as usize) as u32,
        },
        None => ApuHeapState::default(),
    };
    // SAFETY: The caller's contract provides a writable 20-byte `ApuHeapState`.
    unsafe { ptr::write_unaligned(state_out, state) };
    S_OK
}

/// Free a previously allocated block back into the APU heap free list.
#[unsafe(export_name = "ApuFree")]
pub extern "system" fn apu_free(block: *mut c_void) -> i32 {
    if block.is_null() {
        return S_OK;
    }
    let mut heap = APU_HEAP
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(heap) = heap.as_mut() else {
        return S_OK;
    };
    if let Some(offset) = (block as usize).checked_sub(heap.base) {
        heap.free_offset(offset);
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
        let mut heap = APU_HEAP
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(heap) = heap.as_mut() else {
            return E_OUTOFMEMORY;
        };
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

/// Release any SHAPE XMA context allocation back into the APU heap.
#[unsafe(export_name = "AcpHalReleaseShapeContexts")]
pub extern "system" fn acp_hal_release_shape_contexts() -> i32 {
    let mut heap = APU_HEAP
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(heap) = heap.as_mut()
        && let Some(offset) = heap.shape_xma_offset.take()
    {
        heap.free_offset(offset);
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
