use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::ops::Range;
use std::sync::Arc;

use gpui::px;
use num_traits::ToPrimitive;
use recording_files::apps::KeyKind;
use recording_files::level::Level;
use serde_json::{Value, json};

use super::super::board_finer::Reads;
use super::super::tests::{HOUR_SECONDS, MORNING, newest_chosen, wall_second};
use super::super::{Depth, FilesChart, Laid, TooFine, reach_margin};
use super::Ranked;
use crate::charts::TimeWindow;
use crate::charts::condense::Condense;
use crate::charts::content::{Content, Strip, View};
use crate::charts::redrawn::redrawn as seconds_redrawn;
use crate::data::Panel;
#[cfg(feature = "automation")]
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_graphs::Dashboard;
use crate::live_plot::Look;
use crate::live_plot::time::seconds_f64;
use crate::live_projection::files_projection::tests::recording_path;
use crate::live_projection::owner_name;
use crate::time_range;

/// An App of two programs, and one of a single program.
const ALPHA: &str = "process 101 alpha /Applications/Alpha.app
usage faults 20
usage footprint_bytes 3221225472
process 102 helper /Applications/Alpha.app
usage faults 10
usage footprint_bytes 1073741824
";
const BETA: &str = "process 201 beta /Applications/Beta.app
usage faults 6
usage footprint_bytes 2147483648
";

/// How wide the widest graph of a page is, in points.
const PLOT_WIDTH: f64 = 700.0;

/// The board of a stated recording that begins at `MORNING`, and of a dashboard of its own.
struct Board {
    chart: FilesChart,
    /// The second after the recording's last.
    end: u64,
}

impl Board {
    /// `graphs` over a recording named `name` of `length` seconds, each with the processes
    /// `processes` states in it by its place in the recording.
    fn open(name: &str, length: u64, graphs: &[Value], processes: impl Fn(u64) -> String) -> Self {
        let mut stated = String::new();
        for second in 0..length {
            writeln!(stated, "second {}", MORNING + second).unwrap();
            stated.push_str(&processes(second));
        }
        let path = recording_path(name);
        let written = recording_files::stated::write(&stated, &path);
        assert_eq!(written, Ok(length));

        let text = json!({"graphs": graphs, "modules": []}).to_string();
        let mut chart = FilesChart::new(path);
        chart.graphs = Dashboard::described(&text).unwrap().graphs;
        chart.placed = chart.graphs.iter().map(|graph| graph.id.clone()).collect();
        Self {
            chart,
            end: MORNING + length,
        }
    }

    /// Reads the last `length` seconds.
    fn read(&mut self, length: u64) {
        let laid = Laid::Newest(time_range::Range::Last(length));
        let now = wall_second(self.end);
        self.chart.read(laid, now, &newest_chosen()).unwrap();
    }

    fn panel(&self, id: &str) -> &Panel {
        let mut panels = self.chart.panels.iter();
        panels.find(|panel| panel.id == id).unwrap()
    }

    /// The color of the lowest layer of the graph `id`, which draws `name`.
    fn color(&self, id: &str, name: &str) -> &str {
        let lowest = &self.panel(id).lines[0];
        assert_eq!(lowest.name, name);
        &lowest.color
    }

    /// The layers of the graph `id` from the lowest up and the line they end at, each with what
    /// its first point reads, which every other point has to read too.
    fn firsts(&self, id: &str) -> Vec<(&str, Option<f32>)> {
        let lines = self.panel(id).lines.iter().map(|line| {
            let first = line.values.first().copied().flatten();
            assert!(line.values.iter().all(|value| *value == first), "{line:?}");
            (line.name.as_str(), first)
        });
        lines.collect()
    }

    /// The Apps the graph `id` draws on layers of their own, from the lowest up, each with its
    /// color.
    fn layers(&self, id: &str) -> Vec<(String, String)> {
        let lines = self.panel(id).lines.iter();
        let layers = lines.take_while(|line| line.name != "Other apps");
        layers
            .map(|line| (line.name.clone(), line.color.clone()))
            .collect()
    }

    /// The names of `layers`.
    fn drawn(&self, id: &str) -> Vec<String> {
        let layers = self.layers(id).into_iter();
        layers.map(|(name, _)| name).collect()
    }

    /// The Apps the key of the graph `id` names, in its order.
    fn named(&self, id: &str) -> Vec<&str> {
        let panel = self.panel(id);
        let named = panel.board.owners.named.iter();
        named.map(|&line| panel.lines[line].name.as_str()).collect()
    }

    /// Reads the last `length` seconds up to each of `places` in the recording, as a page that
    /// follows the newest second does.
    fn follow(&mut self, length: u64, places: Range<u64>) {
        for place in places {
            self.end = MORNING + place;
            self.read(length);
        }
    }

    /// Reads the last `length` seconds at every second of `places`, and gives how many of the
    /// seconds the graph `id` had drawn looked another way in a later read.
    fn redrawn(&mut self, id: &str, length: u64, places: Range<u64>) -> usize {
        let mut last: Option<(Content, f64)> = None;
        let mut redrawn = 0;
        for place in places {
            self.follow(length, place..place + 1);
            let panel = self.panel(id);
            let window = panel.window.unwrap();
            // A plot trails its window, so it shows a few seconds before it too.
            let margin = reach_margin(length).to_f64().unwrap() / 2.0;
            let [first, end] = [window.first, window.first + window.span].map(seconds_f64);
            let view = View {
                seconds: first - margin..end,
                read: window.first + window.span,
            };
            let pixels_per_second = 2.0 * PLOT_WIDTH / seconds_f64(window.span);
            let strip = Strip::around(&view.seconds, (pixels_per_second, px(250.0), 2.0));
            let next = Content::of((panel.reached(), Look::Page), (strip, &view), 60);
            if let Some((last, last_end)) = &last {
                redrawn += seconds_redrawn(last, &next, &(view.seconds.start..*last_end));
            }
            last = Some((next, end));
        }
        redrawn
    }

