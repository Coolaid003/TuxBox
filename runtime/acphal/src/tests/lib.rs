use super::*;

#[test]
fn apu_heap_frees_and_coalesces_adjacent_blocks() {
    let mut heap = ApuHeap::with_range(0x1000_0000, 4096);
    let (p0, a0) = heap.alloc(1024, 16).unwrap();
    let (p1, a1) = heap.alloc(1024, 16).unwrap();
    let (p2, a2) = heap.alloc(1024, 16).unwrap();
    assert_eq!((a0, a1, a2), (0, 1024, 2048));
    assert_eq!(heap.used, 3072);
    assert!(heap.contains_offset(a1 as usize, 1024));
    assert!(heap.free_offset(a1 as usize));
    assert!(!heap.contains_offset(a1 as usize, 1));
    assert_eq!(heap.used, 2048);
    assert!(heap.free_offset(a0 as usize));
    assert!(heap.free_offset(a2 as usize));
    assert_eq!(heap.used, 0);
    // Full 4096 bytes should now be coalesced and reusable in a single alloc.
    let (p_full, a_full) = heap.alloc(4096, 16).unwrap();
    assert_eq!((p_full, a_full), (p0, 0));
    let _ = (p1, p2);
}

#[test]
fn apu_abi_state_alignment_and_shape_contexts() {
    #[repr(align(4096))]
    struct AlignedRegion([u8; 65536]);

    let mut backing = Box::new(AlignedRegion([0; 65536]));
    let base = backing.0.as_mut_ptr() as usize;
    {
        let mut guard = APU_HEAP.lock().unwrap();
        *guard = Some(ApuHeap::with_range(base, backing.0.len()));
    }

    let mut ptr1 = ptr::null_mut();
    let mut addr1 = u32::MAX;
    assert_eq!(
        unsafe { apu_alloc(&mut ptr1, &mut addr1, 1024, 2048, 0) },
        S_OK
    );
    // Alignment query must validate APU physical alignment, not byte length.
    assert!(apu_is_virtual_address_valid(ptr1, 2048));
    assert!(apu_is_virtual_address_valid(ptr1, 0));
    assert!(!apu_is_virtual_address_valid(
        unsafe { ptr1.cast::<u8>().add(16).cast() },
        2048
    ));
    assert!(!apu_is_virtual_address_valid(ptr1, 3));

    let mut state = ApuHeapState {
        bytes_free: u32::MAX,
        bytes_allocated: u32::MAX,
        bytes_lost: u32::MAX,
        maximum_block_size_available: u32::MAX,
        allocation_count: u32::MAX,
    };
    assert_eq!(unsafe { apu_heap_get_state(&mut state, 0) }, S_OK);
    assert_eq!(
        state,
        ApuHeapState {
            bytes_free: 65536 - 1024,
            bytes_allocated: 1024,
            bytes_lost: 0,
            maximum_block_size_available: 65536 - 1024,
            allocation_count: 1,
        }
    );

    let mut shape = [0xAAu8; 0x60];
    shape[..0x18].fill(0);
    shape[SHAPE_XMA_COUNT_OFFSET..SHAPE_XMA_COUNT_OFFSET + 4]
        .copy_from_slice(&2u32.to_le_bytes());
    assert_eq!(
        unsafe { acp_hal_allocate_shape_contexts(shape.as_mut_ptr()) },
        S_OK
    );
    let xma_ptr = unsafe {
        ptr::read_unaligned(shape.as_ptr().add(SHAPE_XMA_ARRAY_OFFSET).cast::<usize>())
    };
    let xma_apu = unsafe {
        ptr::read_unaligned(
            shape
                .as_ptr()
                .add(SHAPE_XMA_APU_ARRAY_OFFSET)
                .cast::<u32>(),
        )
    };
    assert_ne!(xma_ptr, 0);
    assert_eq!(xma_ptr - base, xma_apu as usize);

    shape[SHAPE_XMA_COUNT_OFFSET..SHAPE_XMA_COUNT_OFFSET + 4].fill(0);
    assert_eq!(
        unsafe { acp_hal_allocate_shape_contexts(shape.as_mut_ptr()) },
        S_OK
    );
    let zero_ptr = unsafe {
        ptr::read_unaligned(shape.as_ptr().add(SHAPE_XMA_ARRAY_OFFSET).cast::<usize>())
    };
    let zero_apu = unsafe {
        ptr::read_unaligned(
            shape
                .as_ptr()
                .add(SHAPE_XMA_APU_ARRAY_OFFSET)
                .cast::<u32>(),
        )
    };
    assert_eq!((zero_ptr, zero_apu), (0, 0));

    assert_eq!(acp_hal_release_shape_contexts(), S_OK);
    assert_eq!(apu_free(ptr1), S_OK);

    // Non-cached-only ApuCreateHeap sizing should respect non_cached_size_bytes.
    assert_eq!(heap_size_bytes(0, 65536), 65536);
    assert_eq!(heap_size_bytes(0, 0), MIN_HEAP_SIZE);
    assert_eq!(heap_size_bytes(4096, 8192), 12288);
    #[cfg(windows)]
    {
        *APU_HEAP.lock().unwrap() = None;
        assert_eq!(
            unsafe { apu_alloc(&mut ptr1, &mut addr1, 16, 16, 0) },
            E_OUTOFMEMORY
        );
        assert_eq!(apu_create_heap(0, 65536), S_OK);
        assert_eq!(
            unsafe { apu_alloc(&mut ptr1, &mut addr1, 32768, 16, 0) },
            S_OK
        );
        assert_eq!(apu_free(ptr1), S_OK);
    }
    *APU_HEAP.lock().unwrap() = None;
}
