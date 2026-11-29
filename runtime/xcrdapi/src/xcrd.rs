//! Retail XCRDAPI entry points that the 26100 runtime DLLs import.
//!
//! `xgameruntime.dll` imports 20 `XCrd*` functions for XVD mount, device and
//! streaming-region bookkeeping, and `xmem.dll` imports
//! `DStorageGetMappedControlPage`. A Windows loader resolves an import table
//! before `DllMain`, so a missing name stops the DLL from loading even when
//! the title never calls it.
//!
//! The signatures below are inferred from the registers set at each import's
//! call sites in the 26100 `xgameruntime.dll`, not from header declarations:
//! no `XCrd*` prototype ships in the console reference. `XCrdCloseAdapter` and
//! `XCrdFreeDevicePathBuffer` are also pinned by their demangled names in
//! `xgameruntime.pdb` (`long XCrdCloseAdapter(void*)` and
//! `long XCrdFreeDevicePathBuffer(void*)`). The call-site addresses and the
//! observed argument shapes are recorded in
//! `evidence/providers/xcrdapi-exports.json`.
//!
//! TuxBox does not mount XVDs, enumerate storage devices or serve XCRD
//! streaming regions. Each function therefore returns the failure its caller
//! can act on (`E_NOTIMPL`, or `FALSE` for the two predicates) and clears any
//! output handle or count, rather than reporting success without doing the
//! work.
use core::ffi::c_void;
use windows::Win32::Foundation::{E_NOTIMPL, S_OK};
use windows_core::HRESULT;

/// Clears an optional output pointer so a failed call cannot hand back a
/// stale handle or buffer.
unsafe fn clear<T>(out: *mut *mut T) {
    if !out.is_null() {
        unsafe { out.write(core::ptr::null_mut()) };
    }
}

/// Clears an optional output count.
unsafe fn clear_count(out: *mut u32) {
    if !out.is_null() {
        unsafe { out.write(0) };
    }
}

/// The mapped control page whose DWORD at offset 0x40c `xmem.dll` reads while
/// answering `XMemVirtualQuery`.
///
/// TuxBox has no XCRD control page. The output is cleared and the call fails
/// with `E_NOTIMPL`; the 26100 xmem then takes its failure branch and never
/// reads the page. That branch is inferred from its call site, not from a
/// header.
///
/// # Safety
/// `page` must be null or point to a writable pointer.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DStorageGetMappedControlPage(page: *mut *mut c_void) -> HRESULT {
    unsafe { clear(page) };
    E_NOTIMPL
}

/// Closes an XCRD adapter opened by [`XCrdOpenAdapter`].
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XCrdCloseAdapter(_adapter: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

/// Opens the process-wide XCRD adapter. TuxBox opens no adapter, so `out` is
/// cleared and callers take their logged failure path.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XCrdOpenAdapter(out: *mut *mut c_void) -> HRESULT {
    unsafe { clear(out) };
    E_NOTIMPL
}

/// Unmounts an XVD mount handle returned by [`XCrdMount`] or
/// [`XCrdMountContentType`].
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XCrdUnmount(
    _adapter: *mut c_void,
    _mount: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

/// Unmounts by package path. The retail caller ignores the result.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XCrdUnmountByPath(
    _adapter: *mut c_void,
    _path: *const u16,
) -> HRESULT {
    E_NOTIMPL
}

/// Finds the storage device for a 16-byte device id and writes its numeric id.
///
/// # Safety
/// `out_id` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XCrdFindStorageDevice(
    _adapter: *mut c_void,
    _device_id: *const c_void,
    out_id: *mut u32,
) -> HRESULT {
    unsafe { clear_count(out_id) };
    E_NOTIMPL
}

/// Builds a storage path for a device id. `out` receives a wide buffer owned
/// by XCRDAPI and released with [`XCrdFreeDevicePathBuffer`].
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XCrdBuildPath(
    out: *mut *mut u16,
    _device_id: u32,
    _path: *const u16,
    _reserved: u32,
) -> HRESULT {
    unsafe { clear(out) };
    E_NOTIMPL
}

/// Mounts an XVD and writes the mount handle.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XCrdMount(
    out: *mut *mut c_void,
    _adapter: *mut c_void,
    _path: *const u16,
    _flags: u32,
) -> HRESULT {
    unsafe { clear(out) };
    E_NOTIMPL
}