    /// `firsts` of a graph whose every point holds a reading.
    fn steady(&self, id: &str) -> Vec<(&str, f32)> {
        let firsts = self.firsts(id).into_iter();
        firsts.map(|(name, first)| (name, first.unwrap())).collect()
    }
}

#[test]
fn a_short_range_that_starts_within_ten_seconds_ranks_its_own_seconds() {
    // Goal: zooming into a few seconds shows who read most in them, wherever they start.
    // Method: read the last five of eight seconds that begin on a whole hour.
    let graph = json!({"id": "faults", "title": "Faults", "reading": "faults", "by": "app"});
    let mut board = Board::open("owners-short", 8, &[graph], |_| [ALPHA, BETA].concat());

    board.read(5);

    let layers = [
        ("Alpha", 30.0),
        ("Beta", 6.0),
        ("Other apps", 0.0),
        ("All apps", 36.0),
    ];
    assert_eq!(board.steady("faults"), layers);
}

#[test]
fn a_graph_of_a_name_draws_each_process_that_bears_it() {
    // Goal: two processes of one program draw apart, and the graph ends at what they hold together.
    // Method: read the memory of the processes of an App of two, beside another App's.
    let graph = json!({
        "id": "memory", "title": "Memory", "reading": "footprint_bytes", "by": "process",
        "named": "Alpha",
    });
    let mut board = Board::open("owners-named", 30, &[graph], |_| [ALPHA, BETA].concat());

    board.read(20);

    let layers = [
        ("alpha 101", 3.0),
        ("helper 102", 1.0),
        ("Other processes", 0.0),
        ("All processes", 4.0),
    ];
    assert_eq!(board.steady("memory"), layers);
}

#[test]
fn the_programs_of_an_app_draw_apart() {
    // Goal: a graph by program tells the programs of one App from each other.
    // Method: read the faults of an App of two programs and of one of a single program.
    let graph = json!({"id": "faults", "title": "Faults", "reading": "faults", "by": "program"});
    let mut board = Board::open("owners-program", 30, &[graph], |_| [ALPHA, BETA].concat());

    board.read(20);

    let layers = [
        ("alpha", 20.0),
        ("helper", 10.0),
        ("beta", 6.0),
        ("Other programs", 0.0),
        ("All programs", 36.0),
    ];
    assert_eq!(board.steady("faults"), layers);
}

#[test]
fn a_key_names_as_many_as_its_graph_asks_and_the_graph_draws_all() {
    // Goal: an App without a name in the key still has a layer in its own color.
    // Method: name one of the two Apps.
    let graph = json!({
        "id": "faults", "title": "Faults", "reading": "faults", "by": "app", "apart": 1,
    });
    let mut board = Board::open("owners-apart", 30, &[graph], |_| [ALPHA, BETA].concat());

    board.read(20);

    let layers = [
        ("Alpha", 30.0),
        ("Beta", 6.0),
        ("Other apps", 0.0),
        ("All apps", 36.0),
    ];
    assert_eq!(board.steady("faults"), layers);
    assert_eq!(board.named("faults"), ["Alpha"]);
}

#[test]
fn a_name_nobody_bears_reads_zero() {
    // Goal: a program that is not running used nothing, which differs from a missing reading.
    // Method: ask for a name no process has.
    let graph = json!({
        "id": "faults", "title": "Faults", "reading": "faults", "by": "process", "named": "gamma",
    });
    let mut board = Board::open("owners-nobody", 30, &[graph], |_| ALPHA.into());

    board.read(20);

    let layers = [("Other processes", 0.0), ("All processes", 0.0)];
    assert_eq!(board.steady("faults"), layers);
}

#[test]
fn a_long_range_draws_whom_it_reads_most_of() {
    // Goal: a range drawn from ten-second means names the same Apps as one drawn by the second.
    // Method: draw just over half an hour, past which a board reads no single second.
    let graph = json!({"id": "faults", "title": "Faults", "reading": "faults", "by": "app"});
    let mut board = Board::open("owners-long", 1_900, &[graph], |_| [ALPHA, BETA].concat());

    board.read(1_810);

    assert_eq!(board.chart.points.level(), Level::TenSeconds);
    let layers = [
        ("Alpha", 30.0),
        ("Beta", 6.0),
        ("Other apps", 0.0),
        ("All apps", 36.0),
    ];
    assert_eq!(board.steady("faults"), layers);
}

#[test]
fn an_app_that_is_never_a_point_tall_has_no_layer_however_long_it_ran() {
    // Goal: the many Apps that do next to nothing all day cost no reading or drawing of their own,
    // and one that worked for a few seconds has a layer, in a graph of what the table ranks and in
    // one that ranks its own.
    // Method: run a quiet App for over half an hour, with one second in which it would stand over a
    // point tall alone, beside a loud one that works for twenty seconds and another that works for
    // five.
    let graph = json!({
        "id": "faults", "title": "Faults", "reading": "faults", "by": "app", "apart": 1,
    });
    let disk = json!({
        "id": "disk", "title": "Disk", "reading": "disk_bytes", "by": "app", "apart": 1,
    });
    let app = |pid: u64, name: &str, used: u64| {
        format!(
            "process {pid} {name} /Applications/{name}.app\nusage faults {used}\n\
             usage disk_read_bytes {used}\n"
        )
    };
    let mut board = Board::open("owners-never-tall", 1_900, &[graph, disk], |second| {
        let quiet = if second == 900 { 3_000_000 } else { 100_000 };
        let mut processes = app(201, "Quiet", quiet);
        if (1_200..1_220).contains(&second) {
            processes += &app(101, "Loud", 500_000_000);
        }
        if (1_000..1_005).contains(&second) {
            processes += &app(301, "Brief", 200_000_000);
        }
        processes
    });

    board.read(1_810);

    assert_eq!(board.chart.points.level(), Level::TenSeconds);
    assert_eq!(board.drawn("faults"), ["Loud", "Brief"]);
    assert_eq!(board.drawn("disk"), ["Loud", "Brief"]);
}

