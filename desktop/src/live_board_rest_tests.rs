//! How a board's charts rest between the points of a long range.
use std::sync::Arc;

use gpui::{Entity, TestAppContext, VisualTestContext};
use recording_files::lifecycle::{Appender, Outcome, Recording};
use recording_files::read::Reader;
use recording_files::second::Second;

use super::board_rest::next_point_seconds;
use super::everything_tests::{append_tick, process};
use super::hover_tests::hover;
use super::recordings::two_apps;
use super::tests::{
    HALF_HOUR_SECONDS, HOUR_SECONDS, MORNING, SECOND_NS, page_files_read, seal_minutes,
    wall_second, window_from_files_on,
};
use super::{Chosen, ChosenBy, FilesChart, Level, Points, REACH_PLOT_POINTS_MIN, TooFine};
use crate::charts::condense::Condense;
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_projection::TableList;
use crate::live_projection::files_projection::tests::{
    appender_start, files_value, recording_path, tick_at,
};
use crate::live_source_mode::SourceMode;
use crate::time_range::{HISTORY_SECONDS, Range};

/// A board over the hour that ends at the newest second of a recording that goes on.
struct Board {
    appender: Appender,
    page: Entity<LiveDashboard>,
    context: VisualTestContext,
}

impl Board {
    fn open(cx: &mut TestAppContext, label: &str) -> Self {
        let path = recording_path(label);
        let recording = Recording::open(&path).unwrap();
        let mut appender = appender_start(&recording, [1; 16]);
        for tick in 0..=60 {
            append_tick(&mut appender, tick, false);
        }
        let clock = MORNING + 61;
        let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, clock);
        page.update(&mut context, |page, cx| {
            page.set_range(Range::Last(HOUR_SECONDS), cx);
        });
        context.run_until_parked();
        Self {
            appender,
            page,
            context,
        }
    }

    /// Shows a day as busiest stretches.
    fn day(&mut self) {
        self.page.update(&mut self.context, |page, cx| {
            page.set_range(Range::Last(24 * HOUR_SECONDS), cx);
            page.board_condense(Condense::BusiestStretch, cx);
        });
        self.context.run_until_parked();
    }

    /// Reads the charts again at wall second `clock`, and gives the one until which they rest then.
    fn read_afresh(&mut self, clock: u64) -> u64 {
        self.page.update(&mut self.context, |page, cx| {
            let chart = page.files_chart.as_mut().unwrap();
            chart.window.clock = Box::new(move || wall_second(clock));
            chart.rest = None;
            page.files_chart_read(cx);
        });
        self.context.run_until_parked();
        self.rests_until()
    }

    /// Appends tick `tick` with Surge in it, and reads it a second later.
    fn tick(&mut self, tick: u64) {
        append_tick(&mut self.appender, tick, true);
        self.tick_read(tick);
    }

    /// The same of a Mac whose memory macOS warns of.
    fn tick_warned(&mut self, tick: u64) {
        let mut second = Second::new();
        tick_at(&mut second, MORNING + tick, tick);
        let warning = files_value("memory_pressure", 0, 1.0);
        second.machine.push(warning);
        second.processes.push(process(0, SECOND_NS / 4, 1 << 30));
        let appended = self.appender.append(&second, two_apps);
        assert_eq!(appended, Outcome::Written);
        self.tick_read(tick);
    }

    fn tick_read(&mut self, tick: u64) {
        self.page.update(&mut self.context, |page, cx| {
            let chart = page.files_chart.as_mut().unwrap();
            chart.window.clock = Box::new(move || wall_second(MORNING + tick + 1));
            page.files_chart_read(cx);
        });
        self.context.run_until_parked();
    }

    /// Has the page watch the files from its next read on, as the app does.
    fn watch(&mut self) {
        self.page.update(&mut self.context, |page, _| {
            let chart = page.files_chart.as_mut().unwrap();
            chart.window.signal = Some(Arc::new(|| {}));
        });
    }

    /// Has the watch find a file come, go or be replaced before the page next reads.
    fn files_change(&self) {
        self.page.read_with(&self.context, |page, _| {
            let watch = page.files_chart.as_ref().unwrap().watch.as_ref();
            watch.unwrap().directories_change();
        });
    }

    fn shows(&mut self, selector: &'static str) -> bool {
        self.context.debug_bounds(selector).is_some()
    }

    fn newest(&self) -> Option<u64> {
        self.page
            .read_with(&self.context, |page, _| page.files_newest_second())
    }

    /// The Apps of the table, in the order of their names.
    fn names(&self) -> Vec<String> {
        self.page.read_with(&self.context, |page, _| {
            let table = page.files_board_table().unwrap();
            let mut names: Vec<_> = table.apps.iter().map(|app| app.name.clone()).collect();
            names.sort();
            names
        })
    }

    fn points(&self) -> Arc<Points> {
        self.page.read_with(&self.context, |page, _| {
            Arc::clone(&page.files_chart_shown().unwrap().points)
        })
    }

    /// What the graphs draw where they read spans shorter than the table's.
    fn finer(&self) -> Arc<Points> {
        self.page.read_with(&self.context, |page, _| {
            let finer = &page.files_chart_shown().unwrap().finer;
            Arc::clone(finer.points.as_ref().unwrap())
        })
    }

    /// The levels the table and the graphs draw.
    fn levels_drawn(&self) -> [Level; 2] {
        self.page.read_with(&self.context, |page, _| {
            page.files_chart_shown().unwrap().levels_drawn()
        })
    }

    /// Whether the page still holds what it read at each of `levels`.
    fn levels_kept(&self, levels: [Level; 2]) -> [bool; 2] {
        self.page.read_with(&self.context, |page, _| {
            let readers = &page.files_chart_shown().unwrap().readers;
            levels.map(|level| readers.levels.keeps(level))
        })
    }

    /// The clock's second from which the charts are read again.
    fn rests_until(&self) -> u64 {
        self.page.read_with(&self.context, |page, _| {
            let rest = page.files_chart_shown().unwrap().rest.as_ref();
            rest.unwrap().seconds.end
        })
    }

    /// How many seconds the whole Mac's processor average over the range is of.
    fn whole_seconds(&self) -> u64 {
        self.page.read_with(&self.context, |page, _| {
            let graph = page.board_graphs().graph("board-cpu").unwrap();
            let whole = graph.split().unwrap().whole.as_ref().unwrap();
            page.files_board_line_range(whole.line).unwrap().seconds
        })
    }

    fn close(mut self) {
        self.appender.close();
        close_dashboard_window(&mut self.context, &self.page);
    }
}

