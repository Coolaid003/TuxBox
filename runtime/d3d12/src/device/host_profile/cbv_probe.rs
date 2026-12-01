//! Whether a constant buffer view in a descriptor table is read from the exact
//! 16-byte offset it was created at.
//!
//! Xbox titles place constant buffers at 16-byte offsets. Desktop D3D12 asks
//! for 256, and a driver that binds the view as a uniform buffer can need 64:
//! it then reads from an earlier address and reports nothing. Whether that
//! happens depends on the driver and on the descriptor model the D3D12
//! implementation uses, so only a GPU read through the same path shows it.
//! The launcher's Vulkan layer changes that model, and with it the answer.
use super::CbvOffset;
use windows::Win32::Foundation::{CloseHandle, E_FAIL, E_NOTIMPL, E_POINTER, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{Result, s, w};

/// The first offset is aligned on every host, so it shows that the probe works.
pub(super) const OFFSETS: [u32; 4] = [0, 16, 32, 48];
const WORDS: usize = 256;
const READ_BYTES: usize = OFFSETS.len() * 16;
const VIEW_BYTES: u32 = 256;
/// A driver that never finishes four dispatches must not hang the title.
const WAIT_MILLISECONDS: u32 = 5000;
const SHADER: &str = "cbuffer View : register(b0) { uint4 value; };
RWByteAddressBuffer result : register(u0);
[numthreads(1, 1, 1)] void main() { result.Store4(0, value); }";

pub(super) fn word(index: usize) -> u32 {
    0x5ca1_ab1e ^ u32::try_from(index).expect("a small word index").wrapping_mul(0x0101_0101)
}

pub(super) fn run(device: &ID3D12Device) -> CbvOffset {
    // Microsoft's runtime can remove the device over a view it finds invalid, so
    // it is not asked. Only Wine's D3D12 implementations are known to take one.
    // SAFETY: ntdll is always loaded, and the name is a C string.
    let wine = unsafe {
        GetModuleHandleW(w!("ntdll.dll")).is_ok_and(|ntdll| GetProcAddress(ntdll, s!("wine_get_version")).is_some())
    };
    if !wine {
        return CbvOffset::Unknown(E_NOTIMPL.0);
    }
    probe(device).unwrap_or_else(|error| CbvOffset::Unknown(error.code().0))
}

/// What four reads at `OFFSETS` say. A wrong read at offset zero means the probe
/// did not work, not that offsets are rounded.
pub(super) fn classify(read: &[u32]) -> CbvOffset {
    let right = |index: usize| {
        let first = OFFSETS[index] as usize / 4;
        (0..4).all(|i| read.get(4 * index + i) == Some(&word(first + i)))
    };
    if !right(0) {
        return CbvOffset::Unknown(E_FAIL.0);
    }
    if (1..OFFSETS.len()).all(right) { CbvOffset::Exact } else { CbvOffset::Rounded }
}

struct Event(HANDLE);

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: this holds the only copy of the handle.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn buffer(
    device: &ID3D12Device,
    kind: D3D12_HEAP_TYPE,
    bytes: usize,
    flags: D3D12_RESOURCE_FLAGS,
    state: D3D12_RESOURCE_STATES,
) -> Result<ID3D12Resource> {
    let properties = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes as u64,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    };
    let mut resource: Option<ID3D12Resource> = None;
    // SAFETY: a plain buffer, described above.
    unsafe { device.CreateCommittedResource(&properties, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut resource)? };
    resource.ok_or_else(|| E_POINTER.into())
}

fn root_signature(device: &ID3D12Device) -> Result<ID3D12RootSignature> {
    let range =
        D3D12_DESCRIPTOR_RANGE { RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_CBV, NumDescriptors: 1, ..Default::default() };
    let parameters = [
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: 1, pDescriptorRanges: &range },
            },
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            ..Default::default()
        },
    ];
    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: u32::try_from(parameters.len()).expect("two parameters"),
        pParameters: parameters.as_ptr(),
        ..Default::default()
    };
    // SAFETY: the description and everything it points at live until the call returns.
    unsafe {
        let mut blob = None;
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
        let blob = blob.ok_or(E_POINTER)?;
        let bytes = core::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize());
        device.CreateRootSignature(0, bytes)
    }
}

