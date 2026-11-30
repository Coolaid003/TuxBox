//! CPU virtual memory requests observed in Frosty's binned allocator.
use core::{ffi::c_void, ptr};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, HANDLE};
use windows_sys::Win32::System::Diagnostics::Debug::OutputDebugStringA;
use windows_sys::Win32::System::Memory::{
    GetWriteWatch, MEM_COMMIT, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_GUARD, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE, VirtualAlloc,
};

use windows_sys::Win32::System::SystemServices::{MEM_TOP_DOWN, MEM_WRITE_WATCH};

// Guest graphics placements have the same host protection as ordinary heaps.
// The extent is kept so the title ledger can release exactly what it charged.
static PLACEMENTS: LazyLock<Mutex<HashMap<usize, usize>>> = LazyLock::new(Default::default);

pub(super) fn allocate_placement(bytes: usize, alignment: usize) -> *mut c_void {
    let mut bases = PLACEMENTS.lock().unwrap_or_else(|e| e.into_inner());
    if bases.try_reserve(1).is_err() {
        crate::set_last_error(windows_sys::Win32::Foundation::ERROR_NOT_ENOUGH_MEMORY);
        return ptr::null_mut();
    }
    use windows_sys::Win32::System::Memory::{
        MEM_ADDRESS_REQUIREMENTS, MEM_EXTENDED_PARAMETER, MEM_EXTENDED_PARAMETER_0, MEM_EXTENDED_PARAMETER_1,
        MemExtendedParameterAddressRequirements, VirtualAlloc2,
    };
    let Some(extent) = bytes.checked_next_multiple_of(alignment) else {
        crate::set_last_error(windows_sys::Win32::Foundation::ERROR_NOT_ENOUGH_MEMORY);
        return ptr::null_mut();
    };
    let mut requirements = MEM_ADDRESS_REQUIREMENTS { Alignment: alignment, ..Default::default() };
    let mut param = MEM_EXTENDED_PARAMETER {
        Anonymous1: MEM_EXTENDED_PARAMETER_0 { _bitfield: MemExtendedParameterAddressRequirements as u64 },
        Anonymous2: MEM_EXTENDED_PARAMETER_1 { Pointer: (&raw mut requirements).cast() },
    };
    // SAFETY: a new allocation at an address the OS picks; `param` points to `requirements`, locals that
    // outlive the call.
    let base = unsafe {
        VirtualAlloc2(
            windows_sys::Win32::System::Threading::GetCurrentProcess(),
            ptr::null(),
            extent,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
            &raw mut param,
            1,
        )
    };
    if !base.is_null() {
        bases.insert(base.addr(), extent);
        super::title_memory::charge(extent);
        super::title_memory::charge_optimal(extent);
    }
    base
}

/// # Safety
///
/// `base` must be a placement from `allocate_placement` that the title no longer uses.
pub(super) unsafe fn free_placement(base: *mut c_void) {
    use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
    let mut bases = PLACEMENTS.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: `base` is a placement `allocate_placement` made (`# Safety`), title memory the title is done
    // with (the memory contract).
    if unsafe { VirtualFree(base, 0, MEM_RELEASE) } != 0
        && let Some(extent) = bases.remove(&base.addr())
    {
        super::title_memory::release(extent);
        super::title_memory::release_optimal(extent);
    }
}

// Direct CPU allocations own their tag until XMemFreeDefault releases them.
#[derive(Clone, Copy)]
struct DirectAllocation {
    extent: usize,
    tag: u64,
    optimal: bool,
}
static DIRECT: LazyLock<Mutex<HashMap<usize, DirectAllocation>>> = LazyLock::new(Default::default);

fn direct_tag() -> u64 {
    if !super::options::TAG_DIRECT.load(std::sync::atomic::Ordering::Acquire) {
        return 0;
    }
    // The query record contains the packed six-bit character values
    // followed by the decoded four bytes in display order.
    let fourcc = 0x586d5641;
    (super::make_tag(fourcc) >> 40) | (u64::from(fourcc.swap_bytes()) << 32)
}

fn remember_direct(
    allocations: &mut HashMap<usize, DirectAllocation>,
    base: *mut c_void,
    extent: usize,
    optimal: bool,
) {
    if !base.is_null() {
        allocations.insert(base.addr(), DirectAllocation { extent, tag: direct_tag(), optimal });
        super::title_memory::charge(extent);
        if optimal {
            super::title_memory::charge_optimal(extent);
        }
    }
}

