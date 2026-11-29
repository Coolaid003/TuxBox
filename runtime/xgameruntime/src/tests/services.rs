use super::*;
use core::ffi::c_void;

#[test]
fn package_progress_writes_the_full_32_byte_layout() {
    let mut buf = [0xAAu8; 32];
    unsafe { package_progress(&super::super::SYSTEM_OBJECT, core::ptr::null(), buf.as_mut_ptr()) };
    let parsed = unsafe { buf.as_ptr().cast::<PackageInstallationProgress>().read_unaligned() };
    assert_eq!(parsed.total_bytes, 1);
    assert_eq!(parsed.installed_bytes, 1);
    assert_eq!(parsed.launch_bytes, 1);
    assert!(parsed.launchable);
    assert!(parsed.completed);
    assert_eq!(&buf[26..], &[0u8; 6]);
}

#[test]
fn gamertag_components_and_hdr_and_storage_info_match_the_declared_layout() {
    assert_eq!(gamertag_bytes(0), Some(&b"TuxBox\0"[..]));
    assert_eq!(gamertag_bytes(1), Some(&b"TuxBox\0"[..]));
    assert_eq!(gamertag_bytes(2), Some(&b"\0"[..]));
    assert_eq!(gamertag_bytes(3), Some(&b"TuxBox\0"[..]));
    assert_eq!(gamertag_bytes(4), None);

    let mut hdr = [0xFFu8; 12];
    assert_eq!(
        unsafe { display_try_hdr(&super::super::SYSTEM_OBJECT, 0, hdr.as_mut_ptr().cast::<c_void>()) },
        2
    );
    assert_eq!(hdr, [0u8; 12]);

    let mut space = [0u8; 32];
    assert_eq!(
        unsafe { storage_get_space_info(&super::super::SYSTEM_OBJECT, space.as_mut_ptr()) },
        OK
    );
    let info = unsafe { space.as_ptr().cast::<PersistentLocalStorageSpaceInfo>().read_unaligned() };
    assert_eq!(info.total_bytes, 1 << 30);
    assert_eq!(info.available_free_bytes, 1 << 30);
    assert_eq!(info.total_free_bytes, 1 << 30);
    assert_eq!(info.used_bytes, 0);
}

