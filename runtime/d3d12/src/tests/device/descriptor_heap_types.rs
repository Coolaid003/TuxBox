use core::ffi::c_void;
use core::ptr;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1};
use windows::core::{GUID, HRESULT, IUnknown, Interface};

/// The guest heap type the title creates for its unbounded sampler heap.
const GUEST_UNBOUNDED_SAMPLER_HEAP: D3D12_DESCRIPTOR_HEAP_TYPE = D3D12_DESCRIPTOR_HEAP_TYPE(4);

unsafe fn vtable_slot<F: Copy>(object: *mut c_void, slot: usize) -> F {
    let table = unsafe { *object.cast::<*const *const c_void>() };
    let func = unsafe { *table.add(slot) };
    unsafe { core::mem::transmute_copy(&func) }
}

fn find_hardware_adapter() -> Option<IDXGIAdapter1> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.ok()?;
    let mut index = 0u32;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(index) } {
        index += 1;
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if (desc.Flags & 2) != 0 {
            continue; // Skip a software adapter.
        }
        let mut native: Option<ID3D12Device> = None;
        if unsafe { D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut native) }.is_ok() && native.is_some() {
            return Some(adapter);
        }
    }
    None
}

#[test]
#[cfg_attr(miri, ignore = "calls CreateDXGIFactory1, which Miri cannot emulate")]
fn unbounded_sampler_guest_heap_uses_the_sampler_stride() {
    let Some(adapter) = find_hardware_adapter() else {
        return; // No hardware adapter available on this host.
    };

    let mut proxy_ptr = ptr::null_mut();
    // SAFETY: `adapter` is a live adapter, and the call writes the local output.
    let hr = unsafe { crate::device::create(adapter.as_raw(), ID3D12Device::IID, &mut proxy_ptr) };
    assert!(hr.is_ok(), "proxy device create failed: {hr:?}");
    // SAFETY: a successful call returns one owned reference.
    let _proxy = unsafe { IUnknown::from_raw(proxy_ptr) };

    type IncSizeFn = unsafe extern "system" fn(*mut c_void, D3D12_DESCRIPTOR_HEAP_TYPE) -> u32;
    type CreateDescHeapFn = unsafe extern "system" fn(
        *mut c_void,
        *const D3D12_DESCRIPTOR_HEAP_DESC,
        *const GUID,
        *mut *mut c_void,
    ) -> HRESULT;
    type GetDescFn =
        unsafe extern "system" fn(*mut c_void, *mut D3D12_DESCRIPTOR_HEAP_DESC) -> *mut D3D12_DESCRIPTOR_HEAP_DESC;

    let sampler_inc = unsafe { vtable_slot::<IncSizeFn>(proxy_ptr, 15)(proxy_ptr, D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER) };
    assert_ne!(sampler_inc, 0, "the sampler increment is zero");

    let guest_inc = unsafe { vtable_slot::<IncSizeFn>(proxy_ptr, 15)(proxy_ptr, GUEST_UNBOUNDED_SAMPLER_HEAP) };
    assert_ne!(guest_inc, 0, "the unbounded sampler heap reported no increment");
    assert_eq!(guest_inc, sampler_inc, "the unbounded sampler heap did not use the sampler stride");

    let desc = D3D12_DESCRIPTOR_HEAP_DESC {
        Type: GUEST_UNBOUNDED_SAMPLER_HEAP,
        NumDescriptors: 4,
        Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
        NodeMask: 1,
    };
    let mut heap_ptr = ptr::null_mut();
    let status = unsafe {
        vtable_slot::<CreateDescHeapFn>(proxy_ptr, 14)(proxy_ptr, &desc, &ID3D12DescriptorHeap::IID, &mut heap_ptr)
    };
    assert!(status.is_ok(), "creating an unbounded sampler heap failed: {status:?}");
    // SAFETY: a successful call returns one owned reference.
    let heap = unsafe { IUnknown::from_raw(heap_ptr) };

    let mut got = D3D12_DESCRIPTOR_HEAP_DESC::default();
    let returned = unsafe { vtable_slot::<GetDescFn>(heap.as_raw(), 8)(heap.as_raw(), &mut got) };
    assert_eq!(returned.cast_const(), core::ptr::from_ref(&got), "GetDesc did not write the caller's description");
    assert_eq!(got.Type, GUEST_UNBOUNDED_SAMPLER_HEAP, "the heap did not keep its guest type");

    // SAFETY: `proxy_ptr` is a live device proxy, so its native device is live.
    let native = unsafe { (*proxy_ptr.cast::<crate::device::Device>()).native.clone() };
    // SAFETY: `native` is a live device; the call only reads a constant.
    let native_inc = unsafe { native.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER) };
    assert_ne!(native_inc, 0, "the native sampler increment is zero");
}
