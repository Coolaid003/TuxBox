use super::*;

#[test]
fn place_uses_gamesave_buffer_too_small_hresult_and_writes_blobs() {
    let blobs = vec![("slot1".to_owned(), vec![1u8, 2, 3, 4])];
    let req = needed(&blobs);
    let mut backing = vec![0u64; req.div_ceil(size_of::<u64>())];
    assert_eq!(
        unsafe { place(&blobs, req - 1, backing.as_mut_ptr().cast()) },
        PROVIDED_BUFFER_TOO_SMALL
    );
    assert_eq!(
        unsafe { place(&blobs, req, backing.as_mut_ptr().cast()) },
        OK
    );
    let record = unsafe { &*backing.as_ptr().cast::<Blob>() };
    assert_eq!(record.info.size, 4);
    assert_eq!(unsafe { CStr::from_ptr(record.info.name).to_str().unwrap() }, "slot1");
    assert_eq!(unsafe { core::slice::from_raw_parts(record.data, 4) }, &[1, 2, 3, 4]);
}