/// A packaged launch reports the identifier it also hands out, but content can
/// only be mounted at the drive root once the launcher has claimed it there.
#[test]
fn packaged_process_mounts_its_own_identifier_at_the_drive_root() {
    let _environment = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir().join(format!("tuxbox-mount-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&base);
    unsafe { std::env::set_var("LOCALAPPDATA", &base) };
    unsafe { std::env::set_var("TUXBOX_PACKAGED", "1") };
    unsafe { std::env::remove_var("TUXBOX_WINE_PACKAGE_DRIVE") };
    let system = &super::super::SYSTEM_OBJECT;

    assert!(packaged_process());
    assert!(package_is_packaged(system));

    let mut name = [0u8; 33];
    assert_eq!(unsafe { package_identifier(system, name.len(), name.as_mut_ptr()) }, OK);
    let name = unsafe { core::ffi::CStr::from_ptr(name.as_ptr().cast()) }.to_owned();
    assert!(!name.to_bytes().is_empty());

    // A queue handle the runtime does not know completes at once, on this
    // thread, so the test needs no queue of its own.
    let mut block = [1usize, 0, 0, 0];
    let mut handle: *mut c_void = core::ptr::null_mut();

    // A packaged process whose drive the launcher did not take has nothing to
    // mount: the drive belongs to the prefix, not to the package.
    assert_eq!(unsafe { package_mount(system, name.as_ptr().cast(), block.as_mut_ptr().cast()) }, OK);
    assert_eq!(unsafe { package_mount_result(system, block.as_mut_ptr().cast(), &mut handle) }, NOT_FOUND);
    assert!(handle.is_null());

    // With the drive claimed, the running package mounts there and nothing else does.
    unsafe { std::env::set_var("TUXBOX_WINE_PACKAGE_DRIVE", &base) };
    assert_eq!(unsafe { package_mount(system, c"not.installed".as_ptr().cast(), block.as_mut_ptr().cast()) }, OK);
    assert_eq!(unsafe { package_mount_result(system, block.as_mut_ptr().cast(), &mut handle) }, NOT_FOUND);
    assert!(handle.is_null());

    assert_eq!(unsafe { package_mount(system, name.as_ptr().cast(), block.as_mut_ptr().cast()) }, OK);
    assert_eq!(unsafe { package_mount_result(system, block.as_mut_ptr().cast(), &mut handle) }, OK);
    assert!(!handle.is_null());
    let mut size = 0usize;
    assert_eq!(unsafe { mount_path_size(system, handle, &mut size) }, OK);
    assert_eq!(size, 4);
    let mut path = [0xAAu8; 8];
    assert_eq!(unsafe { mount_path(system, handle, size - 1, path.as_mut_ptr()) }, INSUFFICIENT_BUFFER);
    assert_eq!(unsafe { mount_path(system, handle, size, path.as_mut_ptr()) }, OK);
    assert_eq!(unsafe { core::ffi::CStr::from_ptr(path.as_ptr().cast()) }.to_bytes(), b"G:\\");
    // Closing is idempotent, and a stale handle is refused rather than read.
    close_mount(system, handle);
    assert_eq!(unsafe { mount_path_size(system, handle, &mut size) }, INVALID);
    assert_eq!(unsafe { mount_path(system, handle, size, path.as_mut_ptr()) }, INVALID);
    close_mount(system, handle);

    // Without the marker the mount is gone again, whatever the identity says.
    unsafe { std::env::remove_var("TUXBOX_WINE_PACKAGE_DRIVE") };
    assert!(packaged_process());
    assert_eq!(unsafe { package_mount(system, name.as_ptr().cast(), block.as_mut_ptr().cast()) }, OK);
    let mut missing: *mut c_void = core::ptr::null_mut();
    assert_eq!(unsafe { package_mount_result(system, block.as_mut_ptr().cast(), &mut missing) }, NOT_FOUND);
    assert!(missing.is_null());

    unsafe { std::env::remove_var("TUXBOX_PACKAGED") };
    assert!(!packaged_process());
    assert!(!package_is_packaged(system));
    assert_eq!(unsafe { package_mount(system, name.as_ptr().cast(), block.as_mut_ptr().cast()) }, OK);
    assert_eq!(unsafe { package_mount_result(system, block.as_mut_ptr().cast(), &mut missing) }, NOT_FOUND);
    assert!(missing.is_null());
}

/// Persistent local storage mounts its folder through the same handle table, so
/// XPackageGetMountPath* reads a path for a handle another class produced.
#[test]
fn storage_mount_shares_the_handle_table_with_the_package_mount() {
    let _environment = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir().join(format!("tuxbox-storage-mount-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&base);
    unsafe { std::env::set_var("LOCALAPPDATA", &base) };
    let system = &super::super::SYSTEM_OBJECT;

    let mut name = [0u8; 33];
    assert_eq!(unsafe { package_identifier(system, name.len(), name.as_mut_ptr()) }, OK);

    let mut handle: *mut c_void = core::ptr::null_mut();
    assert_eq!(unsafe { storage_mount(system, c"not.installed".as_ptr().cast(), &mut handle) }, NOT_FOUND);
    assert!(handle.is_null());
    assert_eq!(unsafe { storage_mount(system, name.as_ptr().cast(), &mut handle) }, OK);
    assert!(!handle.is_null());

    let expected = storage_path();
    let mut size = 0usize;
    assert_eq!(unsafe { mount_path_size(system, handle, &mut size) }, OK);
    assert_eq!(size, expected.len() + 1);
    let mut path = vec![0u8; size];
    assert_eq!(unsafe { mount_path(system, handle, size, path.as_mut_ptr()) }, OK);
    assert_eq!(unsafe { core::ffi::CStr::from_ptr(path.as_ptr().cast()) }.to_bytes(), expected.as_bytes());
    assert!(std::path::Path::new(&expected).is_dir());
    close_mount(system, handle);
}
