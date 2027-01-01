//! Goal: the edge charts share moves only for a reason its user can see.
//! Method: each test gives an edge what the page says of its charts, one frame after another, and
//! compares where it stands.
use std::time::Duration;

use super::drawing::Drawing;
use super::told::{Showing, Told};
use super::*;
use crate::charts::content::Name;
use crate::charts::content::tests::{panel_of, whole};
use crate::charts::picture::tests::spaces;

const WALL: u64 = 1_796_119_200;
/// A plot this wide has room for a point every second of a minute.
const WIDE: Pixels = px(600.0);

/// What a page of `span` seconds whose newest reading is of the second before `newest` says of its
/// charts at `now`, when the clock reads `newest`.
fn begin(motion: Motion, (now, newest): (Instant, u64), span: u64) -> Begin {
    Begin {
        now,
        wall: seconds_f64(newest),
        window: Some(TimeWindow {
            first: newest - span,
            span,
        }),
        read: newest - 2 * span..newest,
        stride_seconds: 1,
        read_every_seconds: 1,
        motion,
        picked: None,
        widths: BTreeMap::from([("wide".to_owned(), WIDE)]),
        layered: false,
        scale: 2.0,
    }
}

fn edge(last: Option<&Edge>, begin: &Begin) -> Edge {
    let window = begin.window.unwrap();
    let point = charts::plot_span_seconds(window.span, WIDE, begin.stride_seconds);
    Edge::of(last, begin, window, point).unwrap()
}

#[test]
fn charts_that_stop_stay_where_they_were() {
    // Goal: a pause and a press on a chart shift nothing. Method: stop the charts part way through
    // a second, and draw another frame a second later.
    let now = Instant::now();
    let gliding = edge(None, &begin(Motion::Glides, (now, WALL), 60));
    let later = now + Duration::from_millis(400);
    let stood = gliding.right(later);

    let stops = edge(Some(&gliding), &begin(Motion::Stands, (later, WALL), 60));
    let next = now + Duration::from_millis(1400);
    let stands = edge(Some(&stops), &begin(Motion::Stands, (next, WALL), 60));

    assert!(stood < seconds_f64(WALL));
    assert_eq!(stops.right(later).to_bits(), stood.to_bits());
    assert_eq!(stands.right(next).to_bits(), stood.to_bits());
}

#[test]
fn charts_of_a_long_range_stop_where_they_were() {
    // Goal: a pause shifts the charts of hours as little as those of a minute. Method: stop the
    // charts of four hours, whose edge takes twelve seconds a step and has a point every two
    // minutes, at each second between two points.
    const SPAN: u64 = 4 * 60 * 60;
    let now = Instant::now();
    for newest in WALL..WALL + 240 {
        let gliding = edge(None, &begin(Motion::Glides, (now, newest), SPAN));

        let stops = edge(Some(&gliding), &begin(Motion::Stands, (now, newest), SPAN));

        let shift = stops.right(now) - gliding.right(now);
        assert_eq!(shift.to_bits(), 0.0_f64.to_bits(), "{newest}: {shift}");
    }
}

#[test]
fn a_chart_takes_every_step_as_far_as_the_one_before() {
    // Goal: no chart stutters, however wide its plot is. Method: take a plot half a pixel wider
    // than whole, whose every step is a pixel, and one half as wide as the widest, whose every
    // second step is, through five minutes of steps.
    for (widest, width, steps) in [(365.25, 365.25, 1), (528.0, 264.0, 2)] {
        let begun = Begin {
            widths: BTreeMap::from([("wide".to_owned(), px(widest))]),
            ..begin(Motion::Glides, (Instant::now(), WALL), 60)
        };
        let pace = edge(None, &begun).pace;
        let measure = Measure::of(px(width), 2.0, 60);

        let first = (seconds_f64(WALL) / pace.step_seconds()).round();
        let at = |place: u32| (first + f64::from(place)) * pace.step_seconds() + 1e-5;
        let lefts: Vec<_> = (0..5_000)
            .map(|place| measure.left(pace.step(at(place))))
            .collect();

        for (place, passed) in lefts.windows(steps + 1).enumerate() {
            let moved = passed[steps] - passed[0];
            assert!((moved - 1.0).abs() < 0.01, "{width}, {place}: {moved}");
        }
    }
}

