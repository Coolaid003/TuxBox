use super::*;

#[test]
fn a_live_allocation_is_counted() {
    let bytes = 64 << 20;
    let block = vec![1u8; bytes];
    // Other test threads allocate and free too; only this bound always holds.
    assert!(held() >= bytes, "{}", held());
    assert_eq!(block.len(), bytes);
}
