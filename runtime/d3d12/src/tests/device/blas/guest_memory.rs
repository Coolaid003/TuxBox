use super::*;

fn extents(entries: &[(u64, u64)]) -> BTreeMap<u64, u64> {
    entries.iter().copied().collect()
}

#[test]
fn a_structure_over_older_ones_releases_only_those_it_covers() {
    let reserved = extents(&[(0x1000, 0x200), (0x1200, 0x100), (0x1400, 0x400), (0x2000, 0x100)]);
    // Ends inside the third structure, which starts before the new end.
    assert_eq!(overlapping(&reserved, 0x1100, 0x380), vec![0x1000, 0x1200, 0x1400]);
}

#[test]
fn adjacent_structures_stay_live() {
    let reserved = extents(&[(0x1000, 0x100), (0x1200, 0x100)]);
    assert!(overlapping(&reserved, 0x1100, 0x100).is_empty());
}

#[test]
fn a_rebuild_at_the_same_address_is_not_an_overlap() {
    let reserved = extents(&[(0x1000, 0x100)]);
    assert!(overlapping(&reserved, 0x1000, 0x400).is_empty());
}

#[test]
fn a_structure_inside_an_older_one_releases_it() {
    let reserved = extents(&[(0x1000, 0x1000)]);
    assert_eq!(overlapping(&reserved, 0x1800, 0x100), vec![0x1000]);
}

/// Two compacted copies, the second packed right after the first. The host's
/// size for a full build of the first is larger than the space between them.
#[test]
fn an_update_in_place_takes_no_more_than_the_structure_there() {
    let (first, second, full) = (0x1000, 0x9100, 0xd200);
    let mut reserved = extents(&[(first, 0x100), (second, 0x100)]);
    let extent = updated_extent(&reserved, first, full);
    assert!(overlapping(&reserved, first, extent).is_empty(), "the copy packed after it stays");
    // Nor does the updated structure reach the copy when that is updated.
    reserved.insert(first, extent);
    let extent = updated_extent(&reserved, second, full);
    assert!(overlapping(&reserved, second, extent).is_empty(), "the copy packed before it stays");
}

#[test]
fn an_update_in_place_of_a_full_build_keeps_its_extent() {
    let reserved = extents(&[(0x1000, 0x400), (0x1400, 0x100)]);
    assert_eq!(updated_extent(&reserved, 0x1000, 0x400), 0x400);
    // The host can ask for more than the title reserved, or for less.
    assert_eq!(updated_extent(&reserved, 0x1000, 0x500), 0x400);
    assert_eq!(updated_extent(&reserved, 0x1000, 0x300), 0x300);
}

#[test]
fn an_update_of_an_unknown_structure_is_bounded_by_a_full_build() {
    assert_eq!(updated_extent(&BTreeMap::new(), 0x1000, 0xd200), 0xd200);
}