#[test]
fn the_one_name_in_a_key_follows_who_reads_most() {
    // Goal: the key of a graph that follows the newest second never keeps naming an App that
    // stopped reading most.
    // Method: read while the first App leads and again once the second has led for the range.
    let graph = json!({
        "id": "faults", "title": "Faults", "reading": "faults", "by": "app", "apart": 1,
    });
    let quiet = "process 101 alpha /Applications/Alpha.app\nusage faults 1\n";
    let mut board = Board::open("owners-follow", 80, &[graph], |second| {
        let first = if second < 50 { ALPHA } else { quiet };
        [first, BETA].concat()
    });
    board.end = MORNING + 40;
    board.read(20);
    assert_eq!(board.named("faults"), ["Alpha"]);

    board.end = MORNING + 80;
    board.read(20);

    assert_eq!(board.named("faults"), ["Beta"]);
}

#[test]
fn a_graph_ranks_its_own_apps_again_once_a_drag_ends() {
    // Goal: a graph that asks the recording for its Apps names them in the order of what they did
    // in the range the user let go of, though the drag had read that range already.
    // Method: drag forty seconds in which the first App leads on to forty in which the second did a
    // little more, too little to pass it while the range moves, and let go there.
    let graph = json!({"id": "faults", "title": "Faults", "reading": "faults", "by": "app"});
    let quiet = "process 101 alpha /Applications/Alpha.app\nusage faults 1\n";
    let mut board = Board::open("owners-let-go", 80, &[graph], |second| {
        let first = if second < 40 { ALPHA } else { quiet };
        [first, BETA].concat()
    });
    let hold = |board: &mut Board, first: u64, depth: Depth| {
        let laid = Laid::Held(TimeWindow {
            first: MORNING + first,
            span: 40,
        });
        board.chart.depth = depth;
        let now = wall_second(board.end);
        board.chart.read(laid, now, &newest_chosen()).unwrap();
        board.named("faults").join(" ")
    };

    assert_eq!(hold(&mut board, 0, Depth::Full), "Alpha Beta");
    assert_eq!(hold(&mut board, 34, Depth::Dragged), "Alpha Beta");
    assert_eq!(hold(&mut board, 34, Depth::Full), "Beta Alpha");
}

#[test]
fn a_window_draws_its_other_graphs_before_it_ranks_anyone() {
    // Goal: ranking everyone over a long range holds up no graph that doesn't need it.
    // Method: read a graph of its own question beside one of the table's Apps in a window, which
    // reads again once it published, and compare what the two reads drew.
    let graphs = [
        json!({"id": "memory", "title": "Memory", "reading": "footprint_bytes", "by": "app"}),
        json!({"id": "faults", "title": "Faults", "reading": "faults", "by": "app"}),
    ];
    let mut board = Board::open("owners-window", 30, &graphs, |_| ALPHA.into());
    board.chart.wake_with(Arc::new(|| {}));

    board.read(20);

    let memory = [("Alpha", 4.0), ("Other apps", 0.0), ("All apps", 4.0)];
    assert_eq!(board.steady("memory"), memory);
    assert!(board.chart.owners.awaited);
    let unread = [("Other apps", None), ("All apps", None)];
    assert_eq!(board.firsts("faults"), unread);

    board.read(20);

    let faults = [("Alpha", 30.0), ("Other apps", 0.0), ("All apps", 30.0)];
    assert_eq!(board.steady("faults"), faults);
    assert!(!board.chart.owners.awaited);
}

#[test]
fn an_app_has_its_color_in_every_graph_and_a_program_has_another() {
    // Goal: a color on a board names one App, whichever way a graph asks for it.
    // Method: draw an App in a graph the table of Apps ranks and in one that asks for itself, and
    // its first program in a third.
    let graphs = [
        json!({"id": "memory", "title": "Memory", "reading": "footprint_bytes", "by": "app"}),
        json!({"id": "faults", "title": "Faults", "reading": "faults", "by": "app"}),
        json!({"id": "programs", "title": "Programs", "reading": "faults", "by": "program"}),
    ];
    let mut board = Board::open("owners-colors", 30, &graphs, |_| ALPHA.into());

    board.read(20);

    let app = board.color("memory", "Alpha");
    assert_eq!(board.color("faults", "Alpha"), app);
    assert_ne!(board.color("programs", "alpha"), app);
}

#[test]
fn two_apps_that_trade_places_ask_nothing_new() {
    // Goal: a new order alone reads no file again.
    // Method: read while one App leads and again once the other has, and compare what is asked.
    let graph = json!({"id": "faults", "title": "Faults", "reading": "faults", "by": "app"});
    let quiet = "process 101 alpha /Applications/Alpha.app\nusage faults 1\n";
    let mut board = Board::open("owners-traded", 80, &[graph], |second| {
        let first = if second < 50 { ALPHA } else { quiet };
        [first, BETA].concat()
    });
    board.end = MORNING + 40;
    board.read(20);
    let asked = board.chart.board_questions(Level::Second);
    assert_eq!(board.steady("faults")[0].0, "Alpha");

    board.end = MORNING + 80;
    board.read(20);

    assert_eq!(board.steady("faults")[0].0, "Beta");
    assert_eq!(board.chart.board_questions(Level::Second), asked);
}

