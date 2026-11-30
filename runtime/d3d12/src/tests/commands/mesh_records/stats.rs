use super::*;

const ONES: u32 = u32::MAX;

#[test]
fn records_fall_into_their_buckets() {
    let mut stats = Stats::default();
    let xs = [0, 1, 64, 65, 1024, 1025, 65_535, 65_536, ONES - 1, ONES];
    for x in xs {
        stats.add(1, None, &[x, 1, 1], 12);
    }
    assert_eq!(stats.x, [1, 2, 2, 2, 2, 1]);
    assert_eq!(stats.max_x, ONES - 1);
    assert_eq!((stats.y, stats.z), ([0, 10, 0], [0, 10, 0]));
    assert_eq!((stats.over, stats.empty_yz, stats.not_ones), (3, 0, 0));
    assert_eq!(stats.first.len(), FIRST);
    assert_eq!(stats.first_odd, Some(vec![65_536, 1, 1]));
}

#[test]
fn the_count_limits_the_records_used() {
    let mut stats = Stats::default();
    let words = [1593, 0, 0, 7, ONES, ONES, ONES, ONES];
    // One record used: the unfilled one after it is not read.
    stats.add(2, Some(1), &words, 16);
    assert_eq!((stats.records, stats.empty_yz, stats.over), (1, 1, 0));
    assert_eq!(stats.first, vec![vec![1593, 0, 0, 7]]);
    // Without a count buffer both are, and a count above the most is clamped.
    stats.add(2, None, &words, 16);
    stats.add(2, Some(9), &words, 16);
    assert_eq!((stats.records, stats.all_ones, stats.over), (5, 2, 2));
    assert_eq!((stats.counted, stats.counts), (2, Some((1, 9))));
    // Nothing used is nothing read.
    stats.add(2, Some(0), &words, 16);
    assert_eq!((stats.records, stats.executions, stats.clipped), (5, 4, 0));
}

#[test]
fn records_past_the_copied_ones_are_counted_as_clipped() {
    let mut stats = Stats::default();
    stats.add(1000, None, &[1, 1, 1, 2, 1, 1], 12);
    assert_eq!((stats.records, stats.clipped), (1000, 998));
}

#[test]
fn the_group_total_is_a_limit_too() {
    assert!(!over([65_535, 1, 1]));
    assert!(over([65_536, 1, 1]));
    assert!(!over([2048, 2048, 1]));
    assert!(over([2048, 2049, 1]));
    assert!(over([ONES; 3]));
    assert!(!over([0, 65_535, 65_535]));
    // Drawing nothing is odd only when X asked for something.
    assert!(odd([1593, 0, 0]));
    assert!(!odd([0, 1, 1]));
    assert!(!odd([0, 0, 0]));
}

#[test]
fn only_a_new_kind_of_value_is_news() {
    let mut stats = Stats::default();
    assert!(stats.add(1, None, &[5, 1, 1], 12));
    assert!(!stats.add(1, None, &[6, 1, 1], 12));
    assert!(stats.add(1, None, &[0, 1, 1], 12));
    assert!(stats.add(1, None, &[5, 0, 1], 12));
    assert!(!stats.add(1, None, &[0, 1, 1], 12));
}

#[test]
fn totals_add_up() {
    let mut one = Stats::default();
    one.add(1, Some(1), &[5, 1, 1], 12);
    let mut two = Stats::default();
    two.add(1, Some(3), &[70_000, 0, 2], 12);
    let mut all = Stats::default();
    all.merge(&one);
    all.merge(&two);
    assert_eq!((all.executions, all.records, all.counts), (2, 2, Some((1, 3))));
    assert_eq!((all.x, all.y, all.z), ([0, 1, 0, 0, 1, 0], [1, 1, 0], [0, 1, 1]));
    assert_eq!((all.max_x, all.over), (70_000, 1));
}

#[test]
fn lines_are_short_and_say_what_was_seen() {
    let mut stats = Stats::default();
    stats.add(2, Some(2), &[1593, 0, 0, ONES, ONES, ONES], 12);
    let lines = stats.lines();
    assert!(lines.iter().all(|line| line.len() < 180), "{lines:?}");
    assert_eq!(lines[0], "execs=1 records=2 count-buffer=1 (2..2) unread=0 clipped=0");
    assert_eq!(
        lines[1],
        "X 0:0 1-64:0 65-1024:0 1025-65535:1 >65535:0 ones:1 max=1593 | Y 0:1 1:0 other:1 | Z 0:1 1:0 other:1"
    );
    assert_eq!(lines[2], "over-limit=1 (all ones 1) Y-or-Z-0=1 YZ-not-1=1");
    assert_eq!(lines[3], "first (1593,0,0) (ones,ones,ones)");
    assert_eq!(lines[4], "first odd (1593,0,0)");
}
