//! How a page follows the pointer over a range whose charts read spans.
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{Entity, TestAppContext, VisualTestContext};
use recording_files::lifecycle::Recording;

use super::everything_tests::append_tick;
use super::hover_tests::hover;
use super::tests::{
    HOUR_SECONDS, MORNING, hold_second, page_files_read, recording_each_minute_sealed,
    window_from_files_after, window_from_files_on,
};
use super::{Level, Points};
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_hover::Target;
use crate::live_projection::files_projection::tests::{appender_start, recording_path};
use crate::time_range::Range;

/// The dashboard over the hour that ends at the newest second of a minute, which it draws in
/// spans of ten seconds.
struct Hour {
    page: Entity<LiveDashboard>,
    context: VisualTestContext,
}

impl Hour {
    fn open(cx: &mut TestAppContext, label: &str) -> Self {
        let path = recording_path(label);
        let mut appender = appender_start(&Recording::open(&path).unwrap(), [1; 16]);
        for tick in 0..=60 {
            append_tick(&mut appender, tick, false);
        }
        appender.close();
        let clock = MORNING + 61;
        let (page, mut context) =
            window_from_files_after(cx, EVERYTHING_ROUTE, path, clock, |page| {
                page.files_chart_wake_with(Arc::new(|| {}));
            });
        page.update(&mut context, |page, cx| {
            page.set_range(Range::Last(HOUR_SECONDS), cx);
        });
        context.run_until_parked();
        let hour = Self { page, context };
        assert_eq!(hour.points().level(), Level::TenSeconds);
        hour
    }

    fn points(&self) -> Arc<Points> {
        self.page.read_with(&self.context, |page, _| {
            Arc::clone(&page.files_chart_shown().unwrap().points)
        })
    }

    fn files_read(&self) -> u64 {
        self.page.read_with(&self.context, |page, _| {
            page_files_read(page.files_chart.as_ref().unwrap())
        })
    }

    /// The second the table's readings are of, and how many seconds into the recording the span
    /// they are means over starts and ends.
    fn table(&self) -> (Option<u64>, Option<(u64, u64)>) {
        self.page.read_with(&self.context, |page, _| table_of(page))
    }

    fn close(mut self) {
        close_dashboard_window(&mut self.context, &self.page);
    }
}

fn table_of(page: &LiveDashboard) -> (Option<u64>, Option<(u64, u64)>) {
    let table = page.files_board_table().unwrap();
    let span = table.span.as_ref();
    (
        table.second,
        span.map(|span| (span.start - MORNING, span.end - MORNING)),
    )
}

fn point_at(page: &mut LiveDashboard, second: u64, cx: &mut gpui::Context<LiveDashboard>) {
    let target = Target::of_second(second);
    page.hover_reading_target("board-cpu-plot".into(), target, Instant::now(), cx);
}

#[gpui::test]
fn every_frame_over_a_long_range_shows_the_point_under_the_pointer(cx: &mut TestAppContext) {
    // Goal: the page keeps up with the pointer over a range of spans as it does over seconds,
    // and reads the files once, when the pointer rests.
    // Method: move over four spans, twice within one of them, drawing each move inside one
    // dispatch so no read can answer it, and then let the clock pass the wait for a rest.
    let mut hour = Hour::open(cx, "span-hover-frames");
    let before = hour.files_read();

    let page = hour.page.clone();
    hour.context.update(|window, cx| {
        let panels = page.read(cx).panels.clone();
        assert!(!panels.is_empty());
        for (offset, span) in [
            (5, (0, 10)),
            (25, (20, 30)),
            (28, (20, 30)),
            (45, (40, 50)),
            (12, (10, 20)),
        ] {
            page.update(cx, |page, cx| point_at(page, MORNING + offset, cx));
            window.refresh();
            window.draw(cx).clear(cx);

            let drawn = page.read(cx);
            assert_eq!(drawn.panels.len(), panels.len());
            for (shown, first) in drawn.panels.iter().zip(&panels) {
                assert!(Rc::ptr_eq(shown, first), "redrew {}", first.id);
            }
            assert_eq!(drawn.shown_second(), Some(MORNING + offset));
            assert_eq!(table_of(drawn), (Some(MORNING + offset), Some(span)));
            assert!(!drawn.files_loading());
            assert_eq!(drawn.readouts_second(), None);
        }
    });
    assert_eq!(hour.files_read(), before);

    hour.context
        .executor()
        .advance_clock(Duration::from_secs(1));
    hour.context.run_until_parked();

    let readouts = (hour.page).read_with(&hour.context, |page, _| page.readouts_second());
    assert_eq!(readouts, Some(MORNING + 12));
    assert_eq!(hour.table(), (Some(MORNING + 12), Some((10, 20))));
    hour.close();
}

