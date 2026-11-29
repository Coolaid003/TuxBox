use super::merge_page_tokens;

#[test]
fn merge_prefers_live_fill_over_zero_snapshot() {
    let mut live = [0x81270];
    merge_page_tokens(&[0], &mut live);
    assert_eq!(live, [0x81270]);
}

#[test]
fn merge_replaces_stale_nonzero_token() {
    let mut live = [0x73c50];
    merge_page_tokens(&[0x72b00], &mut live);
    assert_eq!(live, [0x73c50]);
}

#[test]
fn merge_falls_back_to_snapshot_when_live_cleared() {
    let mut live = [0];
    merge_page_tokens(&[0x72b00], &mut live);
    assert_eq!(live, [0x72b00]);
}

#[test]
fn merge_handles_mixed_multi_page_array() {
    let mut live = [0x73c50, 0x73c60, 0, 0x72b20];
    merge_page_tokens(&[0x72b00, 0, 0x72b10, 0x72b20], &mut live);
    assert_eq!(live, [0x73c50, 0x73c60, 0x72b10, 0x72b20]);
}

#[test]
fn a_destination_that_is_only_partly_committed_is_not_writable() {
    use super::unwritable;
    use windows::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READONLY, PAGE_READWRITE, VirtualAlloc, VirtualFree, VirtualProtect};
    const PAGE: usize = 0x1_0000;
    unsafe {
        let base = VirtualAlloc(None, 3 * PAGE, MEM_RESERVE, PAGE_READWRITE);
        assert!(!base.is_null());
        // Only the first 64 KiB is committed, as where a read once faulted.
        assert!(!VirtualAlloc(Some(base), PAGE, MEM_COMMIT, PAGE_READWRITE).is_null());
        let address = base as usize;
        assert_eq!(unwritable(address, PAGE), None);
        let (committed, gap) = unwritable(address, 3 * PAGE).expect("the reserved tail is not writable");
        assert!(!committed && gap.contains("from offset 0x10000"), "{gap}");
        // Committed pages the title has closed are told apart: a store may open them.
        let mut old = Default::default();
        assert!(!VirtualAlloc(Some(base), 3 * PAGE, MEM_COMMIT, PAGE_READWRITE).is_null());
        VirtualProtect(base, PAGE, PAGE_READONLY, &mut old).unwrap();
        assert!(matches!(unwritable(address, 3 * PAGE), Some((true, _))));
        VirtualFree(base, 0, MEM_RELEASE).unwrap();
    }
}

/// A zlib stream of `bytes` zeros, in stored blocks.
fn stored_zeros(bytes: usize) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut left = bytes;
    loop {
        let block = left.min(0xffff);
        left -= block;
        out.push(u8::from(left == 0));
        out.extend_from_slice(&(block as u16).to_le_bytes());
        out.extend_from_slice(&(!(block as u16)).to_le_bytes());
        out.resize(out.len() + block, 0);
        if left == 0 {
            break;
        }
    }
    // Adler-32 of zeros: the low sum stays 1, the high sum counts the bytes.
    out.extend_from_slice(&((((bytes % 65521) as u32) << 16) | 1).to_be_bytes());
    out
}

#[test]
fn a_read_into_a_partly_committed_destination_fails_instead_of_faulting() {
    use super::{Read, Source};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use windows::Win32::Foundation::ERROR_NOACCESS;
    use windows::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
    use windows::core::HRESULT;
    const PAGE: usize = 0x1_0000;
    let stream = stored_zeros(3 * PAGE);
    unsafe {
        let base = VirtualAlloc(None, 3 * PAGE, MEM_RESERVE, PAGE_READWRITE);
        assert!(!base.is_null());
        assert!(!VirtualAlloc(Some(base), PAGE, MEM_COMMIT, PAGE_READWRITE).is_null());
        let read = Read {
            source: Source::Memory(stream.as_ptr() as usize),
            pages: None,
            dest: base as usize,
            capacity: 3 * PAGE,
            size: stream.len(),
            intermediate: 0,
            options: 1,
            tag: 0,
            cancelled: Arc::new(AtomicBool::new(false)),
        };
        assert_eq!(read.execute(), Err(HRESULT::from_win32(ERROR_NOACCESS.0)));
        // Once the title has committed the whole range, the same read lands.
        assert!(!VirtualAlloc(Some(base), 3 * PAGE, MEM_COMMIT, PAGE_READWRITE).is_null());
        assert_eq!(read.execute(), Ok(()));
        VirtualFree(base, 0, MEM_RELEASE).unwrap();
    }
}
