use super::*;

#[test]
fn only_a_known_value_turns_the_trace_on() {
    assert_eq!(parse(None), None);
    assert_eq!(parse(Some("")), None);
    assert_eq!(parse(Some("0")), None);
    assert_eq!(parse(Some("1")), Some(Mode::After));
    assert_eq!(parse(Some("before")), Some(Mode::Before));
    assert_eq!(parse(Some("cpu")), Some(Mode::Cpu));
}

#[test]
fn a_slot_holds_every_kept_record() {
    assert_eq!(kept(12, 1), 1);
    assert_eq!(kept(16, 100_000), RECORDS);
    // No stride, or one past the buffer, keeps none.
    assert_eq!(kept(0, 4), 0);
    assert_eq!(kept(1 << 20, 4), 0);
    for stride in [12, 16, 104, 4096, 65_520] {
        assert!(HEADER + kept(stride, u32::MAX) * stride as usize <= CHUNK);
    }
}

#[test]
fn the_barriers_do_not_order_indirect_reads() {
    use crate::commands::indirect_order::Order;
    for barrier in [OPEN, CLOSE] {
        let mut order = Order::default();
        order.barrier(barrier.SyncAfter, barrier.AccessAfter);
        assert_eq!(order, Order::default());
    }
}

fn capture(words: &mut [u32], counted: bool) -> Capture {
    Capture {
        pipeline: Arc::from("MS 01234567"),
        stride: 12,
        max_count: 2,
        counted,
        kept: 2,
        place: Place::Title(words.as_ptr() as u64 + 4, Some(words.as_ptr() as u64)),
        list: 0,
        arguments: 0,
    }
}

#[test]
#[cfg_attr(miri, ignore = "calls GetModuleHandleW, which Miri cannot emulate")]
fn title_memory_is_read_as_a_count_and_records() {
    let mut words = [1, 1593, 0, 0, u32::MAX, u32::MAX, u32::MAX];
    let read = capture(&mut words, true).read().expect("readable memory");
    assert_eq!(read, (Some(1), words[1..].to_vec()));
    assert_eq!(capture(&mut words, false).read().expect("readable memory").0, None);
    let unreadable = Capture { place: Place::Title(0x1000, None), ..capture(&mut words, false) };
    assert_eq!(unreadable.read(), None);
}

fn buffer(device: &ID3D12Device, kind: D3D12_HEAP_TYPE, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
    let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: 256,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }.unwrap();
    made.unwrap()
}

/// A record the GPU wrote earlier in the list reaches the slot, with its count,
/// in both copying modes, and the buffers stay usable as arguments.
#[test]
#[cfg_attr(miri, ignore = "calls D3D12CreateDevice, which Miri cannot emulate")]
fn gpu_copies_of_gpu_written_records_land() {
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
    let mut device: Option<ID3D12Device> = None;
    if unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device) }.is_err() {
        return;
    }
    let device = device.unwrap();
    let words = [2, 0, 0, 0, 1593, 0, 0, 7, u32::MAX, u32::MAX, u32::MAX, u32::MAX];
    unsafe {
        let source = buffer(&device, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
        let mut mapped = core::ptr::null_mut();
        source.Map(0, None, Some(&mut mapped)).unwrap();
        core::ptr::copy_nonoverlapping(words.as_ptr(), mapped.cast::<u32>(), words.len());
        let arguments = buffer(&device, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON);
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).unwrap();
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
        let list: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
        let Some(barriers) = crate::commands::barriers::enhanced_barriers(&list) else { return };
        list.CopyBufferRegion(&arguments, 0, &source, 0, 48);
        let written = [D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: core::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: core::mem::transmute_copy(&arguments),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: D3D12_RESOURCE_STATE_COPY_DEST,
                    StateAfter: D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT,
                }),
            },
            ..Default::default()
        }];
        list.ResourceBarrier(&written);
        let mut captures = Captures::default();
        let pending: Vec<Pending> = [false, true]
            .into_iter()
            .map(|before| {
                let (chunk, start) = captures.slot(&list, HEADER + 32).unwrap();
                let copy = Copy {
                    barriers: barriers.clone(),
                    to: chunk.buffer().unwrap().native.clone(),
                    at: start as u64 * 4,
                    records: (arguments.clone(), 16, 32),
                    count: Some((arguments.clone(), 0)),
                    before,
                };
                let capture = Capture {
                    pipeline: Arc::from("MS 01234567"),
                    stride: 16,
                    max_count: 2,
                    counted: true,
                    kept: 2,
                    place: Place::Slot(chunk, start),
                    list: 0,
                    arguments: 0,
                };
                Pending { capture: Arc::new(capture), copy: Some(copy), recorded: Cell::new(false) }
            })
            .collect();
        for pending in &pending {
            let mut drawn = false;
            pending.around(&list, || drawn = true);
            assert!(drawn && pending.recorded.get());
            assert_eq!(pending.capture.read(), None, "nothing has run");
        }
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        queue.Signal(&fence, 1).unwrap();
        fence.SetEventOnCompletion(1, Default::default()).unwrap();
        for pending in &pending {
            assert_eq!(pending.capture.read(), Some((Some(2), words[4..].to_vec())));
        }
    }
}