#[test]
fn a_range_of_seconds_asks_for_the_graphs_out_of_view_too() {
    // Goal: scrolling among the graphs of a short range reads no second again, while a long range
    // reads only for those in view.
    // Method: read with one of two graphs in view.
    let graphs = [
        json!({"id": "faults", "title": "Faults", "reading": "faults", "by": "app"}),
        json!({"id": "calls", "title": "Calls", "reading": "unix_syscalls", "by": "app"}),
    ];
    let mut board = Board::open("owners-view", 30, &graphs, |_| ALPHA.into());
    let shown = std::iter::once("faults".to_owned()).collect();
    board.chart.window.shown = Some(shown);

    board.read(20);

    assert_eq!(board.chart.board_questions(Level::Second).len(), 2);
    assert_eq!(board.chart.board_questions(Level::TenSeconds).len(), 1);
}

#[test]
fn a_graph_left_off_the_page_asks_nothing() {
    // Goal: a graph the user may add costs nothing until they do.
    // Method: place one of two graphs, and read with it in view.
    let graphs = [
        json!({"id": "faults", "title": "Faults", "reading": "faults", "by": "app"}),
        json!({"id": "calls", "title": "Calls", "reading": "unix_syscalls", "by": "app"}),
    ];
    let mut board = Board::open("owners-unplaced", 30, &graphs, |_| ALPHA.into());
    board.chart.placed.remove("calls");
    let shown = std::iter::once("faults".to_owned()).collect();
    board.chart.window.shown = Some(shown);

    board.read(20);

    assert_eq!(board.chart.board_questions(Level::Second).len(), 1);
}

#[test]
fn a_graph_added_after_a_read_of_every_graph_is_read_for() {
    // Goal: a graph added over a recording that no longer grows draws, though no tick reads it.
    // Method: read before a frame shows what is in view, and then draw a graph that had no place.
    let graph = json!({"id": "faults", "title": "Faults", "reading": "faults", "by": "app"});
    let mut board = Board::open("owners-added", 30, &[graph], |_| ALPHA.into());
    board.chart.placed.clear();
    board.read(20);

    let shown = std::iter::once("faults".to_owned()).collect();
    board.chart.window.shown = Some(shown);

    assert!(!board.chart.read_for_layout());
}

#[test]
fn a_range_of_another_length_forgets_whom_the_last_one_drew() {
    // Goal: widening the range holds up no graph either, and names nobody by the shorter range.
    // Method: rank twenty seconds in a window, and then read half an hour.
    let graph = json!({"id": "faults", "title": "Faults", "reading": "faults", "by": "app"});
    let mut board = Board::open("owners-widened", 1_900, &[graph], |_| ALPHA.into());
    board.chart.wake_with(Arc::new(|| {}));
    board.read(20);
    board.read(20);
    assert!(!board.chart.owners.awaited);

    board.read(1_800);

    assert!(board.chart.owners.awaited);
    let unread = [("Other apps", None), ("All apps", None)];
    assert_eq!(board.firsts("faults"), unread);
}

#[test]
fn a_page_left_while_its_graphs_wait_asks_for_no_further_read() {
    // Goal: moving on from a board before it ranked anyone leaves no page that reads for ever.
    // Method: read a graph of its own question once in a window, and then a dashboard
    // without it.
    let graph = json!({"id": "faults", "title": "Faults", "reading": "faults", "by": "app"});
    let mut board = Board::open("owners-left", 30, &[graph], |_| ALPHA.into());
    board.chart.wake_with(Arc::new(|| {}));
    board.read(20);
    assert!(board.chart.owners.awaited);

    board.chart.placed.clear();
    board.chart.window.shown = Some(BTreeSet::new());
    board.read(20);

    assert!(!board.chart.owners.awaited);
}

/// What ranks the owners of the wall seconds `seconds`, as its level and its own seconds.
fn ranked(seconds: Range<u64>) -> (Level, Range<u64>) {
    let ranked = Ranked::of(&seconds);
    (ranked.level, ranked.seconds)
}

#[test]
fn a_range_of_under_a_hundred_seconds_ranks_each_of_them() {
    assert_eq!(ranked(6_003..6_102), (Level::Second, 6_003..6_102));
}

#[test]
fn a_range_of_a_hundred_seconds_ranks_the_tens_that_start_in_it() {
    assert_eq!(ranked(6_003..6_103), (Level::TenSeconds, 6_010..6_110));
}

#[test]
fn a_day_ranks_its_hours_and_its_newest_minute() {
    let day = 86_400 + 1_805..2 * 86_400 + 1_805;
    let hours = 86_400 + 3_600..2 * 86_400 + 1_860;
    assert_eq!(ranked(day), (Level::Hour, hours));
}

#[test]
fn a_recording_a_minute_longer_keeps_whom_it_drew() {
    // Goal: a new recording's range grows each minute without emptying its graphs.
    // Method: compare what ranks ten minutes with what ranks eleven, whose spans are longer.
    let (ten, eleven) = (Ranked::of(&(6_000..6_540)), Ranked::of(&(6_000..6_600)));

    assert!(ten.level < eleven.level);
    assert!(ten.as_long_as(&eleven));
}

#[test]
fn an_hour_says_little_of_a_day() {
    let hour = Ranked::of(&(82_800..86_400));
    let day = Ranked::of(&(0..86_400));

    assert!(!hour.as_long_as(&day));
}

