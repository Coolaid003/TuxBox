//! A reflected ray dispatch consumes the TLAS named at its place in the queue.
//! Keep its command and other root arguments at recording, then emit one native
//! command list between its prefix and suffix once the scene builders have run
//! through submission preparation.
use super::{
    List, Recording,
    compute_bindings::{Argument, SceneCheck},
    recording::Predication,
};
use std::{collections::BTreeMap, sync::Arc};
use windows::Win32::Foundation::{E_INVALIDARG, E_OUTOFMEMORY};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Result;

pub(super) enum Call {
    Direct([u32; 3]),
    Indirect {
        signature: ID3D12CommandSignature,
        max_count: u32,
        arguments: ID3D12Resource,
        offset: u64,
        count: Option<ID3D12Resource>,
        count_offset: u64,
    },
}

pub(super) struct Bindings {
    pub(super) root: ID3D12RootSignature,
    pub(super) first_scene: u32,
    pub(super) bvh: Option<(u32, [ID3D12Resource; 2])>,
    pub(super) pipeline: ID3D12PipelineState,
    pub(super) trace_name: Option<Arc<str>>,
    pub(super) null_usage: Option<Arc<crate::diagnostics::null_usage::Tag>>,
    pub(super) heaps: Vec<Option<ID3D12DescriptorHeap>>,
    pub(super) arguments: BTreeMap<u32, Argument>,
    pub(super) tables: Vec<Option<D3D12_GPU_DESCRIPTOR_HANDLE>>,
    pub(super) bitmap: Option<(u32, u64)>,
    pub(super) strides: Option<(u32, u64)>,
    pub(super) index_map: Option<(u32, u64)>,
}

pub(super) struct Dispatch {
    pub(super) bindings: Bindings,
    pub(super) call: Call,
    pub(super) inputs: SceneCheck,
    pub(super) predication: Option<Predication>,
}

/// Immutable native work for one queue submission, retired when its fence fires.
#[derive(Default)]
pub(super) struct Batch {
    pub(super) lists: Vec<ID3D12CommandList>,
    allocator: Option<ID3D12CommandAllocator>,
    bindings: Vec<Arc<Dispatch>>,
    resources: Vec<ID3D12Resource>,
}

impl Batch {
    pub(super) fn record(
        &mut self,
        guest: &List,
        state: &Recording,
        command: &Arc<Dispatch>,
    ) -> Result<()> {
        let inputs = command.inputs.for_dispatch(guest)?;
        let mut device: Option<ID3D12Device> = None;
        unsafe { guest.native.GetDevice(&mut device)? };
        let device = device.ok_or(E_INVALIDARG)?;
        // Guest lists in the batch all match the queue type. Each re-execution
        // gets new command memory, even if an earlier submission is in flight.
        if self.allocator.is_none() {
            self.allocator = Some(unsafe { device.CreateCommandAllocator(state.list_type)? });
        }
        self.lists.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        self.bindings.try_reserve(1).map_err(|_| E_OUTOFMEMORY)?;
        self.resources
            .try_reserve(inputs.scenes.len() + 2)
            .map_err(|_| E_OUTOFMEMORY)?;
        let args = &command.bindings;
        let list: ID3D12GraphicsCommandList = unsafe {
            device.CreateCommandList(
                0,
                state.list_type,
                self.allocator.as_ref().ok_or(E_INVALIDARG)?,
                &args.pipeline,
            )?
        };
        unsafe {
            list.SetDescriptorHeaps(&args.heaps);
            list.SetComputeRootSignature(&args.root);
            super::compute_bindings::Bindings::apply_arguments(
                &args.arguments,
                &list,
                &args.tables,
            );
            for (i, (_, va)) in inputs
                .scenes
                .iter()
                .chain(inputs.geometry.iter().flatten())
                .enumerate()
            {
                list.SetComputeRootShaderResourceView(args.first_scene + i as u32, *va);
            }
            if let Some((slot, [nodes, bases])) = &args.bvh {
                list.SetComputeRootShaderResourceView(*slot, nodes.GetGPUVirtualAddress());
                list.SetComputeRootConstantBufferView(*slot + 1, bases.GetGPUVirtualAddress());
            }
            if let Some((slot, va)) = args.bitmap {
                list.SetComputeRootUnorderedAccessView(slot, va);
            }
            for (slot, va) in [args.strides, args.index_map].into_iter().flatten() {
                list.SetComputeRootShaderResourceView(slot, va);
            }
            if let Some(pred) = &command.predication {
                list.SetPredication(&pred.resource, pred.offset, pred.operation);
            }
            let owner = core::ptr::from_ref(guest).addr();
            crate::diagnostics::gpu_trace::around(
                &list,
                owner,
                "dispatch",
                args.trace_name.as_ref(),
                || match &command.call {
                    Call::Direct([x, y, z]) => {
                        list.Dispatch(*x, *y, *z);
                        if let Some(tag) = &args.null_usage {
                            crate::diagnostics::display::sample_null_dispatch(tag, [*x, *y, *z]);
                        }
                    }
                    Call::Indirect {
                        signature,
                        max_count,
                        arguments,
                        offset,
                        count,
                        count_offset,
                    } => {
                        list.ExecuteIndirect(
                            signature,
                            *max_count,
                            arguments,
                            *offset,
                            count.as_ref(),
                            *count_offset,
                        );
                    }
                },
            );
            if let Some(tag) = &args.null_usage {
                crate::diagnostics::display::record_null(tag, false);
            }
            list.Close()?;
        }
        self.resources.extend(
            inputs
                .scenes
                .into_iter()
                .chain(inputs.geometry.into_iter().flatten())
                .map(|(resource, _)| resource),
        );
        self.bindings.push(command.clone());
        self.lists.push(list.into());
        Ok(())
    }
}
