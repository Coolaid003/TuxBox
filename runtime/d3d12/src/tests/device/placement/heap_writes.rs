use super::named;

const STRIDE: usize = 32;

/// A heap without an arena: guest slot n is position n.
fn same(_: usize, slot: u32) -> Option<u32> {
    Some(slot)
}

#[test]
fn a_slot_names_the_view_at_its_handle_in_each_heap() {
    let heap = 0x1000..0x1000 + 16 * STRIDE;
    let other = 0x9000..0x9000 + 4 * STRIDE;
    let candidates = [(0x1000 + 3 * STRIDE, 'a'), (0x1000 + 5 * STRIDE, 'b'), (0x9000 + 3 * STRIDE, 'c')];
    let heaps = [(heap, STRIDE), (other, STRIDE)];
    // Slot 3 is a view in both heaps; slot 5 only in the first.
    assert_eq!(named(false, &[3], &heaps, same, &candidates), [&'a', &'c']);
    assert_eq!(named(false, &[5, 5], &heaps, same, &candidates), [&'b']);
    // A slot past a heap's end names nothing there, nor does a slot with no writable view.
    assert!(named(false, &[9, 40], &heaps, same, &candidates).is_empty());
    assert!(named(false, &[], &heaps, same, &candidates).is_empty());
}

#[test]
fn an_unknown_slot_names_every_candidate() {
    let candidates = [(0x1000, 'a'), (0x1020, 'b')];
    assert_eq!(named(true, &[], &[(0x1000..0x1040, STRIDE)], same, &candidates), [&'a', &'b']);
}

#[test]
fn an_arena_places_guest_slots_at_their_resident_slots() {
    // Guest slots 100 and 101 became resident slots 0 and 1; slot 7 has none.
    let resident = |_: usize, slot: u32| match slot {
        100 => Some(0),
        101 => Some(1),
        _ => None,
    };
    let heap = [(0x1000..0x1000 + 64 * STRIDE, STRIDE)];
    let candidates = [(0x1000, 'a'), (0x1000 + STRIDE, 'b')];
    assert_eq!(named(false, &[100], &heap, resident, &candidates), [&'a']);
    assert_eq!(named(false, &[101, 7], &heap, resident, &candidates), [&'b']);
    // Read as heap positions, the guest slots name nothing in a 64-slot range.
    assert!(named(false, &[100, 101], &heap, same, &candidates).is_empty());
}