/// A dashboard of the user's own reaches a window by command alone.
#[cfg(feature = "automation")]
mod in_a_window {
    use std::path::PathBuf;
    use std::time::Duration;

    use gpui::{Entity, TestAppContext, VisualTestContext};
    use recording_files::lifecycle::{Appender, Recording};

    use super::super::super::everything_tests::append_tick;
    use super::super::super::tests::{HOUR_SECONDS, set_mode, window_from_files_on};
    use super::*;
    use crate::live_dashboard::LiveDashboard;
    use crate::live_dashboard::input_tests::close_dashboard_window;
    use crate::live_projection::files_projection::tests::appender_start;

    /// Far more tasks than a page runs before it rests.
    const TASKS_MAX: usize = 1_000;

    /// The memory of each program, `rows` high.
    fn own_dashboard(rows: u32) -> Dashboard {
        let text = json!({
            "graphs": [{
                "id": "own", "title": "Memory", "reading": "footprint_bytes", "by": "program",
            }],
            "modules": [{"show": "own", "column": 0, "row": 0, "columns": 12, "rows": rows}],
        });
        Dashboard::described(&text.to_string()).unwrap()
    }

    /// A live board over an hour, whose charts rest between their points, that shows the memory of
    /// each program and nothing else.
    struct Hour {
        path: PathBuf,
        appender: Appender,
        page: Entity<LiveDashboard>,
        context: VisualTestContext,
    }

    impl Hour {
        fn open(cx: &mut TestAppContext, name: &str) -> Self {
            let path = recording_path(name);
            let recording = Recording::open(&path).unwrap();
            let mut appender = appender_start(&recording, [1; 16]);
            for tick in 0..=60 {
                append_tick(&mut appender, tick, false);
            }
            let clock = MORNING + 61;
            let (page, mut context) =
                window_from_files_on(cx, EVERYTHING_ROUTE, path.clone(), clock);
            let dashboard = own_dashboard(5);
            // Every read takes longer than a frame waits for one.
            context.executor().set_block_on_ticks(0..=0);
            page.update(&mut context, |page, cx| {
                page.files_chart_wake_with(Arc::new(|| {}));
                page.set_range(time_range::Range::Last(HOUR_SECONDS), cx);
                page.board_show(dashboard, cx);
            });
            Self {
                path,
                appender,
                page,
                context,
            }
        }

        /// What the graph says once it waits, with the page's tasks run up to there.
        fn waits(&self) -> Value {
            let executor = self.context.executor();
            let mut states = (0..TASKS_MAX).map(|_| {
                assert!(executor.tick(), "the graph never waited");
                self.graph()
            });
            states.find(|graph| graph["awaited"] == true).unwrap()
        }

        /// Each word the graph says while the page's tasks run to the end.
        fn notices(&self) -> Vec<Value> {
            let executor = self.context.executor();
            let steps = (0..TASKS_MAX).take_while(|_| executor.tick());
            steps.map(|_| self.graph()["notice"].clone()).collect()
        }

        /// Moves the clock on by `passed` and ticks the window, while what it reads goes on.
        fn time_passes(&mut self, passed: Duration) {
            let scheduler = self.context.dispatcher.scheduler();
            scheduler.clock().advance(passed);
            self.page
                .update(&mut self.context, LiveDashboard::files_chart_tick);
        }

        /// How many frames the window drew.
        fn frames(&self) -> u64 {
            self.page.read_with(&self.context, |page, _| page.renders)
        }

        /// What the graph says.
        fn graph(&self) -> Value {
            let report = self
                .page
                .read_with(&self.context, |page, _| page.board_report());
            report["charts"][0].clone()
        }

        fn close(mut self) {
            self.appender.close();
            close_dashboard_window(&mut self.context, &self.page);
        }
    }

    #[gpui::test]
    fn a_graph_of_a_long_range_draws_without_waiting_for_the_next_point(cx: &mut TestAppContext) {
        // Goal: a graph that waited for the others draws at once, and not up to a minute later,
        // when a long range next gains a point.
        // Method: read the page once it has nothing left to do.
        let hour = Hour::open(cx, "owners-rest");

        hour.context.run_until_parked();

        let graph = hour.graph();
        assert_eq!(graph["awaited"], false);
        assert_eq!(graph["reading"], "1.0 GB");
        hour.close();
    }

    #[gpui::test]
    fn a_dashboard_that_only_lays_its_graphs_out_anew_draws_them(cx: &mut TestAppContext) {
        // Goal: a taller graph never empties the page, though it reads what it read before.
        // Method: show the graph a row higher once it has drawn.
        let mut hour = Hour::open(cx, "owners-laid-out");
        hour.context.run_until_parked();

        hour.page.update(&mut hour.context, |page, cx| {
            page.board_show(own_dashboard(6), cx);
        });
        hour.context.run_until_parked();

        assert_eq!(hour.graph()["reading"], "1.0 GB");
        hour.close();
    }

    #[gpui::test]
    fn a_graph_no_read_covers_yet_does_not_say_it_has_no_readings(cx: &mut TestAppContext) {
        // Goal: a graph just added, or scrolled into view, never claims the recording holds
        // nothing of it before a read asked.
        // Method: run the page's tasks one at a time to the end and keep each word it says.
        let hour = Hour::open(cx, "owners-uncovered");

        let notices = hour.notices();

        assert!(notices.iter().all(Value::is_null), "{notices:?}");
        hour.close();
    }

