use super::*;
use gpui::px;
use std::time::{Duration, Instant};

#[test]
fn redraws_follow_the_distance_a_tick_moves_on_screen() {
    // At twice the scale a one-minute plot moves ten pixels. Fifteen minutes moves under one.
    let short = Frame::Slide {
        span: 60,
        remaining: 1.0,
    };
    let long = Frame::Slide {
        span: 900,
        remaining: 1.0,
    };

    assert_eq!(short.delay(px(300.0), 2.0), Some(Duration::from_millis(40)));
    assert_eq!(long.delay(px(300.0), 2.0), Some(Duration::from_millis(400)));
    assert_eq!(Frame::Still.delay(px(300.0), 2.0), None);
}

#[test]
fn a_range_change_reveals_the_new_scale_without_sliding_an_old_peak() {
    // Narrow to a minute and check that only the emphasis changes during the transition.
    let start = Instant::now();
    let before = TimeWindow {
        first: 100,
        span: 900,
    };
    let after = TimeWindow {
        first: 940,
        span: 60,
    };

    let motion = Motion::between(before, after, start).unwrap();
    let first = motion.frame(start);

    assert_ne!(first, Frame::Still);
    assert_eq!(first.offset(px(480.0)), px(0.0));
    assert_eq!(
        motion.frame(start + Duration::from_millis(250)),
        Frame::Still
    );
}

#[test]
fn a_gap_skips_straight_to_the_new_reading() {
    // A missed tick leaves a gap instead of playing through the missing seconds.
    let before = TimeWindow {
        first: 100,
        span: 60,
    };
    let after = TimeWindow {
        first: 102,
        ..before
    };

    assert!(Motion::between(before, after, Instant::now()).is_none());
}

#[test]
fn a_live_tick_slides_one_second_of_the_axis_at_each_speed() {
    // Move one tick across four widths and check where an old peak stands halfway and at rest.
    let start = Instant::now();
    let before = TimeWindow {
        first: 100,
        span: 60,
    };
    let after = TimeWindow {
        first: 101,
        ..before
    };
    let motion = Motion::between(before, after, start).unwrap();

    let offsets = [2.0, 5.0, 10.0, 13.0].map(|speed| {
        let width = px(speed * 60.0);
        [0, 400, 800].map(|ms| {
            motion
                .frame(start + Duration::from_millis(ms))
                .offset(width)
        })
    });

    assert_eq!(
        offsets,
        [
            [px(2.0), px(1.0), px(0.0)],
            [px(5.0), px(2.5), px(0.0)],
            [px(10.0), px(5.0), px(0.0)],
            [px(13.0), px(6.5), px(0.0)],
        ]
    );
}
