use super::*;
use core::ffi::c_void;

#[test]
fn package_progress_writes_full_32_byte_gdkx_layout() {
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
fn gamertag_components_and_hdr_and_storage_info_match_gdkx() {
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
