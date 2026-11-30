use super::*;
use tuxbox_dxbc::rootsig::RootParam;

fn mirror(ranges: Vec<RootRange>) -> RootSig {
    RootSig {
        version: 2,
        flags: 0,
        params: vec![RootParam { visibility: 5, kind: RootParamKind::Table(ranges) }],
        num_static_samplers: 0,
        static_samplers: Vec::new(),
    }
}

fn range(kind: u32, first: u32, space: u32, count: u32, offset: u32) -> RootRange {
    RootRange { range_type: kind, num: count, base_register: first, space, offset_in_table: offset }
}

#[test]
fn refinement_requires_a_well_formed_portable_pixel_container() {
    let mut bytes = b"DXBC".to_vec();
    bytes.extend([0u8; 20]);
    for word in [72u32, 1, 36] {
        bytes.extend(word.to_le_bytes());
    }
    bytes.extend(b"DXIL");
    for word in [28u32, 0x60, 7, u32::from_le_bytes(*b"DXIL"), 0x100, 16, 4] {
        bytes.extend(word.to_le_bytes());
    }
    bytes.extend(b"BC\xc0\xde");
    assert!(super::super::shader_cache::portable_pixel(&bytes));
    let mut compute = bytes.clone();
    compute[44..48].copy_from_slice(&0x50060u32.to_le_bytes());
    assert!(!super::super::shader_cache::portable_pixel(&compute));
    bytes[68..72].copy_from_slice(b"NOBC");
    assert!(!super::super::shader_cache::portable_pixel(&bytes));
    assert!(!super::super::shader_cache::portable_pixel(&bytes[..68]));
}

#[test]
fn a_resource_free_pixel_stage_consumes_none_of_a_wide_mirror() {
    let root = mirror(vec![range(0, 0, 1, 9, 0)]);
    assert_eq!(pixel_mirror_accesses(&root, &[(0, 1)], &[]), Some(vec![(0, Vec::new())]));
}

#[test]
fn sparse_pixel_accesses_do_not_consume_the_holes_between_them() {
    let root = mirror(vec![range(0, 0, 1, 9, 0)]);
    assert_eq!(
        pixel_mirror_accesses(&root, &[(0, 1)], &[[4, 1, 2, 2], [3, 1, 8, 8]]),
        Some(vec![(0, vec![(0, 2..3), (0, 8..9)])])
    );
}

#[test]
fn arrays_intersect_register_spaces_classes_and_appended_range_offsets() {
    let root = mirror(vec![range(0, 4, 2, 3, 2), range(2, 8, 2, 4, u32::MAX), range(1, 4, 2, 2, 12)]);
    assert_eq!(
        pixel_mirror_accesses(&root, &[(0, 1)], &[[4, 2, 3, 5], [2, 2, 9, 10], [6, 2, 5, 6], [4, 3, 4, 6]]),
        Some(vec![(0, vec![(0, 2..4), (1, 13..14), (2, 6..8)])])
    );
}

#[test]
fn unrelated_and_sampler_resources_do_not_expand_a_resource_mirror() {
    let root = mirror(vec![range(0, 0, 1, 9, 0)]);
    assert_eq!(
        pixel_mirror_accesses(&root, &[(0, 1)], &[[1, 1, 0, 0], [4, 2, 0, 8], [4, 1, 10, 20]]),
        Some(vec![(0, Vec::new())])
    );
}

#[test]
fn unknown_or_inverted_resource_metadata_does_not_replace_conservative_spans() {
    let root = mirror(vec![range(0, 0, 1, 9, 0)]);
    for resources in [[[99, 1, 0, 0]], [[4, 1, 8, 2]], [[1, 1, 8, 2]]] {
        assert!(pixel_mirror_accesses(&root, &[(0, 1)], &resources).is_none());
    }
}

#[test]
fn invalid_mirror_parameters_do_not_look_resource_free() {
    let mut root = mirror(vec![range(0, 0, 1, 9, 0)]);
    assert!(pixel_mirror_accesses(&root, &[(1, 1)], &[]).is_none());
    root.params[0].visibility = 7;
    assert!(pixel_mirror_accesses(&root, &[(0, 1)], &[]).is_none());
    root.params[0].visibility = 0;
    root.params[0].kind = RootParamKind::Descriptor { kind: 3, register: 0, space: 1 };
    assert!(pixel_mirror_accesses(&root, &[(0, 1)], &[]).is_none());
}

#[test]
fn unbounded_overflowing_or_unknown_ranges_stay_conservative_even_without_resources() {
    for ranges in [
        vec![range(0, 0, 1, u32::MAX, 0)],
        vec![range(0, u32::MAX, 1, 2, 0)],
        vec![range(0, 0, 1, 9, u32::MAX - 4)],
        vec![range(3, 0, 1, 9, 0)],
    ] {
        assert!(pixel_mirror_accesses(&mirror(ranges), &[(0, 1)], &[]).is_none());
    }
}

#[test]
fn duplicate_resource_rows_do_not_duplicate_materialization() {
    let root = mirror(vec![range(0, 0, 1, 9, 0)]);
    assert_eq!(
        pixel_mirror_accesses(&root, &[(0, 1)], &[[4, 1, 2, 2], [4, 1, 2, 2]]),
        Some(vec![(0, vec![(0, 2..3)])])
    );
}