pub(super) fn allocate_direct(bytes: usize) -> *mut c_void {
    allocate_direct_class(bytes, false)
}

fn allocate_direct_class(bytes: usize, optimal: bool) -> *mut c_void {
    let Some(extent) = bytes.checked_next_multiple_of(4096) else {
        crate::set_last_error(windows_sys::Win32::Foundation::ERROR_NOT_ENOUGH_MEMORY);
        return ptr::null_mut();
    };
    let mut allocations = DIRECT.lock().unwrap_or_else(|e| e.into_inner());
    if allocations.try_reserve(1).is_err() {
        crate::set_last_error(windows_sys::Win32::Foundation::ERROR_NOT_ENOUGH_MEMORY);
        return ptr::null_mut();
    }
    // SAFETY: a new allocation at an address the OS picks.
    let base = unsafe { VirtualAlloc(ptr::null(), extent, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
    remember_direct(&mut allocations, base, extent, optimal);
    base
}

/// Commit ordinary host pages for a graphics or physical `XMemAllocDefault`.
/// Graphics requests use at least 64 KiB pages. A 128 KiB alignment request
/// uses a 2 MiB alignment. `below_4gb` keeps the block under the 4 GiB line.
pub(super) fn allocate_device_pages(bytes: usize, attributes: u64) -> *mut c_void {
    let kind = ((attributes >> 29) & 15) as u32;
    let page_code = ((attributes >> 14) & 3) as u32;
    let align_code = ((attributes >> 24) & 31) as u32;
    let below_4gb = attributes & (1 << 33) != 0;
    let graphics = matches!(kind, 1..=6 | 10..=12);
    let physical = matches!(kind, 7..=9);
    if (!graphics && !physical) || page_code > 2 {
        crate::set_last_error(ERROR_INVALID_PARAMETER);
        return ptr::null_mut();
    }
    let mut page = match page_code {
        2 => 2 << 20,
        1 => 64 << 10,
        _ => 4 << 10,
    };
    if graphics && page < (64 << 10) || physical && page_code != 2 {
        page = 64 << 10;
    }
    let mut alignment = if align_code == 0 { page } else { 1usize << align_code.min(31) };
    if align_code == 0x11 {
        alignment = 2 << 20;
    }
    alignment = alignment.max(page).max(0x10000);
    let Some(extent) = bytes.checked_next_multiple_of(alignment) else {
        crate::set_last_error(windows_sys::Win32::Foundation::ERROR_NOT_ENOUGH_MEMORY);
        return ptr::null_mut();
    };
    if !below_4gb && alignment <= 0x10000 {
        return allocate_direct_class(extent, true);
    }
    use windows_sys::Win32::System::Memory::{
        MEM_ADDRESS_REQUIREMENTS, MEM_EXTENDED_PARAMETER, MEM_EXTENDED_PARAMETER_0, MEM_EXTENDED_PARAMETER_1,
        MemExtendedParameterAddressRequirements, VirtualAlloc2,
    };
    let mut allocations = DIRECT.lock().unwrap_or_else(|e| e.into_inner());
    if allocations.try_reserve(1).is_err() {
        crate::set_last_error(windows_sys::Win32::Foundation::ERROR_NOT_ENOUGH_MEMORY);
        return ptr::null_mut();
    }
    let mut requirements = MEM_ADDRESS_REQUIREMENTS {
        Alignment: alignment,
        HighestEndingAddress: if below_4gb { 0xFFFF_FFFF as *mut c_void } else { ptr::null_mut() },
        ..Default::default()
    };
    let mut param = MEM_EXTENDED_PARAMETER {
        Anonymous1: MEM_EXTENDED_PARAMETER_0 { _bitfield: MemExtendedParameterAddressRequirements as u64 },
        Anonymous2: MEM_EXTENDED_PARAMETER_1 { Pointer: (&raw mut requirements).cast() },
    };
    // SAFETY: a new allocation at an address the OS picks; `param` points to `requirements`, locals that
    // outlive the call.
    let base = unsafe {
        VirtualAlloc2(
            windows_sys::Win32::System::Threading::GetCurrentProcess(),
            ptr::null(),
            extent,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
            &raw mut param,
            1,
        )
    };
    remember_direct(&mut allocations, base, extent, true);
    base
}

pub(super) fn release_direct(base: *mut c_void) -> bool {
    use windows_sys::Win32::System::Memory::{MEM_RELEASE, VirtualFree};
    let mut allocations = DIRECT.lock().unwrap_or_else(|e| e.into_inner());
    let Some(allocation) = allocations.get(&base.addr()).copied() else {
        return false;
    };
    // SAFETY: `base` is a live direct allocation (found in `DIRECT` above), title memory the title is done
    // with (the memory contract).
    if unsafe { VirtualFree(base, 0, MEM_RELEASE) } != 0 {
        allocations.remove(&base.addr());
        super::title_memory::release(allocation.extent);
        if allocation.optimal {
            super::title_memory::release_optimal(allocation.extent);
        }
    }
    true
}

/// Scarlett returns the desktop address fields followed by partition flags and an allocation tag.
#[repr(C)]
pub struct VirtualInfo {
    pub(super) memory: MEMORY_BASIC_INFORMATION,
    console_flags: u64,
    console_tag: u64,
}

#[repr(C)]
pub struct XmemOption {
    id: u32,
    reserved: u32,
    value: u64,
}

#[derive(Default)]
struct WatchState {
    suspension_requested: bool,
    suspended: bool,
}

static WATCH_STATE: Mutex<WatchState> = Mutex::new(WatchState { suspension_requested: false, suspended: false });

/// Set the process-wide allocation policy selected by the low DWORD payload.
///
/// # Safety
/// `option` must be null or point to at least its 4-byte id, and a recognized
/// option to 12 readable bytes.
#[unsafe(export_name = "XMemSetOption")]
pub unsafe extern "system" fn set_option(option: *const XmemOption) {
    use std::sync::atomic::Ordering::Release;
    if option.is_null() {
        crate::set_last_error(ERROR_INVALID_PARAMETER);
        return;
    }
    // SAFETY: `option` is non-null (checked above), and every option starts with its 4-byte id (`# Safety`).
    let id = unsafe { option.cast::<u32>().read_unaligned() };
    if !matches!(id, 1..=4 | 0x10000 | 0x10001) {
        return;
    }
    // SAFETY: a recognized option (checked above) has 12 readable bytes (`# Safety`).
    let value = unsafe { option.cast::<u8>().add(8).cast::<u32>().read_unaligned() };
    match id {
        1 => super::options::VERIFY.store(value != 0, Release),
        2 => super::options::TAG_DIRECT.store(value != 0, Release),
        3 => super::options::realloc_notifications(value),
        4 => super::options::set_page_policy(value != 0),
        0x10000 => {
            let mut state = WATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
            state.suspension_requested = value != 0;
            if state.suspension_requested {
                state.suspended = true;
            }
        }
        0x10001 => super::options::AUTO_WATCH.store(value != 0, Release),
        _ => unreachable!(),
    }
}

/// Resume write-watch queries after the suspension option is cleared.
#[unsafe(export_name = "XMemResumeWriteWatch")]
pub extern "system" fn resume_write_watch() -> i32 {
    let mut state = WATCH_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if state.suspension_requested {
        return 0;
    }
    state.suspended = false;
    1
}

/// Query dirty pages for a desktop write-watch allocation.
///
/// # Safety
/// The base must identify a write-watch reservation in this process. Output
/// pointers and their capacity must satisfy the Windows GetWriteWatch ABI.
#[unsafe(export_name = "XMemGetWriteWatch")]
pub unsafe extern "system" fn get_write_watch(
    flags: u32,
    base: *const c_void,
    bytes: usize,
    addresses: *mut *mut c_void,
    count: *mut usize,
    granularity: *mut u32,
) -> u32 {
    if WATCH_STATE.lock().unwrap_or_else(|e| e.into_inner()).suspended {
        // The console returns ERROR_CANTOPEN (1003) without modifying outputs.
        return 1003;
    }
    // A watch XMem keeps for the D3D12 provider is not the title's to read.
    if super::physical_pages::tracking::provider_watched(base.addr()) {
        return windows_sys::Win32::Foundation::ERROR_INVALID_PARAMETER;
    }
    // The console forwards all six arguments to the host when not suspended.
    // SAFETY: the arguments meet GetWriteWatch's contract (`# Safety`), and a watch XMem keeps for itself was
    // refused above.
    unsafe { GetWriteWatch(flags, base, bytes, addresses, count, granularity) }
}

/// Clear write-watch records for a region. A suspended watch returns
/// `ERROR_CANTOPEN` (1003) and does not call the host.
///
/// # Safety
/// `base` and `bytes` must describe a write-watch allocation the caller owns,
/// the same contract as the host reset.
#[unsafe(export_name = "XMemResetWriteWatch")]
pub unsafe extern "system" fn reset_write_watch(base: *const c_void, bytes: usize) -> u32 {
    if WATCH_STATE.lock().unwrap_or_else(|e| e.into_inner()).suspended {
        return 1003;
    }
    if super::physical_pages::tracking::provider_watched(base.addr()) {
        return windows_sys::Win32::Foundation::ERROR_INVALID_PARAMETER;
    }
    // SAFETY: `base` and `bytes` describe the title's own write-watch allocation (`# Safety`); XMem's own
    // watches were refused above.
    unsafe { windows_sys::Win32::System::Memory::ResetWriteWatch(base, bytes) }
}

/// Query ordinary CPU image and private mappings whose backing is distinguishable
/// from a translated graphics reservation.
///
/// # Safety
/// `information` must be null or point to 64 writable bytes, aligned for
/// `VirtualInfo` as a C caller's record is.
#[unsafe(export_name = "XMemVirtualQuery")]
pub unsafe extern "system" fn virtual_query(
    process: HANDLE,
    address: *const c_void,
    information: *mut VirtualInfo,
) -> i32 {
    use windows_sys::Win32::System::Memory::{MEM_FREE, MEM_IMAGE, MEM_PRIVATE, VirtualQueryEx};
    if information.is_null() {
        crate::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let mut area = MEMORY_BASIC_INFORMATION::default();
    // SAFETY: VirtualQueryEx only reads the process's address space map; `area` is a local of the size
    // passed.
    if unsafe { VirtualQueryEx(process, address, &mut area, size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 {
        return 0;
    }
    // Both graphics placement and physical-page apertures are represented as
    // private allocations on this host. Their Xbox flags cannot be inferred
    // from the CPU protection of the individual queried page.
    use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetProcessId};
    // SAFETY: both only read process identity; an invalid handle makes `GetProcessId` return 0.
    let current = unsafe { GetProcessId(process) == GetCurrentProcessId() };
    let ordinary_protect = matches!(
        area.AllocationProtect & !PAGE_GUARD,
        PAGE_READONLY | PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE
    );
    let writable_private = current
        && area.Type == MEM_PRIVATE
        && area.AllocationProtect == PAGE_READWRITE
        && !PLACEMENTS.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&area.AllocationBase.addr())
        && !super::pools::is_arena(area.AllocationBase.addr());
    let cpu_private = area.Type == MEM_PRIVATE && (ordinary_protect || writable_private);
    let free = area.State == MEM_FREE && area.Protect == PAGE_NOACCESS;
    if !(free || area.Type == MEM_IMAGE || cpu_private) {
        crate::set_last_error(ERROR_NOT_SUPPORTED);
        return 0;
    }
    let Some(title_id) = super::partitions::title_partition_id() else { return 0 };
    let direct = if current && area.Type == MEM_PRIVATE {
        DIRECT.lock().unwrap_or_else(|e| e.into_inner()).get(&area.AllocationBase.addr()).copied()
    } else {
        None
    };
    let mut state = area.State;
    if writable_private {
        // A read-only query of the host watch list distinguishes MEM_WRITE_WATCH
        // from an ordinary PAGE_READWRITE allocation. Do not reset the list.
        let mut address = ptr::null_mut();
        let mut count = 1;
        let mut granularity = 0;
        let previous = crate::last_error();
        // SAFETY: the outputs are locals with room for the one address `count` allows; a region without a
        // watch makes the call fail, which is the answer sought.
        if unsafe { GetWriteWatch(0, area.BaseAddress, 4096, &mut address, &mut count, &mut granularity) } == 0 {
            state |= 1 << 21;
        }
        crate::set_last_error(previous);
    }
    // The guest ABI clears the partition-id slot and all padding. Build the
    // record in place so a Rust struct copy cannot leave padding unspecified.
    // SAFETY: `information` is non-null (checked above), aligned and writable for the whole record (`#
    // Safety`).
    unsafe {
        information.cast::<u8>().write_bytes(0, size_of::<VirtualInfo>());
        let out = &mut (*information).memory;
        out.BaseAddress = area.BaseAddress;
        out.AllocationBase = area.AllocationBase;
        out.AllocationProtect = area.AllocationProtect;
        out.RegionSize = direct.filter(|a| a.tag != 0).map_or(area.RegionSize, |a| a.extent);
        out.State = state;
        out.Protect = area.Protect;
        out.Type = area.Type;
        (*information).console_flags = u64::from(area.PartitionId == title_id);
        (*information).console_tag = direct.map_or(0, |a| a.tag);
    }
    1
}

/// Reserve or commit CPU memory for the binned allocator and physical-page apertures.
///
/// # Safety
/// A nonnull address must identify a range the caller is entitled to reserve or
/// commit in this process. The caller owns successful reservations and releases
/// them through VirtualFree.
#[unsafe(export_name = "XMemVirtualAlloc")]
pub unsafe extern "system" fn virtual_alloc(
    address: *mut c_void,
    bytes: usize,
    allocation_type: u32,
    profile: u64,
    protect: u32,
) -> *mut c_void {
    let mut provider_watch = false;
    // SAFETY: this export's `# Safety` is `virtual_alloc_inner`'s.
    let result = unsafe { virtual_alloc_inner(address, bytes, allocation_type, profile, protect, &mut provider_watch) };
    // A commit inside an existing reservation leaves the records alone.
    if !result.is_null() && allocation_type & MEM_RESERVE != 0 {
        super::physical_pages::tracking::allocated(result.addr(), bytes, provider_watch);
    }
    super::diagnostics::watch("XMemVirtualAlloc", result as usize, bytes, || {
        format!("requested={address:p} type={allocation_type:#x} profile={profile:#x} protect={protect:#x}")
    });
    result
}

/// # Safety
///
/// As `XMemVirtualAlloc`: a non-null `address` must be a range the title may reserve or commit in this
/// process.
unsafe fn virtual_alloc_inner(
    address: *mut c_void,
    bytes: usize,
    allocation_type: u32,
    profile: u64,
    protect: u32,
    provider_watch: &mut bool,
) -> *mut c_void {
    // GTA's startup heap requests a single committed read/write range with
    // console page and cache attributes. Back its CPU accesses with ordinary
    // host pages so the original base can also be released with VirtualFree.
    if matches!(
        (profile, allocation_type, protect),
        (0x183 | 0x383, 0x2000_3000, 0x22004)
            | (0x283, 0x2000_3000, 0x2004 | 0x2404)
            | (0x181, 0x2040_3000, PAGE_READWRITE)
            | (7, 0x2040_3000, 0x30004)
    ) {
        // The D3D12 provider reads textures the title places here. A write
        // watch of XMem's own lets it skip the ones the title has not written.
        let watch = super::physical_pages::tracking::plain_watch_flag();
        // SAFETY: reserving fails on any range already in use, so this cannot touch existing memory; a
        // non-null `address` is the title's to reserve (`# Safety`).
        let mut base = unsafe { VirtualAlloc(address, bytes, MEM_RESERVE | MEM_COMMIT | watch, PAGE_READWRITE) };
        if base.is_null() && watch != 0 {
            let error = crate::last_error();
            // SAFETY: reserving fails on any range already in use, so this cannot touch existing memory; a
            // non-null `address` is the title's to reserve (`# Safety`).
            base = unsafe { VirtualAlloc(address, bytes, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
            if base.is_null() {
                crate::set_last_error(error);
            } else {
                super::physical_pages::tracking::plain_watch_refused();
            }
        } else if !base.is_null() && watch != 0 {
            *provider_watch = true;
        }
        return base;
    }
    if (profile, allocation_type, protect) == (0x283, 0x2040_1000, 0x42404) {
        // SAFETY: a commit inside the title's reservation (`# Safety`) only makes its pages usable (the
        // memory contract).
        return unsafe { VirtualAlloc(address, bytes, MEM_COMMIT, PAGE_READWRITE) };
    }
    // Frosty's BinnedAllocFromOS passes protection in its fifth argument.
    // Large allocations in that routine also request top-down placement.
    // Frosty's physical-page pool reserves an aperture, then backs individual
    // 64 KiB pages as needed. The D3D12 placement uploader reads these CPU pages.
    if allocation_type == 0x2040_2000
        && matches!(
            (profile, protect),
            (3, 0x801) | (0x21, PAGE_READWRITE) | (0x23, 0x2004 | 0x2404 | 0x10404 | 0x22004)
        )
    {
        // CPU physical pages and the GPU-only NOACCESS aperture both
        // acquire backing later. A Windows placeholder supports both.
        let Some(extent) = bytes.checked_next_multiple_of(super::shared_pages::PAGE) else {
            crate::set_last_error(windows_sys::Win32::Foundation::ERROR_NOT_ENOUGH_MEMORY);
            return ptr::null_mut();
        };
        let base = super::shared_pages::reserve(address, extent);
        if !base.is_null() {
            super::physical_pages::record_aperture_kind(
                base.addr(),
                extent,
                (profile, protect) == (0x21, PAGE_READWRITE),
            );
        }
        return base;
    }
    if profile == 3 {
        let host = match (allocation_type, protect) {
            (0x2040_2000, 0x2404 | 0x10404) => Some((MEM_RESERVE, PAGE_NOACCESS)),
            (0x2040_3000, 0x2404 | 0x10404) => Some((MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE)),
            (0x2040_1000, 0x2404 | 0x10404) if !address.is_null() => Some((MEM_COMMIT, PAGE_READWRITE)),
            _ => None,
        };
        if let Some((kind, protection)) = host {
            let watch = kind & MEM_RESERVE != 0 && super::options::auto_watch_available();
            // SAFETY: a non-null `address` is the title's to reserve or commit (`# Safety`): a reservation
            // fails on memory in use, and a commit stays in the title's reservation (the memory contract).
            return unsafe {
                VirtualAlloc(address, bytes, if watch { kind | MEM_WRITE_WATCH } else { kind }, protection)
            };
        }
    }
    let operation = allocation_type & !MEM_TOP_DOWN;
    let base_protect = protect & !PAGE_GUARD;
    let guard_allowed = protect & PAGE_GUARD == 0 || base_protect != PAGE_NOACCESS;
    let plain = guard_allowed
        && matches!(
            base_protect,
            PAGE_NOACCESS | PAGE_READONLY | PAGE_READWRITE | PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE
        )
        && (operation == MEM_RESERVE || operation == MEM_COMMIT || operation == MEM_RESERVE | MEM_COMMIT);
    let watched = (operation == MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH && protect == PAGE_READWRITE)
        || (operation == MEM_RESERVE | MEM_WRITE_WATCH && protect == PAGE_NOACCESS);
    // Reserving the aperture does not map a CPU page. GPU/cache attributes
    // take effect on the eventual backing, while its host VA stays inaccessible.
    if profile == 0x27 && allocation_type == 0x2040_6000 && protect & 0x3ff == PAGE_READWRITE {
        let base = super::shared_pages::replace_aperture(address, bytes);
        if !base.is_null() {
            super::physical_pages::record_aperture_kind(base.addr(), bytes, true);
        }
        return base;
    }
    if profile == 7
        && allocation_type == (MEM_RESERVE | windows_sys::Win32::System::Memory::MEM_RESERVE_PLACEHOLDER)
        && protect == PAGE_NOACCESS
    {
        let base = super::shared_pages::reserve(address, bytes);
        if !base.is_null() {
            super::physical_pages::record_aperture_kind(base.addr(), bytes, false);
        }
        return base;
    }
    if profile != 1 || !(plain || watched) {
        let description = format!(
            "TuxBox: unsupported XMemVirtualAlloc address={address:p} bytes={bytes} type={allocation_type:#x} profile={profile:#x} protect={protect:#x}\0"
        );
        // SAFETY: `description` ends in a NUL (formatted above) and outlives the call.
        unsafe { OutputDebugStringA(description.as_ptr()) };
        crate::set_last_error(ERROR_NOT_SUPPORTED);
        return ptr::null_mut();
    }

    // SAFETY: The caller supplies the address range. Windows validates the
    // reservation, rounds to host page boundaries, and sets the last error on failure.
    unsafe { VirtualAlloc(address, bytes, allocation_type, protect) }
}
