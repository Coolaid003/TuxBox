use super::*;

fn placed(offset: u64) -> Placed {
    Placed { offset, header: [0; 64] }
}

#[test]
fn places_start_after_the_empty_scene_and_step_by_256() {
    let mut places = Places::new(1 << 20);
    assert_eq!(places.take(64, 0), Some(512));
    assert_eq!(places.take(257, 0), Some(768));
    assert_eq!(places.take(256, 0), Some(1280));
    assert_eq!(places.take(1, 0), Some(1536));
    assert_eq!(places.next, 1792);
    assert_eq!(places.held(), 1280);
}

#[test]
fn what_does_not_fit_takes_no_place() {
    let mut places = Places::new(1024);
    assert_eq!(places.take(0, 0), None);
    assert_eq!(places.take(513, 0), None);
    assert_eq!(places, Places { next: 512, bytes: 1024, free: BTreeMap::new(), resting: VecDeque::new() });
    // The last bytes of the buffer can be used to the end.
    assert_eq!(places.take(512, 0), Some(512));
    assert_eq!(places.take(1, 0), None);
    assert_eq!(places.take(u64::MAX, 0), None);
    // A buffer that is not made has no place at all.
    assert_eq!(Places::new(0).take(1, 0), None);
}

#[test]
fn a_walk_addresses_the_buffer_in_32_bits() {
    let mut places = Places::new(8 << 30);
    assert_eq!(places.bytes, 4 << 30);
    assert_eq!(places.take((4 << 30) - 512, 0), Some(512));
    assert_eq!(places.take(1, 0), None);
}

#[test]
fn the_empty_scene_lies_before_the_first_place() {
    assert!(
        u64::from(EMPTY_SCENE) + 64 <= FIRST
            && u64::from(EMPTY_SCENE).is_multiple_of(STEP)
            && FIRST.is_multiple_of(STEP)
    );
}

#[test]
fn a_place_given_up_rests_before_it_is_taken_again() {
    let mut places = Places::new(1 << 20);
    let first = places.take(1000, 7).unwrap();
    let second = places.take(1000, 7).unwrap();
    places.give(first, 1000, 7);
    // A list recorded before the place was given up may still be read by the GPU.
    for now in 7..7 + REST {
        let other = places.take(1000, now).unwrap();
        assert!(other != first && other != second, "present {now}");
    }
    assert_eq!(places.take(1000, 7 + REST), Some(first));
}

#[test]
fn the_smallest_free_place_that_fits_is_taken() {
    let mut places = Places::new(1 << 20);
    let large = places.take(2048, 0).unwrap();
    let _between = places.take(256, 0).unwrap();
    let small = places.take(512, 0).unwrap();
    let last = places.take(256, 0).unwrap();
    places.give(large, 2048, 0);
    places.give(small, 512, 0);
    assert_eq!(places.take(300, REST), Some(small));
    // What is left of a larger place stays free.
    assert_eq!(places.take(1024, REST), Some(large));
    assert_eq!(places.take(1000, REST), Some(large + 1024));
    // With nothing free, a new place follows the last one.
    assert_eq!(places.take(1, REST), Some(last + 256));
}

#[test]
fn free_places_side_by_side_become_one() {
    let mut places = Places::new(1 << 20);
    let taken: Vec<u64> = (0..4).map(|_| places.take(256, 0).unwrap()).collect();
    // Given up out of order, the first three are one place.
    places.give(taken[1], 256, 0);
    places.give(taken[0], 256, 0);
    places.give(taken[2], 256, 0);
    assert_eq!(places.take(768, REST), Some(taken[0]));
    // The last place of all goes back to what was never used.
    places.give(taken[3], 256, REST);
    places.give(taken[0], 768, REST);
    assert_eq!(places.take(1, 2 * REST), Some(FIRST));
    assert_eq!((places.next, places.free.len(), places.held()), (FIRST + 256, 0, 256));
}

