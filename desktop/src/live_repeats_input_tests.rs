//! What the page of what keeps coming back shows, and what a press on it does.
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::TestAppContext;
use model::programs::Program;
use recording_files::apps::KeyKind;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::Second;

use super::super::everything_tests::process;
use super::super::recordings::{STEADY, SURGE, two_apps};
use super::super::tests::{SECOND_NS, wall_second, window_from_files_on};
use super::Board;
use crate::live_board::{Module, place, text_width};
use crate::live_chart_view::repeats_view::{repeats_app_id, repeats_key_fit, repeats_times};
use crate::live_dashboard::{LiveDashboard, Span};
use crate::live_dashboards::{EVERYTHING_ROUTE, REPEATS_ROUTE};
use crate::live_plot::Look;
use crate::live_projection::files_projection::tests::{
    appender_start, files_value, recording_path, tick_at,
};
use crate::live_repeats::Kind;

/// A second that starts an hour.
const FIRST: u64 = 1_796_126_400;
const MINUTES: u64 = 20;
/// Longer than the pointer has to rest before a card shows.
const REST: Duration = Duration::from_millis(600);
const STEADY_APP: (KeyKind, &[u8]) = (KeyKind::Bundle, STEADY.as_bytes());
const SURGE_APP: (KeyKind, &[u8]) = (KeyKind::Bundle, SURGE.as_bytes());

/// Twenty minutes of a Mac of two CPUs, which Steady kept busy in the third and in the twelfth and
/// Surge in the seventeenth, each while the disk moved 200 MB/s.
fn recorded(label: &str) -> PathBuf {
    recorded_of(label, two_apps)
}

/// The same Mac, on which `program` names what was busy.
fn recorded_of(label: &str, program: impl Fn(u32) -> Program<'static> + Copy) -> PathBuf {
    let path = recording_path(label);
    record(&path, ([1; 16], 0..MINUTES * 60), program);
    path
}

/// Has run `run` record the seconds `ticks` from `FIRST` at `path`.
fn record(
    path: &Path,
    (run, ticks): ([u8; 16], Range<u64>),
    program: impl Fn(u32) -> Program<'static> + Copy,
) {
    let recording = Recording::open(path).unwrap();
    let mut appender = appender_start(&recording, run);
    let mut second = Second::new();
    for tick in ticks {
        tick_at(&mut second, FIRST + tick, tick);
        let app = match tick / 60 {
            2 | 11 => Some(0),
            16 => Some(1),
            _ => None,
        };
        let busy = if app.is_some() { 90.0 } else { 2.0 };
        for cpu in [0, 1] {
            second
                .machine
                .push(files_value("cpu_user_ticks", cpu, busy));
            second
                .machine
                .push(files_value("cpu_system_ticks", cpu, 0.0));
            second.machine.push(files_value("cpu_nice_ticks", cpu, 0.0));
            second
                .machine
                .push(files_value("cpu_idle_ticks", cpu, 100.0 - busy));
        }
        let moved = if app.is_some() { 200_000_000.0 } else { 0.0 };
        second.machine.extend([
            files_value("disks_scan_state", 0, 0.0),
            files_value("disk_failed", 0, 0.0),
            files_value("disk_read_bytes", 0, moved),
            files_value("disk_written_bytes", 0, 0.0),
        ]);
        let used = |program| {
            if app == Some(program) {
                SECOND_NS * 9 / 5
            } else {
                SECOND_NS / 100
            }
        };
        second.processes.push(process(0, used(0), 1 << 30));
        second.processes.push(process(1, used(1), 1 << 30));
        assert_eq!(appender.append(&second, program), Outcome::Written);
    }
    appender.close();
}

fn open(cx: &mut TestAppContext, label: &str) -> Board {
    open_on(cx, recorded(label))
}

fn open_on(cx: &mut TestAppContext, path: PathBuf) -> Board {
    let now = FIRST + MINUTES * 60 + 5;
    let (page, context) = window_from_files_on(cx, REPEATS_ROUTE, path, now);
    let mut board = Board { page, context };
    counted(&mut board);
    board
}

/// The button of `app` in the key of the busy processor.
fn chip((kind, key): (KeyKind, &[u8])) -> &'static str {
    let app = repeats_app_id(Kind::Processor, &(kind, key.to_vec()));
    Box::leak(app.into_boxed_str())
}