/// Everything that can fail is created before the dispatches are submitted. If
/// they cannot be shown to have finished, the native objects are kept.
fn probe(device: &ID3D12Device) -> Result<CbvOffset> {
    let code = crate::device::fallback::compile(SHADER, s!("cs_5_0")).ok_or(E_FAIL)?;
    let root = root_signature(device)?;
    let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
        pRootSignature: core::mem::ManuallyDrop::new(Some(root.clone())),
        CS: crate::device::fallback::bytecode(&code),
        ..Default::default()
    };
    // SAFETY: the description's shader and root outlive the call.
    let pipeline: Result<ID3D12PipelineState> = unsafe { device.CreateComputePipelineState(&desc) };
    drop(core::mem::ManuallyDrop::into_inner(desc.pRootSignature));
    let pipeline = pipeline?;

    let source_bytes = WORDS * 4 + VIEW_BYTES as usize;
    let none = D3D12_RESOURCE_FLAG_NONE;
    let source = buffer(device, D3D12_HEAP_TYPE_UPLOAD, source_bytes, none, D3D12_RESOURCE_STATE_GENERIC_READ)?;
    let target = buffer(
        device,
        D3D12_HEAP_TYPE_DEFAULT,
        READ_BYTES,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
    )?;
    let readback = buffer(device, D3D12_HEAP_TYPE_READBACK, READ_BYTES, none, D3D12_RESOURCE_STATE_COPY_DEST)?;
    let mut mapped = core::ptr::null_mut();
    // SAFETY: the upload buffer holds WORDS words and stays mapped for the writes.
    unsafe {
        source.Map(0, Some(&D3D12_RANGE::default()), Some(&mut mapped))?;
        for index in 0..WORDS {
            mapped.cast::<u32>().add(index).write(word(index));
        }
        source.Unmap(0, None);
    }
    let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
    // SAFETY: a plain shader-visible heap with one view per offset.
    let heap: ID3D12DescriptorHeap = unsafe {
        device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: kind,
            NumDescriptors: u32::try_from(OFFSETS.len()).expect("four offsets"),
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            NodeMask: 0,
        })?
    };
    // SAFETY: the heap holds OFFSETS.len() views, and each view ends inside the buffer.
    let step = unsafe {
        let step = device.GetDescriptorHandleIncrementSize(kind) as usize;
        let start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
        for (index, offset) in OFFSETS.iter().enumerate() {
            let view = D3D12_CONSTANT_BUFFER_VIEW_DESC {
                BufferLocation: source.GetGPUVirtualAddress() + u64::from(*offset),
                SizeInBytes: VIEW_BYTES,
            };
            device.CreateConstantBufferView(Some(&view), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + index * step });
        }
        step
    };
    let list_type = D3D12_COMMAND_LIST_TYPE_COMPUTE;
    // SAFETY: a private compute queue, allocator, list and fence on a live device.
    let (queue, allocator, list, fence, event) = unsafe {
        let queue: ID3D12CommandQueue =
            device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: list_type, ..Default::default() })?;
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(list_type)?;
        let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, list_type, &allocator, &pipeline)?;
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        let event = Event(CreateEventW(None, true, false, None)?);
        fence.SetEventOnCompletion(1, event.0)?;
        (queue, allocator, list, fence, event)
    };
    // SAFETY: every object named by the list is held until it has finished.
    let commands: ID3D12CommandList = unsafe {
        list.SetDescriptorHeaps(&[Some(heap.clone())]);
        list.SetComputeRootSignature(&root);
        for index in 0..OFFSETS.len() {
            let base = heap.GetGPUDescriptorHandleForHeapStart().ptr + (index * step) as u64;
            list.SetComputeRootDescriptorTable(0, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: base });
            list.SetComputeRootUnorderedAccessView(1, target.GetGPUVirtualAddress() + 16 * index as u64);
            list.Dispatch(1, 1, 1);
        }
        let mut barrier = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, ..Default::default() };
        barrier.Anonymous.Transition = core::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
            pResource: core::mem::ManuallyDrop::new(Some(target.clone())),
            Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
            StateBefore: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            StateAfter: D3D12_RESOURCE_STATE_COPY_SOURCE,
        });
        list.ResourceBarrier(core::slice::from_ref(&barrier));
        let transition = core::mem::ManuallyDrop::into_inner(barrier.Anonymous.Transition);
        drop(core::mem::ManuallyDrop::into_inner(transition.pResource));
        list.CopyBufferRegion(&readback, 0, &target, 0, READ_BYTES as u64);
        list.Close()?;
        windows::core::Interface::cast(&list)?
    };
    // SAFETY: the list is closed and its resources are held here.
    let finished = unsafe {
        queue.ExecuteCommandLists(&[Some(commands)]);
        queue.Signal(&fence, 1).is_ok() && WaitForSingleObject(event.0, WAIT_MILLISECONDS) == WAIT_OBJECT_0
    };
    if !finished {
        core::mem::forget((queue, allocator, list, fence, event));
        core::mem::forget((heap, source, target, readback, root, pipeline));
        return Err(E_FAIL.into());
    }
    let mut mapped = core::ptr::null_mut();
    // SAFETY: the readback buffer holds READ_BYTES bytes and stays mapped below.
    unsafe { readback.Map(0, Some(&D3D12_RANGE { Begin: 0, End: READ_BYTES }), Some(&mut mapped))? };
    // SAFETY: as above; the data is u32 aligned.
    let answer = classify(unsafe { core::slice::from_raw_parts(mapped.cast::<u32>(), READ_BYTES / 4) });
    // SAFETY: mapped above, and nothing was written.
    unsafe { readback.Unmap(0, Some(&D3D12_RANGE::default())) };
    Ok(answer)
}