#[test]
fn only_an_edge_that_jumps_begins_again() {
    // Goal: the window draws the charts itself while they jump, and leaves them to the layers
    // while they glide. Method: glide, pause and go on, then pick a range that ended earlier.
    let mut now = Instant::now();
    let mut plots = Plots::new();
    let mut began = |motion: Motion, newest: u64| {
        now += Duration::from_millis(16);
        plots.begin_frame(&begin(motion, (now, newest), 60));
        plots.edge("wide").unwrap().began
    };

    let glides = began(Motion::Glides, WALL);
    let glides_on = began(Motion::Glides, WALL);
    let pauses = began(Motion::Stands, WALL);
    let goes_on = began(Motion::Glides, WALL);
    let jumps = began(Motion::Stands, WALL - 30);
    let stands = began(Motion::Stands, WALL - 30);

    assert_eq!([glides_on, pauses, goes_on], [glides; 3]);
    assert_ne!(jumps, glides);
    assert_eq!(stands, jumps);
}

#[test]
fn charts_without_motion_begin_again_only_where_they_jump() {
    // Goal: a user who asks for no motion has the layers show each next second, as they show the
    // steps of a chart that glides, and the window does not draw every chart again for it.
    // Method: step the charts of a minute by a second, and those of four hours by a pixel, which
    // stands for twelve, then bring each the second a minute later.
    for (span, step) in [(60, 1), (4 * 60 * 60, 12)] {
        let now = Instant::now();
        let mut plots = Plots::new();
        let mut began = |newest: u64| {
            plots.begin_frame(&begin(Motion::Steps, (now, newest), span));
            plots.edge("wide").unwrap().began
        };

        let stands = began(WALL);
        let steps = began(WALL + step);
        let jumps = began(WALL + step + 60);

        assert_eq!(steps, stands, "{span}");
        assert_ne!(jumps, stands, "{span}");
    }
}

#[test]
fn a_chart_without_motion_is_drawn_once_a_point() {
    // Goal: a user who asks for no motion pays for no drawing that looks as the last one did a
    // second further right. Method: step a quarter of an hour, whose points stand for several
    // seconds, through a minute, and count the drawings.
    let point = charts::plot_span_seconds(QUARTER, WIDE, 1);
    let mut plots = Plots::new();

    for newest in WALL..WALL + 60 {
        steps_to(&mut plots, newest);
    }

    assert!(point > 1);
    assert_eq!(plots.versions(), 60 / point);
}

#[test]
fn a_chart_without_motion_fills_its_plot_between_two_points() {
    // Goal: the times and the lines behind a chart reach its right edge while it moves on from
    // its last point to the next. Method: step a quarter of an hour through a minute, and look
    // whether the picture covers the seconds in view at each step.
    let mut plots = Plots::new();

    for newest in WALL..WALL + 60 {
        steps_to(&mut plots, newest);

        let charts = plots.charts.borrow();
        let strip = charts["cpu"].plotted.as_ref().unwrap().content.strip;
        let seen = seconds_f64(newest - QUARTER)..seconds_f64(newest);
        assert!(strip.covers(&seen), "{strip:?} {seen:?}");
    }
}

/// A quarter of an hour, in seconds.
const QUARTER: u64 = 15 * 60;

/// Has `plots` step to `newest` and draw a chart of the quarter of an hour before it, with the
/// readings of a minute more, as a page holds them.
fn steps_to(plots: &mut Plots, newest: u64) {
    plots.begin_frame(&begin(Motion::Steps, (Instant::now(), newest), QUARTER));
    plots.plot(&Shown {
        panel: Rc::new(panel_even(newest - QUARTER - 60, QUARTER + 60)),
        look: Look::Page,
        size: size(WIDE, px(100.0)),
    });
}

/// Charts of a minute which `last` left where it did and which stand while `picked` is held.
fn held(last: &Edge, now: Instant, picked: u64) -> Edge {
    let stands = begin(Motion::Stands, (now, WALL), 60);
    let holds = Begin {
        picked: Some(picked),
        ..stands
    };
    edge(Some(last), &holds)
}