/// Lets the page count the day and then the days before it, each at a tick of the window.
fn counted(board: &mut Board) {
    for _ in 0..3 {
        board.page.update(&mut board.context, LiveDashboard::tick);
        board.context.run_until_parked();
    }
}

#[gpui::test]
fn a_minute_later_it_opens_only_the_files_that_are_new(cx: &mut TestAppContext) {
    // Goal: an open page costs a minute's files a minute, not those of its whole hour again.
    // Method: count over twenty minutes, record one more, and see how many files the next count
    // opens: that of the new minute, and the last of the run before, which could have gone on.
    let path = recorded("repeats-again");
    let mut board = open_on(cx, path.clone());
    let read = |board: &mut Board| {
        let page = board.page.read_with(&board.context, |page, _| {
            (
                page.board.repeats.files_read(),
                page.board.repeats.recorded_end(),
            )
        });
        (page.0.unwrap(), page.1.unwrap())
    };
    let (before, end) = read(&mut board);
    assert_eq!(end, FIRST + MINUTES * 60);

    let ticks = MINUTES * 60..(MINUTES + 1) * 60 + 5;
    record(&path, ([2; 16], ticks), two_apps);
    board.page.update(&mut board.context, |page, _| {
        let chart = page.files_chart.as_mut().unwrap();
        chart.window.clock = Box::new(|| wall_second(FIRST + (MINUTES + 1) * 60 + 6));
    });
    counted(&mut board);

    let (after, end) = read(&mut board);
    assert_eq!(end, FIRST + (MINUTES + 1) * 60);
    assert_eq!(after, before + 2);
    board.close();
}

#[gpui::test]
fn it_counts_each_time_and_names_the_app_that_did_most(cx: &mut TestAppContext) {
    // Goal: the reader sees how often it happened and who was behind it. Method: open the page
    // over a Mac that was busy three times.
    let mut board = open(cx, "repeats-counts");

    let leaders = board.page.read_with(&board.context, |page, _| {
        let shown = page.board.repeats.shown().unwrap();
        let mut kinds = shown.kinds.iter();
        let own = kinds.find(|own| own.kind == Kind::Processor).unwrap();
        let counts = own.leaders().into_iter().map(|(_, count)| count);
        counts.collect::<Vec<_>>()
    });

    assert_eq!(leaders, [2, 1]);
    assert!(board.shows("repeats-kind:processor"));
    assert!(board.shows(chip(STEADY_APP)));
    assert!(board.shows(chip(SURGE_APP)));
    assert!(!board.shows("repeats-kind:network"));
    board.close();
}

#[gpui::test]
fn the_length_of_the_times_says_what_it_counts(cx: &mut TestAppContext) {
    // Goal: a reader who sees a busy time average under half learns that a time goes on until it
    // has settled.
    // Method: rest the pointer on the length of the busy processor's times.
    let mut board = open(cx, "repeats-lasted");
    let lasted = board.context.debug_bounds("repeats-lasted:processor");

    board.move_to(lasted.unwrap().center());
    board.context.executor().advance_clock(REST);
    board.context.run_until_parked();

    assert!(board.shows("purpose:3 min in all"));
    board.close();
}

#[gpui::test]
fn what_never_came_back_is_told_apart_from_what_only_seconds_of_it_would(cx: &mut TestAppContext) {
    // Goal: the page never denies a burst that a graph shows, since it counts by the minute.
    // Method: read what it says never happened on a Mac whose processor and disk were busy.
    let mut board = open(cx, "repeats-never");

    assert!(board.shows(
        "repeats-never:No minute had graphics over half busy, memory up by 4 GB, \
         network over 3 MB/s or fans over 2,500 rpm"
    ));
    assert!(board.shows("repeats-never:Memory pressure and heat pressure never rose"));
    board.close();
}

