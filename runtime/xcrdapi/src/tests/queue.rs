use super::merge_page_tokens;

#[test]
fn merge_prefers_live_fill_over_zero_snapshot() {
    let mut live = [0x81270];
    merge_page_tokens(&[0], &mut live);
    assert_eq!(live, [0x81270]);
}

#[test]
fn merge_replaces_stale_nonzero_token() {
    let mut live = [0x73c50];
    merge_page_tokens(&[0x72b00], &mut live);
    assert_eq!(live, [0x73c50]);
}

#[test]
fn merge_falls_back_to_snapshot_when_live_cleared() {
    let mut live = [0];
    merge_page_tokens(&[0x72b00], &mut live);
    assert_eq!(live, [0x72b00]);
}

#[test]
fn merge_handles_mixed_multi_page_array() {
    let mut live = [0x73c50, 0x73c60, 0, 0x72b20];
    merge_page_tokens(&[0x72b00, 0, 0x72b10, 0x72b20], &mut live);
    assert_eq!(live, [0x73c50, 0x73c60, 0x72b10, 0x72b20]);
}