#[test]
fn a_press_moves_no_chart_whatever_second_it_picks() {
    // Goal: a hold stops the charts where they are, even at a second they are yet to draw. Method:
    // pick the newest second, which charts that trail the clock by two and a half seconds do not
    // show yet, then the one before it, which they do not show either.
    let now = Instant::now();
    let gliding = edge(None, &begin(Motion::Glides, (now, WALL), 60));
    let stood = gliding.right(now);

    let newest = held(&gliding, now, WALL - 1);
    let before = held(&newest, now, WALL - 2);

    assert!((stood - seconds_f64(WALL) + 2.5).abs() < 0.05);
    assert_eq!(newest.right(now).to_bits(), stood.to_bits());
    assert_eq!(before.right(now).to_bits(), stood.to_bits());
}

#[test]
fn a_step_past_the_right_edge_brings_that_second_in() {
    // Goal: the user can step to the end of the range and see each second. Method: hold the last
    // second in view, step to the one after it, which is past the edge, and step back.
    let now = Instant::now();
    let gliding = edge(None, &begin(Motion::Glides, (now, WALL), 60));
    let last = held(&gliding, now, WALL - 3);

    let past = held(&last, now, WALL - 2);
    let back = held(&past, now, WALL - 3);

    assert_eq!(last.right(now).to_bits(), gliding.right(now).to_bits());
    assert_eq!(past.right(now).to_bits(), seconds_f64(WALL - 1).to_bits());
    assert_eq!(back.right(now).to_bits(), seconds_f64(WALL - 1).to_bits());
}

#[test]
fn a_range_picked_while_the_charts_stand_shows_all_of_it() {
    // Goal: the charts end where the range the user picked does. Method: pick one that ended
    // earlier, and one of another length.
    let now = Instant::now();
    let stands = edge(None, &begin(Motion::Stands, (now, WALL), 60));

    let earlier = edge(Some(&stands), &begin(Motion::Stands, (now, WALL - 9), 60));
    let shorter = edge(Some(&stands), &begin(Motion::Stands, (now, WALL), 30));

    assert_eq!(
        earlier.right(now).to_bits(),
        seconds_f64(WALL - 9).to_bits()
    );
    assert_eq!(shorter.right(now).to_bits(), seconds_f64(WALL).to_bits());
}

#[test]
fn a_stretch_the_user_picked_shows_its_own_seconds_beside_the_newest_ones() {
    // Goal: a stretch as long as the live range is drawn where it lies, however near the live
    // charts it ends. Method: from charts of five seconds that glide, show the five seconds that
    // ended one before the newest, which the charts trail by more than that.
    let now = Instant::now();
    let gliding = edge(None, &begin(Motion::Glides, (now, WALL), 5));

    let stretch = edge(Some(&gliding), &begin(Motion::Ends, (now, WALL - 1), 5));

    assert!(gliding.right(now) < seconds_f64(WALL - 1));
    assert_eq!(
        stretch.right(now).to_bits(),
        seconds_f64(WALL - 1).to_bits()
    );
}

#[test]
fn a_window_that_ends_before_the_charts_stood_moves_them_back_to_it() {
    // Goal: a second held before all the charts show comes into view, though it is near. Method:
    // stop charts of five seconds for a window that ended five seconds ago, which they had left.
    let now = Instant::now();
    let gliding = edge(None, &begin(Motion::Glides, (now, WALL), 5));

    let stands = edge(Some(&gliding), &begin(Motion::Stands, (now, WALL - 5), 5));

    assert_eq!(stands.right(now).to_bits(), seconds_f64(WALL - 5).to_bits());
}

#[test]
fn charts_without_motion_stand_at_the_newest_second() {
    // Goal: a user who asks for no motion waits for no reading. Method: draw a frame a second, and
    // read where the edge stands within one.
    let now = Instant::now();
    let first = edge(None, &begin(Motion::Steps, (now, WALL), 60));
    let next = now + Duration::from_secs(1);

    let second = edge(Some(&first), &begin(Motion::Steps, (next, WALL + 1), 60));

    let within = now + Duration::from_millis(900);
    assert_eq!(first.right(within).to_bits(), seconds_f64(WALL).to_bits());
    assert_eq!(
        second.right(next).to_bits(),
        seconds_f64(WALL + 1).to_bits()
    );
}