#[test]
fn a_buffer_written_again_every_frame_does_not_fill() {
    // A title builds its moving structures and its scenes again every frame.
    // With places never taken back, a buffer of 1,920 MiB was full after 45
    // frames of a run; here ten times the buffer is written. Miri interprets
    // every operation, so it is shown a fifth of the frames.
    let frames_written = if cfg!(miri) { 30 } else { 150u64 };
    let mut places = Places::new(64 << 20);
    let mut frames: VecDeque<Vec<(u64, u64)>> = VecDeque::new();
    let mut written = 0u64;
    for now in 0..frames_written {
        let mut frame: Vec<(u64, u64)> = Vec::new();
        for index in 0..25u64 {
            let bytes = 4_000 + (index * 7_919 + now * 104_729) % 360_000;
            let at = places
                .take(bytes, now)
                .unwrap_or_else(|| panic!("no place in frame {now} with {} bytes held", places.held()));
            let end = at + bytes;
            // Nothing taken or resting lies where the new place is.
            assert!(
                frames.iter().flatten().chain(&frame).all(|&(other, size)| end <= other || other + size <= at),
                "frame {now}"
            );
            assert!(places.resting.iter().all(|&(_, other, size)| end <= other || other + size <= at), "frame {now}");
            frame.push((at, bytes));
            written += bytes;
        }
        frames.push_back(frame);
        if frames.len() > 1 {
            for (at, bytes) in frames.pop_front().unwrap() {
                places.give(at, bytes, now);
            }
        }
    }
    assert!(written > frames_written / 15 * (64 << 20), "{written}");
    assert!(places.next <= 64 << 20);
}

#[test]
fn a_structure_built_again_at_its_address_gives_its_old_place_up() {
    let mut book = Book::new(1 << 20);
    let first = book.places.take(1000, 0).unwrap();
    book.name(&[0x1000], placed(first), 1000, 0);
    assert!(book.places.resting.is_empty());
    let second = book.places.take(1000, 1).unwrap();
    book.name(&[0x1000], placed(second), 1000, 1);
    assert_eq!(book.structures[&0x1000].offset, second);
    assert_eq!(book.places.resting, VecDeque::from([(1, first, 1024)]));
    assert_eq!(book.named.len(), 1);
    assert_eq!(book.places.take(1000, 1 + REST), Some(first));
}

#[test]
fn a_structure_named_at_two_addresses_keeps_its_place_until_both_are_gone() {
    let mut book = Book::new(1 << 20);
    let at = book.places.take(600, 0).unwrap();
    // The same address twice is one name.
    book.name(&[0x1000, 0x2000, 0x2000], placed(at), 600, 0);
    book.forget(0x1000, 3);
    // Forgetting what is not named changes nothing.
    book.forget(0x1000, 3);
    book.forget(0x3000, 3);
    assert!(book.places.resting.is_empty());
    book.forget(0x2000, 5);
    assert_eq!(book.places.resting, VecDeque::from([(5, at, 768)]));
    assert!(book.structures.is_empty() && book.named.is_empty());
}

#[test]
fn a_structure_no_address_names_gives_its_place_up_at_once() {
    let mut book = Book::new(1 << 20);
    let at = book.places.take(600, 2).unwrap();
    book.name(&[0], placed(at), 600, 2);
    assert_eq!(book.places.resting, VecDeque::from([(2, at, 768)]));
    assert!(book.structures.is_empty() && book.named.is_empty());
}

#[test]
fn a_scene_built_again_gives_its_old_place_up_and_so_does_a_block_of_offsets() {
    let mut book = Book::new(1 << 20);
    let first = book.places.take(640, 2).unwrap();
    book.scene(0x5000, first, 640, 2);
    assert!(book.places.resting.is_empty());
    let second = book.places.take(700, 3).unwrap();
    book.scene(0x5000, second, 700, 3);
    assert_eq!(book.scenes[&0x5000], (second, 700));
    assert_eq!(book.places.resting, VecDeque::from([(3, first, 768)]));
    let (block, next) = (book.places.take(256, 3).unwrap(), book.places.take(256, 4).unwrap());
    book.block([1; SCENES], block, 3);
    book.block([2; SCENES], next, 4);
    assert_eq!(book.offsets, Some(([2; SCENES], next)));
    assert_eq!(book.places.resting.back(), Some(&(4, block, 256)));
    // A scene that could not be written again is no longer seen: the one
    // before it names structures that may be replaced.
    book.drop_scene(0x5000, 6);
    assert!(book.scenes.is_empty());
    assert_eq!(book.places.resting.back(), Some(&(6, second, 768)));
}

#[test]
fn a_structure_is_found_by_each_address_it_is_named_at() {
    let heap = ConsoleHeap::default();
    assert!(heap.placed(0x1000).is_none());
    heap.name(&[0x1000, 0, 0x2000], Placed { offset: 0x300, header: [7; 64] });
    assert_eq!(heap.placed(0x1000).map(|placed| placed.offset), Some(0x300));
    assert_eq!(heap.placed(0x2000).map(|placed| placed.header), Some([7; 64]));
    // Address zero names nothing.
    assert!(heap.placed(0).is_none());
    assert_eq!(heap.totals(), (2, 0, 0));
    assert_eq!(heap.scene_at(0x1000), None);
    heap.forget(0x1000);
    assert!(heap.placed(0x1000).is_none() && heap.placed(0x2000).is_some());
}