#[test]
fn charts_rest_no_longer_than_any_of_their_points_takes() {
    // Goal: no graph of a long range stops because the page waits for a point of another length.
    // Method: from each second of five minutes, compare the second the charts are read at next
    // with the end of the point each plot of the board draws then, narrow ones and wide.
    const READING_SECONDS: u64 = 10;
    for (length, widest) in [
        (HOUR_SECONDS, 700),
        (HOUR_SECONDS, 1_200),
        (2 * HOUR_SECONDS, 2_000),
    ] {
        for newest in MORNING..MORNING + 300 {
            let next = next_point_seconds(newest, length, (widest, READING_SECONDS));

            assert!(next > newest);
            for wide in (REACH_PLOT_POINTS_MIN..=widest).step_by(20) {
                let width = gpui::px(f32::from(u16::try_from(wide).unwrap()));
                let span = crate::charts::plot_span_seconds(length, width, READING_SECONDS);
                assert!(
                    next <= (newest / span + 1) * span,
                    "{length} {wide} {newest}"
                );
            }
        }
    }
}

#[gpui::test]
fn a_long_range_keeps_its_charts_until_the_next_point_and_its_readouts_follow(
    cx: &mut TestAppContext,
) {
    // Goal: a second that adds no point to a long range costs no read of the range, and the page
    // still answers for that second.
    // Method: show an hour, append a second in which Surge starts, and compare the points and
    // the newest second. Then append seconds up to the end of the point.
    let mut board = Board::open(cx, "board-rest");
    let before = board.points();
    assert_eq!(before.level(), Level::TenSeconds);
    let until = board.rests_until();
    assert!(until > MORNING + 62);
    assert!(board.shows("board-key-reading:board-cpu:Other apps:0%"));

    board.tick(61);

    assert!(Arc::ptr_eq(&before, &board.points()));
    assert_eq!(board.newest(), Some(MORNING + 61));
    assert_eq!(board.names(), ["Steady"]);
    assert!(board.shows("board-key-reading:board-cpu:Other apps:25%"));

    for tick in 62..until - MORNING {
        board.tick(tick);
    }

    assert!(!Arc::ptr_eq(&before, &board.points()));
    assert_eq!(board.names(), ["Steady", "Surge"]);
    board.close();
}

