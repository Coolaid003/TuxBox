use super::{Device, Out, compute, identity, rectangle, wrap_pageable};
use crate::proxy::check_output;
use core::{ffi::c_void, mem::ManuallyDrop};
use windows::Win32::Foundation::{E_INVALIDARG, E_NOTIMPL};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{GUID, HRESULT, Interface};

// Frosty's device slot 60 takes a graphics descriptor and an extension array
// before the IID/output pair (retail call at RVA 0x5759a60).
/// # Safety
///
/// The proxy contract (`proxy` module docs).
pub(super) unsafe extern "system" fn create_pipeline(
    this: &Device,
    desc: *const D3D12_GRAPHICS_PIPELINE_STATE_DESC,
    extension_count: u32,
    _extensions: *const c_void,
    iid: *const GUID,
    out: Out,
) -> HRESULT {
    let started = std::time::Instant::now();
    // The progress panel counts one pipeline per call from the title.
    let building = crate::progress::building();
    crate::failures::begin();
    // SAFETY: a non-null guest descriptor is readable for this call.
    if let Some(desc) = unsafe { desc.as_ref() } {
        for (name, code) in [("VS", &desc.VS), ("PS", &desc.PS), ("DS", &desc.DS), ("HS", &desc.HS), ("GS", &desc.GS)] {
            crate::failures::stage(name, code.pShaderBytecode.cast(), code.BytecodeLength);
        }
    }
    // SAFETY: the arguments are passed through unchanged.
    let status = unsafe { create_pipeline_inner(this, desc, extension_count, _extensions, iid, out) };
    building.finish(status.is_ok());
    // SAFETY: the guest shaders noted above stay readable for this whole call.
    unsafe { super::record_pipeline("slot60", status, started) };
    status
}

/// # Safety
///
/// The proxy contract (`proxy` module docs), for the slot that calls this.
unsafe fn create_pipeline_inner(
    this: &Device,
    desc: *const D3D12_GRAPHICS_PIPELINE_STATE_DESC,
    extension_count: u32,
    _extensions: *const c_void,
    iid: *const GUID,
    out: Out,
) -> HRESULT {
    // SAFETY: `iid` and `out` are null or valid (the proxy contract), as `check_output` requires.
    let checked = unsafe { check_output::<ID3D12PipelineState>(iid, out) };
    if checked.is_err() {
        return checked;
    }
    // SAFETY: `desc` is null or the title's pipeline description (the proxy contract).
    let Some(desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    if extension_count != 0 || desc.CachedPSO.CachedBlobSizeInBytes != 0 {
        return E_NOTIMPL;
    }
    if desc.VS.pShaderBytecode.is_null() || desc.VS.BytecodeLength == 0 {
        return E_INVALIDARG;
    }
    let guest_root = desc
        .pRootSignature
        .as_ref()
        .map_or(core::ptr::null_mut(), Interface::as_raw);
    // SAFETY: `guest_root` is null or a live guest root signature (the proxy contract), and the identity is
    // this device's.
    let root = match unsafe { compute::root_signature(guest_root, identity(this).as_raw()) } {
        Ok(root) => root,
        Err(error) => return error,
    };
    // The descriptor borrows its shader blobs, layout arrays and root signature
    // for this synchronous call. Replace its guest pointer without taking a
    // reference on the guest object. Release only the new native reference.
    // SAFETY: `desc` is a valid description; the copy's root signature is replaced below without releasing
    // the title's, since `pRootSignature` is `ManuallyDrop`.
    let mut native_desc = unsafe { core::ptr::read(desc) };
    native_desc.pRootSignature = ManuallyDrop::new(root.cloned());
    super::format::host_targets(&mut native_desc.RTVFormats, &mut native_desc.DSVFormat);
    let count = (native_desc.NumRenderTargets as usize).min(8);
    if let Some(blend) = super::format::host_blend(&native_desc.BlendState, &native_desc.RTVFormats[..count]) {
        native_desc.BlendState = blend;
    }
    let label = graphics_label(desc);
    let native = if native_desc.PrimitiveTopologyType.0 == rectangle::PIPELINE_TYPE {
        // SAFETY: `native_desc` borrows the title's live shader blobs and layout arrays for this synchronous
        // call (the proxy contract), as `create_pipeline` requires.
        crate::big_stack::run_logged(&label, || unsafe { rectangle::create_pipeline(&this.native, &mut native_desc) })
    } else {
        // SAFETY: `native_desc` borrows the title's live shader blobs and layout arrays for this call (the
        // proxy contract), and its root signature is a live clone.
        crate::big_stack::run_logged(&label, || unsafe {
            this.native
                .CreateGraphicsPipelineState::<ID3D12PipelineState>(&native_desc)
        })
    };
    // SAFETY: the cloned native root signature is dropped once, after creation.
    unsafe { ManuallyDrop::drop(&mut native_desc.pRootSignature) };
    let mut state = compute::PipelineData::default();
    state.trace_name = crate::diagnostics::gpu_trace::name(&label);
    if super::fallback::skipping() {
        let sources: Vec<String> = [&desc.VS, &desc.PS, &desc.DS, &desc.HS, &desc.GS]
            .into_iter()
            .filter_map(shader_digest)
            .collect();
        if let Some(source) = super::fallback::skipped_stage(&sources) {
            state.skip_draws = true;
            crate::diagnostics::log(&format!(
                "{label}: draws left out, {} named in TUXBOX_SKIP_SHADERS",
                &source[..8.min(source.len())]
            ));
        }
    }
    // SAFETY: `PIPELINE` is the table for pipeline proxies with this state, and `out` was checked above (the
    // proxy contract).
    unsafe {
        wrap_pageable(
            native,
            &compute::PIPELINE,
            this,
            state,
            out,
        )
    }
}

fn graphics_label(desc: &D3D12_GRAPHICS_PIPELINE_STATE_DESC) -> String {
    let mut label = String::from("graphics");
    let Some(vertex) = shader_prefix(&desc.VS) else { return label };
    label = format!("VS {vertex}");
    if let Some(pixel) = shader_prefix(&desc.PS) {
        label = format!("VS {vertex} PS {pixel}");
    }
    label
}

fn shader_prefix(code: &D3D12_SHADER_BYTECODE) -> Option<String> {
    shader_digest(code).map(|hash| hash[..8].to_string())
}

fn shader_digest(code: &D3D12_SHADER_BYTECODE) -> Option<String> {
    if code.pShaderBytecode.is_null() || code.BytecodeLength == 0 {
        return None;
    }
    // SAFETY: the guest retains this bytecode until CreatePipelineState returns.
    let bytes = unsafe { core::slice::from_raw_parts(code.pShaderBytecode.cast::<u8>(), code.BytecodeLength) };
    super::shader_cache::source_digest(bytes)
}