#[test]
fn charts_of_a_long_range_without_motion_stand_until_they_move_a_pixel() {
    // Goal: a user who asks for no motion does not pay each second for charts that look the same.
    // Method: draw a frame a second of the charts of four hours, whose pixels stand for twelve
    // seconds, and see how often they move in two minutes and how far they are behind.
    const SPAN: u64 = 4 * 60 * 60;
    const PIXEL_SECONDS: f64 = 12.0;
    let now = Instant::now();
    let stands = |newest: u64| edge(None, &begin(Motion::Steps, (now, newest), SPAN)).right(now);

    let places: Vec<f64> = (WALL..WALL + 120).map(stands).collect();

    let moves = places.windows(2).filter(|pair| pair[0] < pair[1]).count();
    assert_eq!(moves, 9);
    for (newest, place) in (WALL..).zip(places) {
        let behind = seconds_f64(newest) - place;
        assert!((0.0..PIXEL_SECONDS).contains(&behind), "{newest}: {behind}");
    }
}

#[test]
fn charts_that_begin_to_glide_are_in_their_place_at_once() {
    // Goal: once macOS stops asking for less motion, the charts move at the pace of the clock from
    // the next frame on. Method: draw a frame without motion, then one that glides, and see where
    // it stands and how far it goes in a second.
    let now = Instant::now();
    let stepped = edge(None, &begin(Motion::Steps, (now, WALL), 60));

    let shown = edge(Some(&stepped), &begin(Motion::Glides, (now, WALL), 60));

    let went = shown.right(now + Duration::from_secs(1)) - shown.right(now);
    assert!((shown.right(now) - seconds_f64(WALL) + 2.5).abs() < 0.05);
    assert!((went - 1.0).abs() < 0.05, "{went}");
}

#[test]
fn charts_nobody_saw_for_a_while_are_in_their_place_at_once() {
    // Goal: a window shown again draws the present, and does not run to it from where it stood
    // when it was hidden. A second the user held stays where it was. Method: leave a page that
    // glides and one that stands for seven seconds, and compare where each stands before and after.
    let now = Instant::now();
    let later = now + Duration::from_secs(7);
    let back = |motion: Motion, newest: u64| {
        let mut plots = Plots::new();
        plots.begin_frame(&begin(motion, (now, WALL), 60));
        let stood = plots.edge("wide").unwrap().right(now);
        plots.leave();
        plots.begin_frame(&begin(motion, (later, newest), 60));
        plots.edge("wide").unwrap().right(later) - stood
    };

    let glided = back(Motion::Glides, WALL + 7);
    let stood = back(Motion::Stands, WALL);

    assert!((glided - 7.0).abs() < 0.05, "{glided}");
    assert_eq!(stood.to_bits(), 0.0_f64.to_bits());
}

/// Plots whose page has the chart `wide` and a small one, which has room for four points of a
/// minute.
fn unequal(now: Instant) -> Plots {
    let mut page = begin(Motion::Glides, (now, WALL), 60);
    page.widths.insert("small".to_owned(), px(16.0));
    let mut plots = Plots::new();
    plots.begin_frame(&page);
    plots
}

#[test]
fn a_chart_waits_for_its_own_points_and_no_longer() {
    // Goal: a large chart shows the newest seconds beside a small one, whose points stand for
    // more. Method: put a chart with a point every fifteen seconds beside one with a point a
    // second, and read how far each trails the clock.
    let now = Instant::now();
    let plots = unequal(now);

    let trail = |key| seconds_f64(WALL) - plots.axis(key, now).unwrap().right;

    assert!((trail("wide") - 2.5).abs() < 0.1, "{}", trail("wide"));
    assert!(
        (15.0..=18.0).contains(&trail("small")),
        "{}",
        trail("small")
    );
    assert_eq!(plots.newest(now), Some(WALL - 3));
}

