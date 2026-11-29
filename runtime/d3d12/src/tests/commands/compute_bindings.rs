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
    assert_eq!(paged_layout_gap(Some(&root(0x400))), Some("its root indexes the resource heap directly"));
    assert_eq!(paged_layout_gap(Some(&RootSource::new(&[1, 2, 3]))), Some("its root signature could not be parsed"));
    assert_eq!(paged_layout_gap(None), Some("no root signature was recorded for the pipeline"));
}

#[test]
fn a_paged_table_keeps_its_logical_base_without_a_selected_pipeline() {
    let mut bindings = Bindings::default();
    let logical = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: 0x1000_0060 };
    bindings.table::<true>(0, None, logical);
    let Argument::Table(table) = &bindings.compute_args[&0] else {
        panic!("table");
    };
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
    let Argument::Table(table) = &bindings.compute_args[&0] else {
        panic!("table");
    };
    assert!(table.native.is_none());
    assert_eq!(table.logical.ptr, logical.ptr);
}

#[test]
fn deferred_graphics_and_compute_tables_are_independent_and_clear_on_heap_change() {
    let mut bindings = Bindings::default();
    bindings.table::<true>(0, None, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: 0x1000_0060 });
    bindings.table::<false>(0, None, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: 0x1000_0040 });
    let Argument::Table(compute) = &bindings.compute_args[&0] else {
        panic!("table");
    };
    assert_eq!(compute.logical.ptr, 0x1000_0060);
    assert_eq!(bindings.graphics_tables[&0].logical.ptr, 0x1000_0040);
    assert!(compute.native.is_none() && bindings.graphics_tables[&0].native.is_none());
    bindings.heaps(&[None]);
    assert!(bindings.compute_args.is_empty() && bindings.graphics_tables.is_empty());
}

/// The sets after a program whose only table spans 40..48 of the heap 0..100:
/// what the batch counts as written where the views allow it, and what it only reads.
fn view_sets(
    indexed: bool,
    direct: bool,
    bitmap: bool,
    written: Option<Vec<std::ops::Range<usize>>>,
    table: Option<std::ops::Range<usize>>,
) -> std::result::Result<(Vec<std::ops::Range<usize>>, Vec<std::ops::Range<usize>>), TableRefusal> {
    let (mut reads, mut heap_reads) = (Vec::new(), Vec::new());
    ViewSets { reads: &mut reads, heap_reads: &mut heap_reads }.include(
        0..100,
        indexed,
        direct,
        bitmap,
        written,
        std::iter::once(table.ok_or_else(|| TableRefusal::check("the accessed view lies outside the heap"))),
    )?;
    Ok((reads, heap_reads))
}

#[test]
fn a_heap_write_bitmap_leaves_the_programs_table_views_written() {
    // The bitmap records stores through heap slots. A store through a table
    // descriptor sets no bit, with the index map or without it.
    let expected = (vec![40..48], vec![0..100]);
    assert_eq!(view_sets(false, true, true, None, Some(40..48)).unwrap(), expected);
    assert_eq!(view_sets(true, true, true, None, Some(40..48)).unwrap(), expected);
}

#[test]
fn known_written_views_are_the_only_ones_written() {
    let written = || Some(vec![42..44]);
    for bitmap in [false, true] {
        assert_eq!(view_sets(true, true, bitmap, written(), Some(40..48)).unwrap(), (vec![42..44], vec![0..100]));
    }
    assert_eq!(view_sets(true, true, false, Some(Vec::new()), Some(40..48)).unwrap(), (Vec::new(), vec![0..100]));
}

#[test]
fn an_untraced_program_without_a_bitmap_may_write_the_whole_heap() {
    assert_eq!(view_sets(true, true, false, None, Some(40..48)).unwrap(), (vec![0..100], Vec::new()));
}

#[test]
#[cfg_attr(miri, ignore = "calls GetErrorInfo, which Miri cannot emulate")]
fn a_table_outside_the_heap_is_refused_without_the_index_map_and_never_missed_with_it() {
    assert!(view_sets(false, true, true, None, None).is_err());
    assert_eq!(view_sets(true, true, true, None, None).unwrap().0, [0..100]);
}

#[test]
fn a_refused_reflected_table_names_the_check_that_failed() {
    let mut bindings = Bindings::default();
    bindings.table::<true>(1, None, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: 0x1000_0060 });
    bindings.table::<false>(0, None, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: 0x1000_0040 });
    bindings.buffer::<true>(2, BufferView::Srv(0x2000_0000));
    let refused = |slot| bound_table::<true>(&bindings.compute_args, &bindings.graphics_tables, slot).err().unwrap();

    assert!(bound_table::<true>(&bindings.compute_args, &bindings.graphics_tables, 1).is_ok());
    assert!(bound_table::<false>(&bindings.compute_args, &bindings.graphics_tables, 0).is_ok());

    // A slot the guest never bound, one it bound with a root descriptor, and
    // the graphics map's own missing slot keep separate reasons, so the skip
    // log still says which check refused the draw.
    let unbound = refused(3);
    let not_a_table = refused(2);
    let graphics_unbound = bound_table::<false>(&bindings.compute_args, &bindings.graphics_tables, 3).err().unwrap();
    assert_eq!(unbound.reason(), "slot was never bound");
    assert_eq!(graphics_unbound.reason(), "slot was never bound");
    assert_eq!(not_a_table.reason(), "root signature has no descriptor table");
    assert_ne!(unbound.reason(), not_a_table.reason());
    for refusal in [unbound, not_a_table, graphics_unbound] {
        assert_eq!(refusal.code(), E_INVALIDARG);
    }
}