#[gpui::test]
fn a_move_across_a_gap_keeps_the_time_with_the_readings(cx: &mut TestAppContext) {
    // Draw three frames before the first hover's timer fires. The files must answer the
    // gap, but the next point is already in the chart.
    let mut hour = Hour::open(cx, "span-cross-gap");
    let page = hour.page.clone();
    hour.context.update(|window, cx| {
        let mut draw = |second| {
            page.update(cx, |page, cx| {
                page.hover_reading_target(
                    "board-cpu".into(),
                    Target::of_second(second),
                    Instant::now(),
                    cx,
                );
            });
            window.refresh();
            window.draw(cx).clear(cx);
            let drawn = page.read(cx);
            let cpu = drawn.panels.iter().find(|p| p.id == "board-cpu").unwrap();
            let look = drawn.chart_look(cpu, crate::live_plot::Look::Page, cx);
            assert!(look.cursor.is_some(), "no cursor at {second}");
            #[cfg(feature = "automation")]
            let tooltip = (
                drawn.board_tooltip_times_shown(cx),
                drawn.board_tooltip_shown(cx).unwrap(),
                drawn.board_tooltip_highest_shown(),
            );
            #[cfg(not(feature = "automation"))]
            let tooltip = look.index;
            (
                drawn.page_updating(),
                table_of(drawn),
                drawn.files_shown_span(),
                tooltip,
            )
        };
        let (pending, table, span, tooltip) = draw(MORNING + 25);
        assert!(!pending);
        assert_eq!(span, Some(MORNING + 20..MORNING + 30));
        assert_eq!(draw(MORNING - 5), (true, table, span, tooltip));
        let (pending, table, span, _) = draw(MORNING + 45);
        assert!(!pending);
        assert_eq!(span, Some(MORNING + 40..MORNING + 50));
        assert_eq!(table, (Some(MORNING + 45), Some((40, 50))));
    });
    // The test window's pointer stayed outside the plot. Its deferred hit test ends the hover.
    hour.context.run_until_parked();
    assert_eq!(hour.table(), (None, None));
    hour.close();
}

#[gpui::test]
fn a_hover_can_leave_a_gap_on_a_dragged_range(cx: &mut TestAppContext) {
    let mut hour = Hour::open(cx, "span-cross-drag");
    hour.page.update(&mut hour.context, |page, cx| {
        page.select_range(
            Range::Between {
                first: MORNING + 61 - HOUR_SECONDS,
                last: MORNING + 60,
            },
            cx,
        );
    });
    hour.context.run_until_parked();
    hour.page.update(&mut hour.context, |page, cx| {
        let held = page.displayed_range();
        assert!(matches!(held, Range::Between { .. }));
        point_at(page, MORNING - 5, cx);
        page.files_schedule(false, cx);
        assert!(page.page_updating());
        point_at(page, MORNING + 45, cx);
        page.files_schedule(false, cx);
        assert!(!page.page_updating());
        assert_eq!(page.displayed_range(), held);
        assert_eq!(table_of(page), (Some(MORNING + 45), Some((40, 50))));
    });
    hour.context.run_until_parked();
    assert_eq!(hour.table(), (Some(MORNING + 45), Some((40, 50))));
    hour.close();
}

#[gpui::test]
fn picking_the_second_under_the_pointer_reads_that_second_alone(cx: &mut TestAppContext) {
    // Goal: a held second keeps its exact readings, though the pointer showed means over the
    // point around it.
    // Method: rest the pointer on a second of a span, and pick that second.
    let mut hour = Hour::open(cx, "span-hover-pick");
    hover(&hour.page, &mut hour.context, MORNING + 25);
    let pointed = hour.table();

    hold_second(&hour.page, &mut hour.context, MORNING + 25);
    hour.page
        .update(&mut hour.context, LiveDashboard::end_reading_preview);
    hour.context.run_until_parked();

    let (second, span) = pointed;
    assert_eq!(span, Some((20, 30)));
    assert!(second.is_some());
    assert_eq!(hour.table(), (Some(MORNING + 25), None));
    hour.close();
}

#[gpui::test]
fn a_read_the_pointer_left_behind_keeps_the_range_drawn(cx: &mut TestAppContext) {
    // Goal: a read of a second the pointer has left costs no read of the whole range, which kept
    // the charts of a long range from ever catching up with a moving pointer.
    // Method: begin the read of a hovered second, end the hover before its reply, and compare the
    // points the charts draw.
    let mut hour = Hour::open(cx, "span-hover-left");
    let before = hour.points();

    hour.page.update(&mut hour.context, |page, cx| {
        point_at(page, MORNING + 25, cx);
        page.files_chart_wake(cx);
        assert!(page.files_loading());
        page.end_reading_preview(cx);
    });
    hour.context.run_until_parked();

    assert!(Arc::ptr_eq(&before, &hour.points()));
    let shown = (hour.page).read_with(&hour.context, |page, _| page.shown_second());
    assert_eq!(shown, Some(MORNING + 60));
    hour.close();
}

#[gpui::test]
fn a_range_shown_again_opens_none_of_its_files_again(cx: &mut TestAppContext) {
    // Goal: going back to a range costs no decoding, whatever other range was shown in between.
    // Method: show twenty sealed minutes over an hour, whose charts read ten seconds, and over
    // four hours, whose charts read minutes, and count the files opened as each is shown again.
    let path = recording_each_minute_sealed("span-hover-again", 20);
    let (page, mut context) =
        window_from_files_on(cx, EVERYTHING_ROUTE, path, MORNING + 20 * 60 + 1);
    let mut show = |hours: u64| {
        page.update(&mut context, |page, cx| {
            page.set_range(Range::Last(hours * HOUR_SECONDS), cx);
        });
        context.run_until_parked();
        page.read_with(&context, |page, _| {
            let chart = page.files_chart_shown().unwrap();
            (chart.points.level(), chart.readers.levels.files_read())
        })
    };
    let (hour, _) = show(1);
    let (hours, opened) = show(4);

    let again = [show(1), show(4)];

    assert_eq!((hour, hours), (Level::TenSeconds, Level::Minute));
    assert_eq!(again, [(hour, opened), (hours, opened)]);
    close_dashboard_window(&mut context, &page);
}