    #[gpui::test]
    fn a_graph_read_before_it_draws_does_not_say_it_has_no_readings(cx: &mut TestAppContext) {
        // Goal: a short range, which reads every graph and draws those in view, never claims the
        // recording holds nothing of a graph it is yet to draw.
        // Method: show another graph over a minute, and run the page's tasks one at a time to the
        // end.
        let mut hour = Hour::open(cx, "owners-undrawn");
        hour.page.update(&mut hour.context, |page, cx| {
            page.set_range(time_range::Range::Last(60), cx);
        });
        hour.context.run_until_parked();
        let text = json!({
            "graphs": [{"id": "busy", "title": "Busy", "reading": "cpu_percent"}],
            "modules": [{"show": "busy", "column": 0, "row": 0, "columns": 12, "rows": 5}],
        });
        let dashboard = Dashboard::described(&text.to_string()).unwrap();

        hour.page.update(&mut hour.context, |page, cx| {
            page.board_show(dashboard, cx);
        });
        let notices = hour.notices();

        assert!(notices.iter().all(Value::is_null), "{notices:?}");
        assert_ne!(hour.graph()["reading"], Value::Null);
        hour.close();
    }

    #[gpui::test]
    fn a_graph_that_waits_does_not_say_it_has_no_readings(cx: &mut TestAppContext) {
        // Goal: a graph about to draw never claims the recording holds nothing of it.
        // Method: run the page's tasks one at a time until the graph waits.
        let hour = Hour::open(cx, "owners-waits");

        let waits = hour.waits();

        assert_eq!(waits["notice"], Value::Null);
        assert_eq!(waits["reading"], Value::Null);
        hour.close();
    }

    #[gpui::test]
    fn a_graph_that_waits_gives_neither_names_nor_limits(cx: &mut TestAppContext) {
        // Goal: a graph about to draw shows no dash beside a name, which would say that nothing was
        // read, and no limit that is made up and jumps once the graph draws.
        // Method: draw the window once the graph waits and once it drew, and read each time how
        // many names it gives and whether its limits stand in the window.
        let mut hour = Hour::open(cx, "owners-bare");
        let shown = |hour: &mut Hour| {
            hour.context.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            let names = hour.graph()["lines"].as_array().unwrap().len();
            (
                names,
                hour.context.debug_bounds("board-limits:own").is_some(),
            )
        };

        hour.waits();
        let waiting = shown(&mut hour);
        hour.context.run_until_parked();
        let drawn = shown(&mut hour);

        assert_eq!(waiting, (0, false));
        assert_eq!(drawn, (2, true));
        hour.close();
    }

    #[gpui::test]
    fn a_graph_that_waits_long_says_so(cx: &mut TestAppContext) {
        // Goal: a graph of a week, which takes seconds to rank, never looks broken meanwhile.
        // Method: let time pass for a graph that waits, and tick the window.
        let mut hour = Hour::open(cx, "owners-long-wait");
        hour.waits();
        let frames = hour.frames();

        hour.time_passes(Duration::from_millis(500));

        assert_eq!(hour.graph()["notice"], "Loading");
        // The word stands from then on, so no later tick draws the window for it.
        hour.time_passes(Duration::from_millis(250));
        assert_eq!(hour.frames(), frames + 1);
        hour.close();
    }

    #[gpui::test]
    fn a_graph_that_waits_briefly_says_nothing(cx: &mut TestAppContext) {
        // Goal: a word never flickers in a graph each time the user picks another range.
        // Method: tick the window just before the wait is long.
        let mut hour = Hour::open(cx, "owners-brief-wait");
        hour.waits();

        hour.time_passes(Duration::from_millis(499));

        assert_eq!(hour.graph()["awaited"], true);
        assert_eq!(hour.graph()["notice"], Value::Null);
        hour.close();
    }

    #[gpui::test]
    fn graphs_that_cannot_be_ranked_wait_for_the_next_tick(cx: &mut TestAppContext) {
        // Goal: a recording whose files fail to read never keeps a core busy.
        // Method: show as much as the recording holds, which a failed read no longer knows, take
        // away the permission to list it once the graph waits, and run the page's tasks.
        let mut hour = Hour::open(cx, "owners-fail");
        hour.page.update(&mut hour.context, |page, cx| {
            page.set_range(time_range::Range::History, cx);
        });
        hour.waits();

        set_mode(&hour.path, 0o300);
        let rests = (0..TASKS_MAX).any(|_| !hour.context.executor().tick());
        set_mode(&hour.path, 0o700);

        let failed = |page: &LiveDashboard, _: &_| page.files_read_failed();
        assert!(hour.page.read_with(&hour.context, failed));
        assert!(rests);
        hour.close();
    }
}

#[test]
fn a_graph_that_ranks_its_own_apps_draws_the_one_singled_out() {
    // Goal: an App singled out is followed in every graph by App, those that ask for a reading the
    // table doesn't list too, however little it did.
    // Method: single out the App that read less of the two, where a graph has room for one.
    let graph = json!({"id": "faults", "title": "Faults", "reading": "faults", "by": "app",
        "apart": 1});
    let mut board = Board::open("owners-singled", 8, &[graph], |_| [ALPHA, BETA].concat());
    board.read(5);
    assert_eq!(board.steady("faults")[0], ("Alpha", 30.0));

    let beta = (KeyKind::Bundle, b"/Applications/Beta.app".to_vec());
    board.chart.board_single_out(Some(&beta));
    board.read(5);

    assert_eq!(board.steady("faults"), [("Beta", 6.0)]);
}