#[test]
fn a_chart_shows_a_reading_until_its_line_has_left() {
    // Goal: no graph says it is empty beside the last of a line that leaves it, nor counts a
    // reading it is yet to draw. Method: ask for the seconds around both edges of a minute that
    // trails the clock by two and a half, with a point a second.
    let plots = unequal(Instant::now());

    assert!(!plots.shows("wide", WALL - 65));
    assert!(plots.shows("wide", WALL - 64));
    assert!(plots.shows("wide", WALL - 3));
    assert!(!plots.shows("wide", WALL - 2));
    assert!(!plots.shows("absent", WALL - 3));
}

#[test]
fn a_chart_read_less_often_than_every_second_leaves_more_for_a_late_reading() {
    // Goal: a reading that misses the menu bar's read waits five seconds for the next, so its
    // graphs leave it longer than a page's do.
    // Method: have a chart read every five seconds, and read how far it trails the clock.
    let now = Instant::now();
    let seldom = Begin {
        read_every_seconds: 5,
        ..begin(Motion::Glides, (now, WALL), 60)
    };

    let trail = seconds_f64(WALL) - edge(None, &seldom).right(now);

    assert!((trail - 6.5).abs() < 0.1, "{trail}");
}

#[test]
fn charts_with_different_edges_step_at_the_same_instants() {
    // Goal: macOS puts the window together once for a step of every chart. Method: compare when
    // the two edges of a page step.
    let now = Instant::now();
    let plots = unequal(now);

    let steps = |key| {
        let way = &plots.edge(key).unwrap().way;
        let instants = way.steps.iter().map(|(seconds, _)| *seconds);
        instants.take(20).collect::<Vec<_>>()
    };

    assert_eq!(steps("wide").len(), 20);
    for (wide, small) in steps("wide").iter().zip(steps("small")) {
        assert!((wide - small).abs() < 1e-4, "{wide} {small}");
    }
}

#[test]
fn a_first_curve_comes_in_on_its_own_scale() {
    // Goal: a chart that waited for its readings never shows them stretched on the way to their
    // scale, and one whose readings outgrow its scale still glides to the next. Method: draw a
    // chart without a reading, then with some that need a taller scale, then with taller ones.
    let mut plots = Plots::new();
    plots.begin_frame(&begin(Motion::Glides, (Instant::now(), WALL), 60));

    assert!(!eases(&plots, panel_busy(None)));
    assert!(!eases(&plots, panel_busy(Some(900.0))));
    assert!(eases(&plots, panel_busy(Some(1900.0))));
}

#[test]
fn a_day_that_moves_on_a_second_builds_no_curve_again() {
    // Goal: a day of many Apps rests between two of its points, though its range moves on every
    // second. Method: draw a day, then the same readings a second later under the range that moved,
    // then new readings, and count how often the chart built what it draws.
    const DAY: u64 = 86_400;
    let now = Instant::now();
    let later = now + Duration::from_secs(1);
    let mut plots = Plots::new();
    let first = begin(Motion::Glides, (now, WALL), DAY);
    let next = Begin {
        read: first.read.clone(),
        ..begin(Motion::Glides, (later, WALL + 1), DAY)
    };
    let readings = Arc::new(panel_busy(Some(50.0)));
    let over = |window: Option<TimeWindow>, readings: &Arc<Panel>| Panel {
        window,
        reach: Some(Arc::clone(readings)),
        ..panel_busy(Some(50.0))
    };
    let built = |plots: &Plots| plots.charts.borrow()["cpu"].plotted.as_ref().unwrap().built;

    plots.begin_frame(&first);
    eases(&plots, over(first.window, &readings));
    plots.begin_frame(&next);
    eases(&plots, over(next.window, &readings));
    let moved = built(&plots);
    eases(&plots, over(next.window, &Arc::new(panel_busy(Some(60.0)))));

    assert_eq!(moved, 1);
    assert!(built(&plots) > moved);
}