#[gpui::test]
fn two_apps_of_one_name_each_have_a_button(cx: &mut TestAppContext) {
    // Goal: macOS tells VoiceOver of both, though it drops the second of two that answer to one
    // identity. Method: a bundle and a program outside any bundle, both named steady.
    let of_one_name = |program| Program {
        executable_name: b"steady",
        app_path: (program == 0).then_some(b"/Applications/steady.app"),
    };
    let path = recorded_of("repeats-one-name", of_one_name);
    let mut board = open_on(cx, path);

    let bundle = chip((KeyKind::Bundle, b"/Applications/steady.app"));
    let program = chip((KeyKind::Executable, b"steady"));

    assert!(board.shows(bundle));
    assert!(board.shows(program));
    board.close();
}

#[gpui::test]
fn a_press_on_a_time_shows_it_in_every_graph(cx: &mut TestAppContext) {
    // Goal: the count leads to what the graphs show of each time. Method: list the times, press
    // the newest and read the page and the seconds shown.
    let mut board = open(cx, "repeats-press");
    board.press("repeats-kind:processor");

    board.press("repeats-time:processor:0");

    let (route, window) = board.page.read_with(&board.context, |page, _| {
        (page.request.route.clone(), page.view_window().unwrap())
    });
    assert_eq!(route, EVERYTHING_ROUTE);
    assert!(window.contains(FIRST + 16 * 60));
    assert!(window.span < 5 * 60);
    board.close();
}

#[gpui::test]
fn a_press_on_an_app_lists_the_times_it_led(cx: &mut TestAppContext) {
    // Goal: the reader follows one App through the day. Method: list the times and press an App
    // that led two of three.
    let mut board = open(cx, "repeats-apart");
    let steady = chip(STEADY_APP);
    board.press("repeats-kind:processor");
    assert!(board.shows("repeats-time:processor:2"));

    board.press(steady);

    assert!(board.shows("repeats-time:processor:1"));
    assert!(!board.shows("repeats-time:processor:2"));
    board.press(steady);
    assert!(board.shows("repeats-time:processor:2"));
    board.close();
}

#[gpui::test]
fn the_range_is_offered_only_where_something_follows_it(cx: &mut TestAppContext) {
    // Goal: no control on the page does nothing. Method: look for the range's button and the strip
    // with the count alone on the page, and with a graph beside it.
    let mut board = open(cx, "repeats-range");
    let offered = |board: &mut Board| (board.shows("board-earlier"), board.shows("board-strip"));
    let alone = offered(&mut board);

    board.page.update(&mut board.context, |page, cx| {
        let graph = Module::Chart("board-cpu".into());
        let mut modules = page.board.dashboard.modules.clone();
        modules.push((graph, place(0, 20, 12, 8)));
        page.board.dashboard.modules = modules;
        page.submit();
        cx.notify();
    });
    board.context.run_until_parked();

    assert_eq!(alone, (false, false));
    assert_eq!(offered(&mut board), (true, true));
    board.close();
}

#[gpui::test]
fn no_key_moves_a_range_the_page_does_not_show(cx: &mut TestAppContext) {
    // Goal: a key pressed here leaves the range of every other page alone, and T opens no list
    // that takes the next keys unseen. Method: press each key that moves a board through time,
    // with the count alone on the page and then on the page of everything.
    let mut board = open(cx, "repeats-keys");
    let asked = |board: &Board| {
        let page = &board.page;
        page.read_with(&board.context, |page, _| {
            (page.range_label(), page.native.time_menu_open)
        })
    };
    let before = asked(&board);
    for key in ["-", "+", "left", "cmd-z", "t"] {
        board.keys(key);
        assert_eq!(asked(&board), before, "{key}");
    }
    board.page.update(&mut board.context, |page, cx| {
        page.navigate(EVERYTHING_ROUTE, cx);
    });
    board.context.run_until_parked();
    board.keys("+");

    assert_ne!(asked(&board), before);
    board.close();
}

#[gpui::test]
fn the_page_by_app_says_when_none_came_back(cx: &mut TestAppContext) {
    // Goal: an empty list says so. Method: a Mac on which no App came back three times.
    let mut board = open(cx, "repeats-by-app");

    board.press("repeats-choice:By app");

    assert!(board.shows("repeats-none"));
    assert!(!board.shows("repeats-kind:processor"));
    board.close();
}