/// Mounts an XVD with an explicit content type and writes the mount handle.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XCrdMountContentType(
    out: *mut *mut c_void,
    _adapter: *mut c_void,
    _path: *const u16,
    _content_type: u32,
    _flags: u32,
) -> HRESULT {
    unsafe { clear(out) };
    E_NOTIMPL
}

/// Writes the device path of a mount handle as a wide buffer owned by
/// XCRDAPI and released with [`XCrdFreeDevicePathBuffer`].
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XCrdQueryDevicePath(
    out: *mut *mut u16,
    _mount: *mut c_void,
) -> HRESULT {
    unsafe { clear(out) };
    E_NOTIMPL
}

/// Releases a wide buffer returned by [`XCrdBuildPath`] or
/// [`XCrdQueryDevicePath`]. TuxBox never returns one; a null pointer is
/// trivially released and any other pointer is not ours to free.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XCrdFreeDevicePathBuffer(buffer: *mut c_void) -> HRESULT {
    if buffer.is_null() { S_OK } else { E_NOTIMPL }
}

/// Queries an XVD information record of `info_class` into `out` (at most
/// `out_size` bytes).
///
/// # Safety
/// `out` must be null or point to `out_size` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XCrdQueryXvdInformation(
    _adapter: *mut c_void,
    _path: *const u16,
    _info_class: u32,
    _out: *mut c_void,
    _out_size: u32,
) -> HRESULT {
    E_NOTIMPL
}

/// Queries an XCRD information record of `info_class` into `out` (at most
/// `out_size` bytes).
///
/// # Safety
/// `out` must be null or point to `out_size` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XCrdQueryCrdInformation(
    _adapter: *mut c_void,
    _device_id: u32,
    _info_class: u32,
    _out: *mut c_void,
    _out_size: u32,
) -> HRESULT {
    E_NOTIMPL
}

/// Queries write statistics into a 32-byte record.
///
/// # Safety
/// `out` must be null or point to 32 writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XCrdQueryWriteStats(
    _handle: *mut c_void,
    _reserved: u32,
    _out: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

/// Reports whether a 16-byte device id names internal storage. TuxBox exposes
/// no XCRD device, so the predicate is `FALSE`.
///
/// # Safety
/// `out_id` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XCrdIsInternalStorageDevice(
    _device_id: *const c_void,
    out_id: *mut u32,
) -> i32 {
    unsafe { clear_count(out_id) };
    0
}

/// Reports whether a numeric device id is one of the console's internal ids.
/// TuxBox exposes none, so the predicate is `FALSE`.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XCrdHasInternalDeviceId(_device_id: u32, _reserved: u32) -> i32 {
    0
}

/// Parses a package path into an XCRD path record (`out` has no size
/// argument at the only call site).
///
/// # Safety
/// `out` must be null or point to the record the header would describe.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XCrdParsePath(_path: *const u16, _out: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

/// Queries a streaming-region information record for a path into `out`.
///
/// # Safety
/// `out` must be null or point to the record the header would describe.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XCrdStreamingQueryInformationByPath(
    _out: *mut c_void,
    _adapter: *mut c_void,
    _path: *const u16,
    _reserved: u32,
) -> HRESULT {
    E_NOTIMPL
}

/// Queues a streaming-region list query for a path. `counts` receives the
/// region count.
///
/// # Safety
/// `counts` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XCrdStreamingQueueQueryRegionListByPath(
    _regions: *mut u32,
    counts: *mut u32,
    _adapter: *mut c_void,
    _path: *const u16,
    _count: u32,
    _reserved: u32,
) -> HRESULT {
    unsafe { clear_count(counts) };
    E_NOTIMPL
}

/// Queries `count` region information records (0x30 bytes each) for a path.
///
/// # Safety
/// `out` must be null or point to `count` writable 0x30-byte records.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XCrdStreamingQueryRegionInformationByPath(
    _out: *mut c_void,
    _adapter: *mut c_void,
    _path: *const u16,
    _count: u32,
    written: *mut u32,
) -> HRESULT {
    unsafe { clear_count(written) };
    E_NOTIMPL
}

/// Queries `count` region specifier records (0x188 bytes each) for a path.
///
/// # Safety
/// `out` must be null or point to `count` writable 0x188-byte records.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn XCrdStreamingQueryRegionSpecifiersByPath(
    _out: *mut c_void,
    written: *mut u32,
    _adapter: *mut c_void,
    _path: *const u16,
    _count: u32,
) -> HRESULT {
    unsafe { clear_count(written) };
    E_NOTIMPL
}