#[gpui::test]
fn an_app_that_starts_is_listed_within_a_minute_under_charts_that_rest(cx: &mut TestAppContext) {
    // Goal: the table and the averages of a long range follow its newest minute though no graph has
    // a point to add, which spares the graphs a read that takes the longest.
    // Method: show a day as busiest stretches, append a minute in which Surge runs, and compare the
    // points of the table and of the graphs, the Apps listed and the seconds averaged. The first
    // tick gives its counters nothing to count from.
    let mut board = Board::open(cx, "board-rest-table");
    board.day();
    let (before, finer) = (board.points(), board.finer());
    let begun = MORNING + 61;
    assert_eq!(finer.level(), Level::Minute);
    assert!(board.rests_until() > begun + 60);
    assert_eq!(board.whole_seconds(), 60);

    for tick in 61..120 {
        board.tick(tick);
    }
    assert_eq!(board.names(), ["Steady"]);
    assert_eq!(board.whole_seconds(), 60);

    board.tick(120);

    assert_eq!(board.names(), ["Steady", "Surge"]);
    assert_eq!(board.whole_seconds(), 120);
    assert!(Arc::ptr_eq(&before, &board.points()));
    assert!(Arc::ptr_eq(&finer, &board.finer()));
    board.close();
}

#[gpui::test]
fn the_files_of_a_day_stay_decoded_while_its_graphs_rest(cx: &mut TestAppContext) {
    // Goal: the read of the table, each minute, and that of another page find the files of the day
    // on screen as the graphs' last read left them, and the range shown before the day is let go.
    // Method: show a day after an hour, append most of a minute under graphs that rest, and ask
    // which levels hold what was read.
    let mut board = Board::open(cx, "board-rest-decoded");
    let hour = board.levels_drawn();
    board.day();
    let day = board.levels_drawn();
    assert!(!hour.iter().any(|level| day.contains(level)));

    for tick in 61..115 {
        board.tick(tick);
    }

    assert_eq!(board.levels_kept(day), [true; 2]);
    assert_eq!(board.levels_kept(hour), [false; 2]);
    board.close();
}

#[gpui::test]
fn a_process_is_found_within_a_minute_under_graphs_that_rest(cx: &mut TestAppContext) {
    // Goal: the search of every process finds one that started within a minute, though the graphs
    // of a day add a point every few.
    // Method: append a minute under a day whose graphs rest, and open the search.
    let mut board = Board::open(cx, "board-rest-told");
    board.day();
    let before = board.points();
    for tick in 61..120 {
        board.tick(tick);
    }
    assert!(Arc::ptr_eq(&before, &board.points()));

    let page = board.page.clone();
    page.update_in(&mut board.context, |page, window, cx| {
        page.find_every_process(None, window, cx);
    });

    let searched = page.read_with(&board.context, |page, _| page.processes_searched_test());
    assert_eq!(searched.unwrap().end, MORNING + 120);
    board.close();
}

#[gpui::test]
fn a_warning_is_told_within_a_minute_under_graphs_of_ten_minutes(cx: &mut TestAppContext) {
    // Goal: What happened tells of a warning soon however long the points of the graphs are.
    // Method: show a day, whose graphs read minutes, and read the list after a warning's minute.
    let board = Board::open(cx, "board-rest-warned-day");
    assert_warning_told(board, 24 * HOUR_SECONDS, Level::Minute);
}

#[gpui::test]
fn a_warning_is_told_within_a_minute_under_graphs_that_read_ten_seconds(cx: &mut TestAppContext) {
    // Goal: the list is as soon where the points stand for longer than the readings they pick from.
    // Method: show hours whose graphs read ten seconds, and read the list after a warning's minute.
    let board = Board::open(cx, "board-rest-warned-hours");
    assert_warning_told(board, 4 * HOUR_SECONDS, Level::TenSeconds);
}

