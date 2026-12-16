use super::monitor::{capture_stage_submitted, CaptureClock, ClockAction};
use std::time::{Duration, Instant};

#[test]
fn capture_clock_detects_whole_slot_steps_and_ignores_normal_boundaries() {
    let base = Instant::now();
    for step_ms in [-15_000, 15_000] {
        let mut clock = CaptureClock::default();
        let mut reported = None;
        let mut observe = |elapsed, wall| {
            clock.observe(base + Duration::from_millis(elapsed), wall, &mut reported)
        };
        assert!(matches!(observe(0, 29_990), ClockAction::Accept));
        assert!(matches!(observe(20, 30_010), ClockAction::Accept));
        let stepped = 30_030 + step_ms;
        assert!(matches!(observe(40, stepped), ClockAction::Restart));
        assert!(matches!(observe(60, stepped + 20), ClockAction::Wait));
        assert!(matches!(
            observe(15_010, stepped + 14_970),
            ClockAction::Aligned
        ));
        assert!(matches!(
            observe(15_030, stepped + 14_990),
            ClockAction::Accept
        ));
    }
}

#[test]
fn capture_clock_drops_queued_audio_and_does_not_apply_a_reported_step_twice() {
    let base = Instant::now();
    let start = base + Duration::from_millis(10);
    let complete = base + Duration::from_millis(20);
    let mut clock = CaptureClock::default();
    let mut reported = Some((start, complete));
    assert!(matches!(
        clock.observe(base, 15_005, &mut reported),
        ClockAction::Wait
    ));
    assert!(matches!(
        clock.observe(complete, 15_015, &mut reported),
        ClockAction::Restart
    ));
    assert!(reported.is_none());
    reported = Some((start, complete));
    assert!(matches!(
        clock.observe(complete + Duration::from_millis(1), 15_016, &mut reported),
        ClockAction::Wait
    ));
    assert!(reported.is_none());
}

#[test]
fn capture_queue_age_is_included_in_the_decode_deadline() {
    let now = Instant::now();
    assert_eq!(
        capture_stage_submitted(now, 25_000, 10_000),
        now - Duration::from_secs(15)
    );
    assert_eq!(capture_stage_submitted(now, 10_000, 25_000), now);
}
