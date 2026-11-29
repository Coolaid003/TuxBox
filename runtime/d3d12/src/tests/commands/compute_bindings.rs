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
fn a_refused_table_skips_work_until_its_slot_is_set_again() {
    let mut bindings = Bindings::default();
    bindings.refuse_table::<false>(2);
    assert!(bindings.has_refused_table::<false>());
    assert!(!bindings.has_refused_table::<true>());
    let handle = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: 0x1000 };
    bindings.table::<false>(3, handle, handle);
    assert!(bindings.has_refused_table::<false>(), "another slot does not clear it");
    bindings.table::<false>(2, handle, handle);
    assert!(!bindings.has_refused_table::<false>());
}

#[test]
fn new_descriptor_heaps_clear_refused_tables() {
    let mut bindings = Bindings::default();
    bindings.refuse_table::<false>(2);
    bindings.refuse_table::<true>(0);
    bindings.heaps(&[None]);
    assert!(!bindings.has_refused_table::<false>());
    assert!(!bindings.has_refused_table::<true>());
}
