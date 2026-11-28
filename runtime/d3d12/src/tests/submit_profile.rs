use super::{Profile, Stage};

const SECOND: u64 = 1_000_000_000;

#[test]
fn window_reports_each_queue_stage_and_restarts() {
    let profile = Profile::default();
    assert_eq!(
        profile.take_window(SECOND),
        None,
        "the first call opens the window"
    );
    profile.batch_start(2, 3, SECOND);
    profile.record(2, Stage::Lock, 4_000_000);
    profile.record(2, Stage::Lock, 1_000_000);
    profile.record(2, Stage::Commit, 5_500_000_000);
    profile.batch_end(2, 2 * SECOND);
    profile.batch_start(2, 1, 3 * SECOND);
    assert_eq!(profile.take_window(5 * SECOND), None, "too early");
    let line = profile.take_window(6 * SECOND).expect("window is 5 s old");
    assert_eq!(
        line,
        [
            "submit profile 5.0s compute: lists=4 lock=2x/5.000ms/max4.000ms commit=1x/5500.000ms/max5500.000ms gap=1x/1000.000ms/max1000.000ms"
        ]
    );
    assert_eq!(
        profile.take_window(7 * SECOND),
        None,
        "one caller per window"
    );
    profile.record(0, Stage::Batch, 2_000_000);
    profile.record(3, Stage::Fence, 250_000);
    let lines = profile.take_window(12 * SECOND).expect("next window");
    assert_eq!(
        lines,
        [
            "submit profile 6.0s direct: lists=0 batch=1x/2.000ms/max2.000ms",
            "submit profile 6.0s copy: lists=0 fence=1x/0.250ms/max0.250ms",
        ]
    );
}