#[test]
fn a_scale_many_times_taller_comes_at_once() {
    // Goal: the traffic before a download never fills its chart as a blur on the way to the scale
    // of the download, and the curve on it never stands beside the values of the last one. Method:
    // draw readings that need a scale fifty times as tall, then small ones again, whose picture is
    // squeezed on its way and stays sharp. Only the scale that comes at once begins something new,
    // which has the window draw the curve with the values.
    let mut plots = Plots::new();
    plots.begin_frame(&begin(Motion::Glides, (Instant::now(), WALL), 60));
    let began = |plots: &Plots| plots.charts.borrow()["cpu"].plotted.as_ref().unwrap().began;

    assert!(!eases(&plots, panel_newest(1.0)));
    let small = began(&plots);
    assert!(!eases(&plots, panel_newest(50.0)));
    let tall = began(&plots);
    assert!(eases(&plots, panel_newest(1.0)));

    assert_ne!(tall, small);
    assert_eq!(began(&plots), tall);
}

#[test]
fn a_chart_that_jumps_takes_its_next_scale_at_once() {
    // Goal: curves that stand somewhere else at once are never stretched as if they had been there
    // before. Method: draw a chart, then a taller one half a minute earlier.
    let mut plots = Plots::new();
    plots.begin_frame(&begin(Motion::Stands, (Instant::now(), WALL), 60));
    eases(&plots, panel_busy(Some(900.0)));
    plots.begin_frame(&begin(Motion::Stands, (Instant::now(), WALL - 30), 60));
    plots.eases = true;

    assert!(!eases(&plots, panel_busy(Some(1900.0))));
}

#[test]
fn no_word_is_cut_on_its_way_through_a_plot() {
    // Goal: a reader never meets half a time, or "use" of "Not in use". Method: move a minute with
    // its times, and the name of a state that lasts for a part of it, past a plot pixel by pixel,
    // and look where each word stands whenever any of it shows.
    const PLOT: f64 = 600.0;
    let panel = panel_busy(Some(1.0));
    let mut content = whole((&panel, Look::Page), px(300.0));
    content.names.push(Name {
        word: "Not in use",
        ink: 0,
        ground: 0,
        width: px(52.0),
        top: Pixels::ZERO,
        room: px(20.0)..px(150.0),
    });
    let origin = content.strip.origin();
    let words = words_of(content);

    let passes = (-700..700_i32).map(|pixel| origin + f64::from(pixel));
    let mut whole = vec![false; words.len()];
    for left in passes {
        for (word, whole) in words.iter().zip(&mut whole) {
            let (across, shows) = word.stands(left, (PLOT, 2.0));
            let reach = f64::from(f32::from(word.area.reach())) * 2.0;
            let clear = across.min(PLOT - across - word.width.to_f64().unwrap()) + reach;
            assert!(shows <= 0.0 || clear > 0.0, "{across} shows {shows}");
            *whole |= shows >= 1.0;
        }
    }

    assert_eq!(whole, [true; 8]);
}

#[test]
fn a_state_on_its_way_out_never_has_its_name_against_the_end_of_the_plot() {
    // Goal: the name of a state looks the same in every cell, or is not there. Method: move the end
    // of a state past the left end of a plot at the pace of hours, pixel by pixel, and look how far
    // from it the name stands whenever it shows whole.
    let mut content = whole((&panel_busy(Some(1.0)), Look::Page), px(3.0));
    content.names.push(Name {
        word: "Normal",
        ink: 0,
        ground: 0,
        width: px(36.0),
        top: Pixels::ZERO,
        room: px(20.0)..px(150.0),
    });
    let origin = content.strip.origin();
    let words = words_of(content);
    let Some(name) = words.last() else {
        unreachable!("the plot has the name of a state");
    };

    let stands = (0..300_i32).map(|pixel| name.stands(origin + f64::from(pixel), (600.0, 2.0)));
    let whole = stands.filter(|(_, shows)| *shows >= 1.0);
    let nearest = whole.map(|(across, _)| across).min_by(f64::total_cmp);

    let inset = f64::from(charts::states::NAME_PADDING) * 2.0;
    assert_eq!(nearest, Some(inset));
}