/// Checks that What happened lists a warning a minute after it began, under the busiest stretches
/// of the last `seconds`, which `board` reads at `level`.
fn assert_warning_told(mut board: Board, seconds: u64, level: Level) {
    board.page.update(&mut board.context, |page, cx| {
        page.set_range(Range::Last(seconds), cx);
        page.board_condense(Condense::BusiestStretch, cx);
    });
    board.context.run_until_parked();
    board.page.read_with(&board.context, |page, _| {
        let chart = page.files_chart_shown().unwrap();
        assert_eq!(chart.graphed().level(), level);
        assert!(page.files_board_rests_max() > 60);
    });

    // Three seconds past the end of a minute its last second counts as written.
    for tick in 61..=122 {
        board.tick_warned(tick);
    }
    for _ in 0..2 {
        let page = &board.page;
        page.update(&mut board.context, LiveDashboard::repeats_refresh);
        board.context.run_until_parked();
    }

    let list = (board.page).read_with(&board.context, |page, _| page.happened_list().unwrap());
    let titles: Vec<_> = list.iter().map(|told| told.title.as_str()).collect();
    assert!(
        titles.contains(&"Memory pressure rose to warning"),
        "{titles:?}"
    );
    board.close();
}

#[gpui::test]
fn a_point_whose_last_second_comes_late_is_drawn_within_a_minute(cx: &mut TestAppContext) {
    // Goal: a recorder that is a few seconds late as a point ends does not leave the graphs of a
    // long range without that point until the next one ends.
    // Method: read a day just past the end of a point whose last second nobody wrote yet, and see
    // until when its graphs rest. Do so again once it is there.
    let mut board = Board::open(cx, "board-rest-late");
    board.day();
    let end = board.rests_until();

    let late = board.read_afresh(end);
    append_tick(&mut board.appender, end - 2 - MORNING, true);
    let whole = board.read_afresh(end);

    assert!((end + 1..=end + 61).contains(&late), "{late} {end}");
    assert!(whole > late, "{whole} {late}");
    board.close();
}

#[gpui::test]
fn the_whole_mac_s_average_stands_while_the_charts_rest(cx: &mut TestAppContext) {
    // Goal: the average beside a graph is of the range the graph draws until its next point, so it
    // does not lose the minute the range ended in once a newer second comes.
    // Method: show four hours, which are read by minutes, a second into a minute. Append seconds
    // while the charts rest, and count the seconds the processor's average is of. The first tick
    // gives its counters nothing to count from.
    let mut board = Board::open(cx, "board-rest-whole");
    board.page.update(&mut board.context, |page, cx| {
        page.set_range(Range::Last(4 * HOUR_SECONDS), cx);
    });
    board.context.run_until_parked();
    let before = board.points();
    assert_eq!(before.level(), Level::Minute);
    assert_eq!(board.whole_seconds(), 60);

    for tick in 61..65 {
        board.tick(tick);

        assert!(Arc::ptr_eq(&before, &board.points()));
        assert_eq!(board.whole_seconds(), 60);
    }
    board.close();
}

#[gpui::test]
fn the_newest_second_goes_on_from_the_few_before_it(cx: &mut TestAppContext) {
    // Goal: the numbers of a page cost no more at the end of a minute than at its start, and are
    // those of a page that reads the second alone.
    // Method: append seconds under an hour whose charts rest, across the end of a minute, and
    // compare the second each read gives with one that a new reader makes of the same files.
    let mut board = Board::open(cx, "board-rest-onward");
    let cpu = crate::live_projection::measure_index("cpu_ns");
    for tick in 61..130 {
        board.tick(tick);

        let second = MORNING + tick..MORNING + tick + 1;
        board.page.read_with(&board.context, |page, _| {
            let chart = page.files_chart_shown().unwrap();
            let held = &chart.seconds;
            assert!(held.count() <= 5);
            let mut afresh = held.clone().emptied();
            let read = Reader::new().read_seconds(&chart.recording, second.clone(), &mut afresh);
            read.unwrap();
            let (newest, alone) = (held.count() - 1, afresh.count() - 1);
            assert_eq!(held.place(newest), afresh.place(alone));
            for &line in held.lines() {
                assert_eq!(held.value(newest, line), afresh.value(alone, line));
            }
            let apps = |points: &Points| {
                let ranked = points.ranked_apps_in(cpu, second.clone()).unwrap();
                format!("{:?}", ranked.ranked())
            };
            assert_eq!(apps(held), apps(&afresh));
        });
    }
    board.close();
}

