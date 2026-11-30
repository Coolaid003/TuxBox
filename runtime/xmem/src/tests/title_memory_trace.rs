//! Pins the line `TUXBOX_TRACE_XMEM` prints so it cannot drift silently.
use super::*;

#[test]
fn trace_line_reports_the_title_budget_fields() {
    let snapshot = Snapshot {
        limit: 13_958_643_712,
        used: 2_147_483_648,
        peak: 3_221_225_472,
        gpu_limit: 10_737_418_240,
        gpu_used: 1_073_741_824,
        physical_pages: 4096,
    };
    assert_eq!(
        trace_line(0x2000_0001, snapshot),
        "xmem: budget selector=0x20000001 limit=13958643712 used=2147483648 \
         peak=3221225472 physical_pages=4096"
    );
}

#[test]
fn trace_line_reports_a_zero_ledger() {
    let snapshot = Snapshot { limit: LIMIT, used: 0, peak: 0, gpu_limit: GPU_LIMIT, gpu_used: 0, physical_pages: 0 };
    assert_eq!(trace_line(0x2, snapshot), "xmem: budget selector=0x2 limit=13958643712 used=0 peak=0 physical_pages=0");
}