#[gpui::test]
fn over_a_day_what_happened_tells_of_a_minute_too(cx: &mut TestAppContext) {
    // Goal: the list leaves out nothing for being looked at over a longer range. Method: read the
    // list over a day, whose graphs average ten minutes, on a Mac whose disk was busy in three.
    let path = recorded("repeats-happened");
    let now = FIRST + MINUTES * 60 + 5;
    let (page, context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, now);
    let mut board = Board { page, context };
    board.page.update(&mut board.context, |page, cx| {
        page.set_range(crate::time_range::Range::Last(86_400), cx);
        cx.notify();
    });
    board.context.run_until_parked();

    counted(&mut board);

    let happened = board
        .page
        .read_with(&board.context, |page, _| page.happened_list().unwrap());
    let busy = happened.iter().filter(|told| told.title.contains("disk"));
    let busy: Vec<_> = busy.map(|told| (told.seconds.start - FIRST) / 60).collect();
    assert_eq!(busy, [16, 11, 2]);
    board.close();
}

#[gpui::test]
fn the_drawer_beside_it_draws_every_graph(cx: &mut TestAppContext) {
    // Goal: the user sees what a graph looks like before they add it to a page that has none.
    // Method: edit the page and look for the time the plot of each graph the drawer offers shows.
    let mut board = open(cx, "repeats-drawer");
    let room = gpui::size(gpui::px(1600.0), gpui::px(900.0));
    board.context.simulate_resize(room);

    board
        .page
        .update(&mut board.context, LiveDashboard::edit_begin);
    board.context.run_until_parked();

    let now = board.context.executor().now();
    let blank = board.page.read_with(&board.context, |page, _| {
        let shows = |id: &String| page.plots.axis(&Look::Mini.key(id), now).is_some();
        page.edit_charts()
            .filter(|id| !shows(id))
            .collect::<Vec<_>>()
    });
    assert_eq!(blank, Vec::<String>::new());
    board.close();
}

#[test]
fn a_key_counts_an_app_among_the_others_before_it_cuts_two_names_alike() {
    // Goal: the reader tells two Apps whose names share their first words apart in the key.
    // Method: fit seven Apps, two of them helpers of one program, in a row a little too narrow for
    // all their names, and in one with room for them.
    let named = [
        "node",
        "OrbStack",
        "com.apple.WebKit.WebContent",
        "recording_files",
        "com.apple.WebKit.WebContent.Development",
        "python3.12",
        "Claude",
    ];
    let leaders = named.map(|name| ((KeyKind::Executable, name.as_bytes().into()), 2));
    let alike = text_width("WebKit.WebContent", 12.0);

    let (shown, name_max) = repeats_key_fit(&leaders, 0, 800.0);

    assert_eq!(shown, 5);
    assert!(name_max >= alike);
    assert_eq!(repeats_key_fit(&leaders, 0, 1_100.0).0, 7);
}

#[test]
fn a_key_keeps_room_for_the_times_without_an_app() {
    // Goal: the count of the times without an App is never cut at the end of the row. Method: fit
    // seven Apps beside 120 such times in rows of many widths, and in rows without one that are
    // narrower by what that count takes.
    let leaders = ["node", "OrbStack", "Xcode", "cat", "Claude", "bun", "rustc"]
        .map(|name| ((KeyKind::Executable, name.as_bytes().into()), 2));
    let said = text_width("not recorded 120", 12.0);
    let fitted = |unknown, room| repeats_key_fit(&leaders, unknown, room).0;

    for room in (300_u16..1_200).step_by(10).map(f32::from) {
        assert!(fitted(120, room) <= fitted(0, room - said));
    }
    assert_eq!(fitted(0, 620.0), 7);
    assert!(fitted(120, 620.0) < 7);
}

#[test]
fn the_clock_over_the_days_of_a_week_names_none_of_them() {
    // Goal: the times over a week's lanes hold for each of its days, while a day that begins the
    // evening before says where the next one starts. Method: read the times over both.
    let midnight = crate::chart_axes::day_start(FIRST);
    let day = crate::live_week::DAY;
    let named = |start: u64, span: Span| {
        let times = repeats_times(&(start..start + day), span, 1_000.0);
        let names = times.into_iter().map(|(_, time)| time);
        names.filter(|time| !time.contains(':')).count()
    };

    assert_eq!(named(midnight, Span::Week), 0);
    assert_eq!(named(midnight - day / 2, Span::Day), 1);
}