#[gpui::test]
fn a_file_that_comes_or_goes_leaves_charts_that_follow_at_rest(cx: &mut TestAppContext) {
    // Goal: each minute's file, which only takes the place of an open one, costs no read of a long
    // range, whether it follows the newest second or a hold keeps it. A hold over seconds, which
    // are read soon, still finds that a file under it was replaced.
    // Method: have the watch report a change under an hour that follows the newest second, and
    // compare the points. Hold a second and do the same, and once more over half an hour.
    let mut board = Board::open(cx, "board-rest-files");
    board.watch();
    board.tick(61);
    let before = board.points();

    board.files_change();
    board.tick(62);

    assert!(Arc::ptr_eq(&before, &board.points()));
    assert_eq!(board.newest(), Some(MORNING + 62));

    board.page.update(&mut board.context, |page, cx| {
        page.pin_second(MORNING + 40, cx);
    });
    board.context.run_until_parked();
    let held = board.points();
    assert_eq!(held.level(), Level::TenSeconds);
    board.files_change();
    board.tick(63);
    assert!(Arc::ptr_eq(&held, &board.points()));

    board.page.update(&mut board.context, |page, cx| {
        page.set_range(Range::Last(HALF_HOUR_SECONDS), cx);
        page.pin_second(MORNING + 40, cx);
    });
    board.context.run_until_parked();
    let held = board.points();
    assert_eq!(held.level(), Level::Second);
    board.tick(64);
    assert!(Arc::ptr_eq(&held, &board.points()));

    board.files_change();
    board.tick(65);

    assert!(!Arc::ptr_eq(&held, &board.points()));
    board.close();
}

#[gpui::test]
fn a_quarter_hour_draws_its_charts_with_the_second_that_ends_a_point(cx: &mut TestAppContext) {
    // Goal: charts that read every second are drawn again only as a point of theirs ends, and in
    // the read that finds its last second, since their edge soon reaches it. The page answers for
    // each second meanwhile.
    // Method: show a quarter of an hour and append seconds, in which Surge runs, up to the end of
    // two points. Compare the points, the newest second and a reading at each, and let go of a
    // pointer between two points.
    let mut board = Board::open(cx, "board-rest-seconds");
    board.page.update(&mut board.context, |page, cx| {
        page.set_range(Range::Last(HISTORY_SECONDS), cx);
    });
    board.context.run_until_parked();
    let mut drawn = board.points();
    assert_eq!(drawn.level(), Level::Second);
    let unpointed = Chosen {
        second: None,
        name: None,
        by: ChosenBy::Pointer,
    };

    let mut ends = Vec::new();
    for tick in 61..=70 {
        board.tick(tick);

        assert_eq!(board.newest(), Some(MORNING + tick));
        let points = board.points();
        if Arc::ptr_eq(&drawn, &points) {
            let answered = board.page.update(&mut board.context, |page, _| {
                let chart = page.files_chart.as_mut().unwrap();
                chart.select_in_range(&unpointed)
            });
            assert!(!answered, "the newest second is not among the points");
        } else {
            assert_eq!(points.wall_second(points.count() - 1), MORNING + tick);
            ends.push(tick + 1);
            drawn = points;
        }
        // The charts name Surge once they draw it.
        let reading = if ends.is_empty() {
            "board-key-reading:board-cpu:Other apps:25%"
        } else {
            "board-key-reading:board-cpu:Surge:25%"
        };
        assert!(board.shows(reading));
    }

    assert_eq!(ends, [65, 70]);
    assert_eq!(board.names(), ["Steady", "Surge"]);
    board.close();
}

