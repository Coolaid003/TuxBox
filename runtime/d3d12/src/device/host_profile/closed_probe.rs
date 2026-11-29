//! Whether the GPU can use a host-pointer import whose pages the CPU can not.
//!
//! The provider closes a title page (`PAGE_NOACCESS`) while the GPU holds the
//! latest contents of a texture on it. The page may be under an import for a
//! buffer elsewhere on it, which the GPU goes on using. A host that pins an
//! import's pages once does not notice. One that takes every imported page
//! again with each submission refuses the submission, and the device is lost.
//!
//! So this is asked only of a host that passed `watch_probe`, whose imports no
//! submission takes again: the probe then costs a submission that should work,
//! and a host it would break is never put to it. It imports a page, closes it,
//! and submits a copy out of the import and one into it.
use super::watch_probe::{Event, WAIT_MILLISECONDS, committed};
use core::ffi::c_void;
use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Memory::{
    MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_PROTECTION_FLAGS, PAGE_READWRITE, VirtualAlloc, VirtualFree,
    VirtualProtect,
};
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::core::{Interface, Result};

const BYTES: usize = 65536;

/// True only when the probe ran to its end and the GPU read and wrote the
/// closed page's own bytes.
pub(super) fn run(device: &ID3D12Device) -> bool {
    // SAFETY: a fresh private allocation of our own.
    let memory = unsafe { VirtualAlloc(None, BYTES, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
    if memory.is_null() {
        return false;
    }
    let mut abandoned = false;
    let works = probe(device, memory, &mut abandoned).unwrap_or(false);
    // A copy that may still be running keeps its heap, and the heap its memory.
    if !abandoned {
        // SAFETY: the import is released and nothing else knows the address.
        let _ = unsafe { VirtualFree(memory, 0, MEM_RELEASE) };
    }
    works
}

/// Sixteen bytes of the import the GPU reads, and sixteen it writes.
const SOURCE: u64 = 4096;
const TARGET: u64 = 8192;

fn probe(device: &ID3D12Device, memory: *mut c_void, abandoned: &mut bool) -> Result<bool> {
    // SAFETY: the allocation is ours and BYTES long.
    unsafe { core::ptr::write_bytes(memory.cast::<u8>(), 0x5a, BYTES) };
    let host: ID3D12Device3 = device.cast()?;
    // SAFETY: the memory stays allocated while the heap can be used.
    let Ok(heap) = (unsafe { host.OpenExistingHeapFromAddress::<ID3D12Heap>(memory) }) else {
        return Ok(false);
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: BYTES as u64,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER,
        ..Default::default()
    };
    let mut import: Option<ID3D12Resource> = None;
    // SAFETY: the heap outlives the buffer, which covers it.
    unsafe { device.CreatePlacedResource(&heap, 0, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut import)? };
    let import = import.ok_or(windows::Win32::Foundation::E_POINTER)?;
    let result = committed(device, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST)?;
    let source = committed(device, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ)?;
    let kind = D3D12_COMMAND_LIST_TYPE_COPY;
    // SAFETY: a private copy queue, allocator, lists and fence on a live
    // device. The two copies run in lists of their own, between which the
    // import decays to a common state.
    let (queue, lists, fence) = unsafe {
        let queue: ID3D12CommandQueue =
            device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() })?;
        let mut lists = Vec::new();
        for (target, to, from, at) in [(&result, 0, &import, SOURCE), (&import, TARGET, &source, 0)] {
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind)?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, kind, &allocator, None)?;
            list.CopyBufferRegion(target, to, from, at, 16);
            list.Close()?;
            lists.push((allocator, list));
        }
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        (queue, lists, fence)
    };
    let event = Event::new()?;
    let mut old = PAGE_PROTECTION_FLAGS::default();
    // SAFETY: the allocation is ours, and nothing on the CPU touches it while
    // it is closed.
    let finished = unsafe {
        let mut mapped = core::ptr::null_mut();
        source.Map(0, None, Some(&mut mapped))?;
        core::ptr::write_bytes(mapped.cast::<u8>(), 0xa5, 16);
        source.Unmap(0, None);
        fence.SetEventOnCompletion(1, event.0)?;
        VirtualProtect(memory, BYTES, PAGE_NOACCESS, &mut old)?;
        for (_, list) in &lists {
            queue.ExecuteCommandLists(&[Some(list.cast()?)]);
        }
        let finished = queue.Signal(&fence, 1).is_ok() && WaitForSingleObject(event.0, WAIT_MILLISECONDS) == WAIT_OBJECT_0;
        VirtualProtect(memory, BYTES, PAGE_READWRITE, &mut old)?;
        finished
    };
    if !finished {
        *abandoned = true;
        core::mem::forget((heap, import, result, source, queue, lists, fence, event));
        return Ok(false);
    }
    // SAFETY: the copies are done; the allocation and the mapping are live.
    unsafe {
        // A lost device completes the fence as well.
        if fence.GetCompletedValue() != 1 {
            return Ok(false);
        }
        let mut mapped = core::ptr::null_mut();
        result.Map(0, None, Some(&mut mapped))?;
        let read = core::slice::from_raw_parts(mapped.cast::<u8>(), 16).iter().all(|byte| *byte == 0x5a);
        result.Unmap(0, Some(&D3D12_RANGE::default()));
        let wrote = core::slice::from_raw_parts(memory.cast::<u8>().add(TARGET as usize), 16).iter().all(|byte| *byte == 0xa5);
        Ok(read && wrote)
    }
}