#[test]
fn a_process_singled_out_is_read_without_the_others() {
    // Goal: following one process over a day takes about a second and not minutes, since it needs
    // nothing of the thousands that ran beside it.
    // Method: single out one of three processes, and read what the graph draws, whom it ranks
    // and whom its question leaves out.
    let graph = json!({"id": "faults", "title": "Faults", "reading": "faults", "by": "process"});
    let mut board = Board::open("owners-process", 8, &[graph], |_| [ALPHA, BETA].concat());
    board.read(5);
    let (beta, measure) = {
        let (_, split) = board.chart.graphs.splits().next().unwrap();
        let layers =
            (0..3).filter_map(|layer| board.chart.app_colors.board_app_at("faults", layer));
        let mut betas = layers.filter(|key| owner_name(key.0, &key.1) == "beta 201");
        (betas.next().unwrap().clone(), split.measure)
    };
    let level = board.chart.points.level();
    assert_eq!(board.chart.board_rankings_read(level).len(), 1);

    board.chart.board_single_out(Some(&beta));
    board.read(5);

    assert_eq!(board.steady("faults"), [("beta 201", 6.0)]);
    assert_eq!(board.chart.board_rankings_read(level), []);
    let [question] = board.chart.board_questions(level).try_into().unwrap();
    let ranked = board.chart.points.ranked(&question, measure);
    let ranked = ranked.unwrap();
    let read = ranked.ranked().iter();
    let read: Vec<_> = read
        .map(|owner| owner_name(owner.kind, &owner.key))
        .collect();
    assert_eq!(read, ["beta 201"]);
}

#[test]
fn the_minutes_are_decoded_once_for_every_graph_only_their_rows_answer() {
    // Goal: a day whose graphs take several reads draws in one pass over its minutes and not one
    // for each graph that no file keeps sums for, which took half a second each.
    // Method: draw three such graphs of four hours as busiest stretches from one read, from one
    // for all three, and from one each, and compare what they draw and the minutes opened.
    let graph = |by: &str| {
        let id = format!("faults-{by}");
        json!({"id": id, "title": "Faults", "reading": "faults", "by": by})
    };
    let graphs = ["app", "program", "process"].map(graph);
    let refused = |reads| {
        let read = TooFine {
            seconds: HOUR_SECONDS,
            level: Level::TenSeconds,
            retried_from: MORNING + HOUR_SECONDS,
        };
        Some((read, reads))
    };
    let ways = [
        ("owners-rows-one", None),
        ("owners-rows-shared", refused(Reads::One)),
        ("owners-rows-each", refused(Reads::RowsTogether)),
    ];

    let read = ways.map(|(name, refused)| {
        let processes = |_| [ALPHA, BETA].concat();
        let mut board = Board::open(name, 130, &graphs, processes);
        board.chart.condense = Condense::BusiestStretch;
        board.chart.finer.refused = refused;
        board.chart.range_picked = Some(MORNING);
        board.read(4 * HOUR_SECONDS);

        let chart = &mut board.chart;
        assert_eq!(chart.graphed().level(), Level::TenSeconds);
        let lines = chart.panels.iter().map(|panel| panel.lines.clone());
        let lines: Vec<_> = lines.collect();
        let opened = chart.readers.levels.get(Level::TenSeconds).files_read();
        (lines, opened)
    });

    let [
        (one, one_opened),
        (shared, shared_opened),
        (each, each_opened),
    ] = read;
    assert_eq!(shared, one);
    assert_eq!(each, one);
    assert_eq!(shared_opened, one_opened);
    assert!(each_opened > one_opened);
}

/// A process that is an App of its own, named `name`, and reads `amount` of what the graphs of
/// `both_ways` split.
fn reads(name: &str, pid: u32, amount: u64) -> String {
    format!(
        "process {pid} {name} /Applications/{name}.app\nusage faults {amount}\n\
         usage footprint_bytes {}\n",
        amount << 30
    )
}

/// What forty Apps that come and go read at `second`, each in bursts of a length and a size of its
/// own, from ones that fill the graph to ones nobody sees.
fn a_busy_mac(second: u64) -> String {
    let apps = (0..40_u32).filter_map(|pid| {
        let app = u64::from(pid);
        let burst = 3 + app * 7 % 23;
        // A step of a fixed random walk, so every run draws the same Apps.
        let turn = (second / burst * 40 + app).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 56;
        let faults = (turn * (app % 5 + 1) + second % 3) * (1 + app % 11);
        turn.is_multiple_of(3)
            .then(|| reads(&format!("App{app}"), 1_000 + pid, faults))
    });
    apps.collect()
}

#[test]
fn no_second_changes_its_look_while_the_page_follows_a_busy_mac() {
    // Goal: an App has one color and one place for as long as the user sees it.
    // Method: follow forty Apps that start and stop all the time for two minutes, and compare what
    // each read draws of the seconds the last one drew too.
    let mut board = Board::open("owners-busy", 180, &both_ways(4), a_busy_mac);

    for id in ["memory", "faults"] {
        assert_eq!(board.redrawn(id, 60, 60..180), 0, "{id}");
    }
}

/// What the tools of a build read at `second`: three start in every one, run for up to 21 seconds
/// and never come back, so a minute shows about two hundred.
fn a_build(second: u32) -> String {
    let first = second.saturating_sub(21) * 3;
    let tools = (first..(second + 1) * 3).filter_map(|tool| {
        let end = tool / 3 + 2 + tool * 7 % 20;
        let faults = u64::from(1 + tool * 37 % 97);
        (second < end).then(|| reads(&format!("Tool{tool}"), 1_000 + tool, faults))
    });
    tools.collect()
}

#[test]
fn no_second_changes_its_look_while_a_build_runs_hundreds_of_tools() {
    // Goal: an App keeps its color however many run beside it. A graph with fewer layers than Apps
    // drew some of them gray and gave them a color once another had left.
    // Method: follow a build for two minutes, and compare what each read draws of the seconds the
    // last one drew too.
    let mut board = Board::open("owners-build", 180, &both_ways(4), |second| {
        a_build(second.to_u32().unwrap())
    });

    for id in ["memory", "faults"] {
        assert_eq!(board.redrawn(id, 60, 60..180), 0, "{id}");
        assert!(board.layers(id).len() > 150, "{id}");
    }
}