#[gpui::test]
fn a_held_minute_keeps_its_charts_while_the_user_steps_and_moves_on_let_go(
    cx: &mut TestAppContext,
) {
    // Goal: a step from one second to the next reads that second alone, since the charts of a hold
    // stand, and the charts take the seconds read meanwhile once the hold ends.
    // Method: over a minute, whose charts read again each second, hold one, step to the next as a
    // second is appended, and compare the points and the rows. Then let go.
    let mut board = Board::open(cx, "board-rest-held");
    let hold = |board: &mut Board, second| {
        board.page.update(&mut board.context, |page, cx| {
            page.pin_second(MORNING + second, cx);
        });
        board.context.run_until_parked();
    };
    board.page.update(&mut board.context, |page, cx| {
        page.set_range(Range::Last(60), cx);
    });
    board.context.run_until_parked();
    let live = board.points();
    assert_eq!(live.level(), Level::Second);
    board.tick(61);
    assert!(!Arc::ptr_eq(&live, &board.points()));
    assert_eq!(board.names(), ["Steady", "Surge"]);

    hold(&mut board, 40);
    let standing = board.points();
    assert_eq!(board.names(), ["Steady"]);
    board.tick(62);
    hold(&mut board, 61);
    assert!(Arc::ptr_eq(&standing, &board.points()));
    assert_eq!(board.names(), ["Steady", "Surge"]);

    board.page.update(&mut board.context, LiveDashboard::pause);
    board.context.run_until_parked();
    assert!(!Arc::ptr_eq(&standing, &board.points()));
    assert_eq!(board.newest(), Some(MORNING + 62));
    board.close();
}

#[gpui::test]
fn a_second_pointed_at_is_read_alone_under_the_charts_of_a_minute(cx: &mut TestAppContext) {
    // Goal: a pointer at rest on a chart that moves on has another second under it about every
    // second, and each reads that second alone, since the charts are those just read.
    // Method: over a minute, point at a second and compare the points and the rows. Then append
    // one, which the charts are read again for.
    let mut board = Board::open(cx, "board-rest-pointed");
    board.page.update(&mut board.context, |page, cx| {
        page.set_range(Range::Last(60), cx);
    });
    board.context.run_until_parked();
    board.tick(61);
    let drawn = board.points();
    assert_eq!(drawn.level(), Level::Second);

    hover(&board.page, &mut board.context, MORNING + 40);

    let (awaited, second) = board.page.read_with(&board.context, |page, _| {
        (page.preview_awaiting_reply(), page.shown_second())
    });
    assert!(!awaited);
    assert_eq!(second, Some(MORNING + 40));
    assert_eq!(board.names(), ["Steady"]);
    assert!(Arc::ptr_eq(&drawn, &board.points()));

    board.tick(62);
    assert!(!Arc::ptr_eq(&drawn, &board.points()));
    assert_eq!(board.newest(), Some(MORNING + 62));
    board.close();
}

#[gpui::test]
fn a_second_pointed_at_reads_no_sealed_minute_twice(cx: &mut TestAppContext) {
    // Goal: another second under the pointer reads none of the minute it is in again, since a
    // sealed minute never changes. The newest second is read each time too, and in one reader each
    // of the two let go of what the other had decoded.
    // Method: seal a minute and begin the next. Over a quarter hour, point at three seconds of the
    // sealed one in turn, and count the files each read.
    let path = recording_path("board-rest-pointed-sealed");
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [1; 16]);
    for tick in 0..60 {
        append_tick(&mut appender, tick, false);
    }
    drop((appender, recording));
    seal_minutes(&path, 1);
    let recording = Recording::open(&path).unwrap();
    let mut appender = appender_start(&recording, [3; 16]);
    for tick in 60..70 {
        append_tick(&mut appender, tick, false);
    }
    let (page, context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, MORNING + 70);
    let mut board = Board {
        appender,
        page,
        context,
    };
    board.page.update(&mut board.context, |page, cx| {
        page.set_range(Range::Last(HALF_HOUR_SECONDS / 2), cx);
    });
    board.context.run_until_parked();
    let files_read = |board: &Board| {
        board.page.read_with(&board.context, |page, _| {
            page_files_read(page.files_chart.as_ref().unwrap())
        })
    };

    let counts = [40, 30, 20].map(|second| {
        let before = files_read(&board);
        hover(&board.page, &mut board.context, MORNING + second);
        files_read(&board) - before
    });

    // The first reads the sealed minute, and each the file that still grows.
    assert_eq!(counts, [2, 1, 1]);
    board.close();
}

