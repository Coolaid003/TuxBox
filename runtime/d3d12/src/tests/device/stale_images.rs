use super::*;

fn view(image: u64) -> Option<Named> {
    Some(Named { image, how: How::Created, from: 0, at: 1.0, evicted: false })
}

fn shadow() -> Shadow {
    let mut shadow = Shadow::default();
    for image in [1, 2] {
        shadow.images.insert(image, Image { what: format!("image {image}"), born: 1.0, ended: None });
    }
    shadow
}

#[test]
fn a_copy_outlives_the_rewrite_of_its_source() {
    let mut shadow = shadow();
    shadow.set(0x100, view(1));
    shadow.copy(0x1000, 0x100, 0x20, 1, How::Resident, 2.0);
    shadow.set(0x100, view(2));
    shadow.end(1, 3.0);
    let stale = shadow.stale();
    assert_eq!(stale.len(), 1);
    assert_eq!(stale[0].0, 1);
    assert_eq!(stale[0].1.len(), 1);
    assert_eq!((stale[0].1[0].0, stale[0].1[0].1.how, stale[0].1[0].1.from), (0x1000, How::Resident, 0x100));
}

#[test]
fn an_eviction_leaves_the_descriptor_and_a_rewrite_does_not() {
    let mut shadow = shadow();
    shadow.set(0x1000, view(1));
    shadow.evict(0x1000..0x1020);
    shadow.end(1, 3.0);
    assert!(shadow.stale()[0].1[0].1.evicted);
    shadow.copy(0x1000, 0x5000, 0x20, 1, How::Resident, 4.0);
    assert!(shadow.stale().is_empty());
}

#[test]
fn overlapping_copies_read_before_they_write() {
    let mut shadow = shadow();
    shadow.set(0x100, view(1));
    shadow.set(0x120, view(2));
    shadow.copy(0x120, 0x100, 0x20, 2, How::Copied, 2.0);
    assert_eq!(shadow.slots[&0x120].image, 1);
    assert_eq!(shadow.slots[&0x140].image, 2);
}

#[test]
fn a_slot_is_numbered_within_its_visible_heap() {
    let mut shadow = shadow();
    shadow.heaps.insert(0x1000, (0x20, 0x2000));
    assert_eq!(shadow.place(0x1040), Some(2));
    assert_eq!(shadow.place(0x2000), None);
    assert_eq!(shadow.place(0x800), None);
}