/// A graph whose Apps the table ranks and one that asks for its own, whose keys name `apart` each.
fn both_ways(apart: usize) -> [Value; 2] {
    [("memory", "footprint_bytes"), ("faults", "faults")].map(|(id, reading)| {
        json!({"id": id, "title": id, "reading": reading, "by": "app", "apart": apart})
    })
}

#[test]
fn the_layers_keep_their_places_as_the_range_slides() {
    // Goal: a second already drawn never changes color because another App now reads more.
    // Method: follow the newest second while the App of the upper layer grows to three times the
    // other, over a range the first seconds have left.
    let mut board = Board::open("owners-places", 60, &both_ways(2), |second| {
        let late = if second < 20 { 10 } else { 90 };
        [reads("Early", 101, 30), reads("Late", 201, late)].concat()
    });
    board.follow(10, 15..16);
    let before = ["memory", "faults"].map(|id| board.layers(id));
    assert_eq!(board.drawn("memory"), ["Early", "Late"]);

    board.follow(10, 16..60);

    assert_eq!(["memory", "faults"].map(|id| board.layers(id)), before);
}

#[test]
fn an_app_that_stopped_keeps_its_layer_until_the_plot_shows_none_of_it() {
    // Goal: the seconds an App ran in look the same from the right edge of the plot to the left,
    // where the plot still shows some that left the range.
    // Method: one App under another stops, and the page follows until long after.
    let mut board = Board::open("owners-leaves", 70, &both_ways(2), |second| {
        let builder = if second < 20 {
            reads("Builder", 101, 50)
        } else {
            String::new()
        };
        [builder, reads("Steady", 201, 40)].concat()
    });
    let margin = reach_margin(10);
    board.follow(10, 15..16);
    let before = ["memory", "faults"].map(|id| board.layers(id));
    assert_eq!(board.drawn("memory"), ["Builder", "Steady"]);

    for place in 16..29 + margin {
        board.follow(10, place..place + 1);
        assert_eq!(["memory", "faults"].map(|id| board.layers(id)), before);
    }
    board.follow(10, 29 + margin..30 + margin);

    assert_eq!(
        ["memory", "faults"].map(|id| board.drawn(id)),
        [["Steady"]; 2]
    );
}

#[test]
fn an_app_that_starts_draws_over_the_others() {
    // Goal: an App that keeps the Mac busy from now on moves nothing that was drawn before it.
    // Method: a third App starts and reads more than both that ran, and the key names two.
    let mut board = Board::open("owners-takes", 60, &both_ways(2), |second| {
        let hog = if second < 20 { 0 } else { 400 };
        [
            reads("Lesser", 101, 10),
            reads("Steady", 201, 30),
            reads("Hog", 301, hog),
        ]
        .concat()
    });
    board.follow(10, 15..16);
    let before = board.layers("memory");
    assert_eq!(board.drawn("memory"), ["Steady", "Lesser"]);

    board.follow(10, 16..60);

    for id in ["memory", "faults"] {
        assert_eq!(board.drawn(id), ["Steady", "Lesser", "Hog"]);
        assert_eq!(board.layers(id)[..2], before);
        assert_eq!(board.named(id), ["Steady", "Hog"]);
    }
}

#[test]
fn the_apps_still_running_are_named_once_the_others_left() {
    // Goal: once a build ends, the key names those still at work.
    // Method: two Apps read a hundred times what a third does and stop, and the page follows.
    let mut board = Board::open("owners-quiet", 60, &both_ways(2), |second| {
        let builders = [reads("Builder", 101, 500), reads("Linker", 201, 400)].concat();
        let builders = if second < 20 { builders } else { String::new() };
        [builders, reads("Small", 301, 5)].concat()
    });
    board.follow(10, 15..29);
    assert_eq!(board.named("memory"), ["Builder", "Linker"]);

    board.follow(10, 29..32);

    assert_eq!(board.named("memory"), ["Small"]);
    assert_eq!(board.named("faults"), ["Small"]);
}

#[test]
fn a_build_that_ended_gives_its_names_away_after_a_minute() {
    // Goal: programs that wait for the next build don't keep the key from those at work.
    // Method: an App stops for a second to a thousandth of what it read, beside one that reads a
    // tenth of it all along.
    let mut board = Board::open("owners-once", 120, &both_ways(1), |second| {
        let builder = if second < 20 { 5_000 } else { 5 };
        [reads("Builder", 101, builder), reads("Steady", 201, 500)].concat()
    });
    board.follow(10, 15..80);
    let mut named = vec![board.named("memory").concat()];

    for place in 80..120 {
        board.follow(10, place..place + 1);
        assert_eq!(board.named("faults"), board.named("memory"));
        named.push(board.named("memory").concat());
    }

    named.dedup();
    assert_eq!(named, ["Builder", "Steady"]);
}

#[test]
fn no_owners_are_ranked_over_spans_that_start_outside_the_range() {
    // Goal: a range too busy to rank says so instead of ranking nobody, which drew it empty.
    // Method: take longer and longer spans of five minutes that no ten minutes start in.
    let seconds = 1_798_157_560..1_798_157_861;
    let ranked = Ranked::of(&seconds);

    let minutes = ranked.longer(&seconds).unwrap();

    assert_eq!(minutes.level, Level::Minute);
    assert_eq!(minutes.seconds, 1_798_157_580..1_798_157_880);
    assert!(minutes.longer(&seconds).is_none());
}