#[gpui::test]
fn a_second_that_ends_a_point_has_its_charts_read_at_once(cx: &mut TestAppContext) {
    // Goal: over a minute each second ends a point, so the files that change with it are read for
    // the charts and not first for the second alone.
    // Method: append two seconds and count the files read for each, once as the files change and
    // once with charts that never rested.
    let mut board = Board::open(cx, "board-rest-at-once");
    board.page.update(&mut board.context, |page, cx| {
        page.set_range(Range::Last(60), cx);
    });
    board.context.run_until_parked();
    let files_read = |board: &Board| {
        board.page.read_with(&board.context, |page, _| {
            page_files_read(page.files_chart.as_ref().unwrap())
        })
    };
    let mut wake = |tick, rests: bool| {
        append_tick(&mut board.appender, tick, true);
        let before = files_read(&board);
        board.page.update(&mut board.context, |page, cx| {
            let chart = page.files_chart.as_mut().unwrap();
            chart.window.clock = Box::new(move || wall_second(MORNING + tick + 1));
            if !rests {
                chart.rest = None;
            }
            page.files_chart_wake(cx);
        });
        board.context.run_until_parked();
        assert_eq!(board.newest(), Some(MORNING + tick));
        files_read(&board) - before
    };

    let afresh = wake(61, false);
    let rested = wake(62, true);

    assert_eq!(rested, afresh);
    board.close();
}

#[gpui::test]
fn an_opened_recording_gives_its_newest_second_beside_a_long_range(cx: &mut TestAppContext) {
    // Goal: the readings a page gives for a second are that second's, and never the mean of the
    // many seconds a point of a long range stands for.
    // Method: over an hour, open a recording whose newest second alone has Surge in it, and read
    // Surge's row.
    let mut board = Board::open(cx, "board-rest-shown");
    let path = recording_path("board-rest-opened");
    let mut appender = appender_start(&Recording::open(&path).unwrap(), [2; 16]);
    for tick in 0..=65 {
        append_tick(&mut appender, tick, tick == 65);
    }

    board.page.update(&mut board.context, |page, cx| {
        let chart = page.files_chart.as_mut().unwrap();
        chart.window.clock = Box::new(|| wall_second(MORNING + 66));
        page.begin_recording(path, cx).detach();
    });
    board.context.run_until_parked();

    let source = board
        .page
        .read_with(&board.context, |page, _| page.source());
    assert_eq!(source, SourceMode::Recorded);
    assert_eq!(board.points().level(), Level::TenSeconds);
    assert!(board.shows("board-key-reading:board-cpu:Surge:25%"));
    appender.close();
    board.close();
}

#[gpui::test]
fn a_read_of_other_charts_first_lets_the_old_rows_go(cx: &mut TestAppContext) {
    // Goal: the app never holds every App's rows of two sets of charts, which was a large part of
    // its peak, and a second picked meanwhile waits for the read rather than list no App.
    // Method: show half an hour, whose points are seconds, then ask for an hour and look at the
    // points and a pick before that read ends. The next second of the half hour, which reads the
    // same charts, lets nothing go.
    let mut board = Board::open(cx, "board-rows-let-go");
    let half_hour = Range::Last(HALF_HOUR_SECONDS);
    board.page.update(&mut board.context, |page, cx| {
        page.set_range(half_hour, cx);
    });
    board.context.run_until_parked();
    let pick = Chosen {
        second: Some(MORNING + 30),
        name: None,
        by: ChosenBy::Hold,
    };

    let kept = board.page.update(&mut board.context, |page, cx| {
        page.files_chart_read(cx);
        page.files_chart.as_ref().unwrap().points.holds_owners()
    });
    board.context.run_until_parked();
    let let_go = board.page.update(&mut board.context, |page, cx| {
        page.set_range(Range::Last(HOUR_SECONDS), cx);
        let chart = page.files_chart.as_mut().unwrap();
        (
            chart.points.holds_owners(),
            chart.points.count(),
            chart.select_in_range(&pick),
        )
    });
    board.context.run_until_parked();

    assert!(kept);
    assert_eq!(let_go, (false, 61, false));
    assert_eq!(board.names(), ["Steady"]);
    board.close();
}