#[test]
fn a_word_is_seldom_seen_half_drawn_however_long_the_range() {
    // Goal: a time that comes or goes is on its way for a moment, and no graph that stands keeps
    // one half drawn. Method: move a time past the left end of a plot at the pace of a minute and
    // at that of hours, and add up how long it is neither whole nor gone.
    for width in [300.0, 3.0] {
        let content = whole((&panel_busy(Some(1.0)), Look::Page), px(width));
        let pixels_per_second = content.strip.pixels_per_second;
        let words = words_of(content);
        let time = &words[0];
        let Track::Time(stands) = time.track else {
            unreachable!("the first word under a plot is a time");
        };
        let gone = stands + f64::from(f32::from(time.area.reach())) * 2.0;
        let step = pixels_per_second / 100.0;
        let lefts = (-100..100_i32).map(|place| gone + f64::from(place) * step);
        let half_drawn = lefts.filter(|left| {
            let (_, shows) = time.stands(*left, (100_000.0, 2.0));
            shows > 0.0 && shows < 1.0
        });

        let hundredths = half_drawn.count();
        assert!((1..=51).contains(&hundredths), "{width}: {hundredths}");
    }
}

#[test]
fn a_chart_with_no_window_glides_on_layers_from_its_first_picture() {
    // Goal: the menu bar's graph is there as soon as it has readings and moves by itself between
    // them, though no window draws a frame for it. Method: show a chart alone once, and read what
    // the layers were told and how far that has it go in the five seconds to its next readings.
    let showing = Showing::default();
    let mut plots = Plots::new();
    plots.draw_with(Studio {
        stage: Some(Box::new(Told(Rc::clone(&showing)))),
        spaces: spaces(),
    });
    let now = Instant::now();

    plots.show_alone(
        &begin(Motion::Glides, (now, WALL), 60),
        &Shown {
            panel: Rc::new(panel_busy(Some(50.0))),
            look: Look::Mini,
            size: size(WIDE, px(18.0)),
        },
    );

    let showing = showing.borrow();
    let layer = &showing[&Look::Mini.key("cpu")];
    let all = Bounds::new(point(px(0.0), px(0.0)), size(WIDE, px(18.0)));
    let went = layer.way.at(now + Duration::from_secs(5)) - layer.way.at(now);
    assert_eq!(layer.plot, all);
    assert!((went - 5.0).abs() < 0.1, "{went}");
}

/// The times under a plot of `content` and the names of its states.
fn words_of(content: Content) -> Vec<Sprite<Bitmap>> {
    Drawing::of(&Arc::new(content), None, &spaces().drawing).words
}

/// A chart whose line reads `reading` at each second.
fn panel_busy(reading: Option<f32>) -> Panel {
    panel_reading(&[reading; 60])
}

/// A chart whose line reads a hundred `times` what it did, but only in the last two seconds, which
/// the edge has not reached yet.
fn panel_newest(times: f32) -> Panel {
    let mut readings = [Some(90.0); 60];
    readings[58..].fill(Some(90.0 * times));
    panel_reading(&readings)
}

/// A chart whose line has `readings` in the minute before `WALL`.
fn panel_reading(readings: &[Option<f32>; 60]) -> Panel {
    let mut panel = panel_of(&serde_json::json!({
        "id": "cpu", "title": "CPU", "unit": "%",
        "lines": [{"name": "Busy", "color": "#4080c0", "values": readings.as_slice()}],
    }));
    panel.window = Some(TimeWindow {
        first: WALL - 60,
        span: 60,
    });
    panel
}

/// A chart whose line reads the same at each of the `span` seconds from `first` on.
fn panel_even(first: u64, span: u64) -> Panel {
    let positions = (0..span).map(|second| (seconds_f64(second) + 0.5) / seconds_f64(span));
    let positions: Vec<f64> = positions.collect();
    let mut panel = panel_of(&serde_json::json!({
        "id": "cpu", "title": "CPU", "unit": "%",
        "lines": [{"name": "Busy", "color": "#4080c0", "values": vec![50.0; positions.len()]}],
        "positions": positions,
    }));
    panel.window = Some(TimeWindow { first, span });
    panel
}

/// Has `plots` draw `panel` next, and says whether it goes to its scale from the last one's.
fn eases(plots: &Plots, panel: Panel) -> bool {
    plots.plot(&Shown {
        panel: Rc::new(panel),
        look: Look::Page,
        size: size(WIDE, px(100.0)),
    });
    let charts = plots.charts.borrow();
    charts["cpu"].plotted.as_ref().unwrap().easing.is_some()
}
