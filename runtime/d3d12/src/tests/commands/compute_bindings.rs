use super::*;

#[path = "scene_publication.rs"]
mod scene_publication;

/// A version 1.0 RTS0 with one table of four SRVs and the given flags.
fn root(flags: u32) -> RootSource {
    let words: [u32; 16] = [
        1, 1, 24, 0, 0, flags, // version, parameters at 24, no samplers, flags
        0, 0, 36, // parameter 0: a table for every stage, at 36
        1, 44, // one range, at 44
        0, 4, 0, 0, 0, // SRVs t0-t3 in space 0, from the table's first slot
    ];
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
    RootSource::new(&bytes)
}

#[test]
fn paged_layout_gap_names_why_a_root_is_not_paged() {
    assert_eq!(paged_layout_gap(Some(&root(0))), None);
    assert_eq!(
        paged_layout_gap(Some(&root(0x400))),
        Some("its root indexes the resource heap directly")
    );
    assert_eq!(
        paged_layout_gap(Some(&RootSource::new(&[1, 2, 3]))),
        Some("its root signature could not be parsed")
    );
    assert_eq!(paged_layout_gap(None), Some("no root signature was recorded for the pipeline"));
}

#[test]
fn a_paged_table_keeps_its_logical_base_without_a_selected_pipeline() {
    let mut bindings = Bindings::default();
    let logical = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: 0x1000_0060 };
    bindings.table::<true>(0, None, logical);
    let Argument::Table(table) = &bindings.compute_args[&0] else { panic!("table"); };
    assert!(table.native.is_none());
    assert_eq!(table.logical.ptr, logical.ptr);
    assert!(bindings.pipeline.is_none());
}

#[test]
fn rebinding_a_paged_table_discards_its_older_native_materialization() {
    let mut bindings = Bindings::default();
    let native = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: 0x2000_0000 };
    let logical = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: 0x1000_0060 };
    bindings.table::<true>(0, Some(native), logical);
    bindings.table::<true>(0, None, logical);
    let Argument::Table(table) = &bindings.compute_args[&0] else { panic!("table"); };
    assert!(table.native.is_none());
    assert_eq!(table.logical.ptr, logical.ptr);
}

#[test]
fn deferred_graphics_and_compute_tables_are_independent_and_clear_on_heap_change() {
    let mut bindings = Bindings::default();
    bindings.table::<true>(0, None, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: 0x1000_0060 });
    bindings.table::<false>(0, None, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: 0x1000_0040 });
    let Argument::Table(compute) = &bindings.compute_args[&0] else { panic!("table"); };
    assert_eq!(compute.logical.ptr, 0x1000_0060);
    assert_eq!(bindings.graphics_tables[&0].logical.ptr, 0x1000_0040);
    assert!(compute.native.is_none() && bindings.graphics_tables[&0].native.is_none());
    bindings.heaps(&[None]);
    assert!(bindings.compute_args.is_empty() && bindings.graphics_tables.is_empty());
}