#[gpui::test]
fn moving_to_another_dashboard_first_lets_the_old_rows_go(cx: &mut TestAppContext) {
    // Goal: the app never holds every App's rows of two dashboards, though both show the same
    // seconds and draw from one catalogue of graphs.
    // Method: show half an hour, turn to the Memory dashboard, begin its read as moving there does
    // and look at the points held before that read ends.
    let mut board = Board::open(cx, "board-rows-left");
    let half_hour = Range::Last(HALF_HOUR_SECONDS);
    board.page.update(&mut board.context, |page, cx| {
        page.set_range(half_hour, cx);
    });
    board.context.run_until_parked();

    let held = board.page.update(&mut board.context, |page, cx| {
        page.switch_route("memory-dashboard");
        page.files_chart_read(cx);
        page.files_chart.as_ref().unwrap().points.holds_owners()
    });
    board.context.run_until_parked();

    assert!(!held);
    assert_eq!(board.names(), ["Steady"]);
    board.close();
}

#[gpui::test]
fn a_dashboard_returned_to_before_another_was_read_is_read_again(cx: &mut TestAppContext) {
    // Goal: charts whose rows were let go never pass for charts at rest, since a list of programs
    // at the second held ranks those rows, which ended the app.
    // Method: hold a second of half an hour as the table lists programs, begin the read of the
    // Memory dashboard, return before it ends, and look at the rows and the points then held.
    let mut board = Board::open(cx, "board-rows-returned");
    board.page.update(&mut board.context, |page, cx| {
        page.set_range(Range::Last(HALF_HOUR_SECONDS), cx);
        page.board_list(TableList::Programs, cx);
        page.pin_second(MORNING + 30, cx);
    });
    board.context.run_until_parked();
    let route = board
        .page
        .read_with(&board.context, |page, _| page.request.route.clone());

    let held = board.page.update(&mut board.context, |page, cx| {
        page.switch_route("memory-dashboard");
        page.files_chart_read(cx);
        page.switch_route(&route);
        page.files_chart.as_ref().unwrap().points.holds_owners()
    });
    board.context.run_until_parked();

    assert!(!held);
    assert!(board.points().holds_owners());
    assert_eq!(board.names(), ["Steady"]);
    board.close();
}

#[test]
fn a_range_past_one_read_s_memory_stays_coarser_for_a_while() {
    // Goal: a range that took more memory than one read may is not tried at that level again each
    // second, and is once the collector may have summarized it.
    // Method: note a day refused at ten minutes, then ask for the level of that day, of a week and
    // of an hour, and of the day again ten minutes later.
    let mut chart = FilesChart::new(std::path::PathBuf::new());
    chart.read_width = 684;
    let day = 24 * HOUR_SECONDS;
    assert_eq!(chart.range_level(day, MORNING), Level::TenMinutes);

    chart.too_fine = Some(TooFine {
        seconds: day,
        level: Level::TenMinutes,
        retried_from: MORNING + 600,
    });

    assert_eq!(chart.range_level(day, MORNING), Level::Hour);
    assert_eq!(chart.range_level(7 * day, MORNING), Level::Hour);
    assert_eq!(chart.range_level(HOUR_SECONDS, MORNING), Level::TenSeconds);
    assert_eq!(chart.range_level(day, MORNING + 600), Level::TenMinutes);
}

#[gpui::test]
fn a_line_that_stands_apart_from_its_layers_is_named(cx: &mut TestAppContext) {
    // Goal: a reader knows what the line over the Apps is, which draws the highest second while the
    // Apps under it draw a mean. Method: draw an hour, which is read in tens of seconds, by its
    // averages and by its highest seconds, and then a minute, which is read in seconds.
    let mut board = Board::open(cx, "board-line-apart");
    let named = |board: &mut Board, way, seconds| {
        board.page.update(&mut board.context, |page, cx| {
            page.board_condense(way, cx);
            page.set_range(Range::Last(seconds), cx);
        });
        board.context.run_until_parked();
        assert!(board.shows("board-points:board-cpu"));
        board.shows("board-points-line:board-cpu")
    };

    assert!(!named(&mut board, Condense::Average, HOUR_SECONDS));
    assert!(named(&mut board, Condense::HighestSecond, HOUR_SECONDS));
    assert!(!named(&mut board, Condense::HighestSecond, 60));
    board.close();
}
