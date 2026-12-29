//! What a page shows of what is still going, and what a press on it does.
use gpui::TestAppContext;
use num_traits::ToPrimitive;
use recording_files::apps::KeyKind;

use super::Board;
use crate::live_board::{Module, place};
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_projection::AppKeyed;
use crate::live_simple::{Part, SIMPLE_ROUTE};
use crate::live_week::tests::{Made, app, minutes, rested};
use crate::live_week::{Did, Week};

const HOURS: u64 = 10;
const MINUTES: u64 = HOURS * 60;

fn fseventsd() -> AppKeyed {
    (KeyKind::Executable, b"fseventsd".to_vec())
}

/// Ten hours of a Mac on which `runaway` runs away.
fn runaway_week(runaway: &AppKeyed) -> Week {
    runaway_made(runaway).week()
}

/// Ten hours of a Mac of eight cores and 32 GB on which `runaway` keeps a core busy and climbs to
/// 24 GB, beside four that all other programs hold.
fn runaway_made(runaway: &AppKeyed) -> Made {
    let mut made: Made = rested(0..MINUTES);
    made.whole(|hour| &mut hour.cores, 0..MINUTES, 8.0);
    made.whole(|hour| &mut hour.memory_held, 0..MINUTES, 28.0);
    made.keyed(Did::Processor, runaway, 0..MINUTES, 12.5);
    for minute in 0..MINUTES {
        let share = (minute + 1).to_f32().unwrap() / MINUTES.to_f32().unwrap();
        made.keyed(Did::Memory, runaway, minute..minute + 1, 24.0 * share);
    }
    made
}

impl Board {
    fn update(
        &mut self,
        change: impl FnOnce(&mut LiveDashboard, &mut gpui::Context<LiveDashboard>),
    ) {
        self.page.update(&mut self.context, change);
        self.context.run_until_parked();
    }

    fn still_going(&self) -> Vec<String> {
        self.page.read_with(&self.context, |page, _| {
            let going = page.lasting_shown().into_iter();
            going.map(crate::live_lasting::Lasting::title).collect()
        })
    }

    fn headline(&self) -> String {
        self.page
            .read_with(&self.context, |page, _| page.simple_spoken())
            .unwrap()
            .headline
    }
}

/// What happened alone on a dashboard, of a Mac on which Steady runs away.
fn open_happened(cx: &mut TestAppContext, label: &str) -> Board {
    let mut board = Board::open(cx, label);
    board.update(|page, cx| {
        page.board.dashboard.modules = vec![(Module::Happened, place(0, 0, 6, 12))];
        page.submit();
        page.repeats_given(runaway_week(&app("Steady")), cx);
    });
    board
}

/// The Simple page of a Mac on which fseventsd runs away.
fn open_simple(cx: &mut TestAppContext, label: &str) -> Board {
    let mut board = Board::open(cx, label);
    board.update(|page, cx| page.navigate(SIMPLE_ROUTE, cx));
    board
}

#[gpui::test]
fn what_is_still_going_stands_over_what_happened(cx: &mut TestAppContext) {
    // Goal: what needs doing something about is read first. Method: a week in which Steady does two
    // things without end, over a range in which nothing else stood out.
    let mut board = open_happened(cx, "lasting-over");

    let going = ["Steady keeps taking memory", "Steady keeps a core busy"];
    assert_eq!(board.still_going(), going);
    let first = board.context.debug_bounds("board-lasting:0").unwrap();
    let second = board.context.debug_bounds("board-lasting:1").unwrap();
    assert!(first.bottom() <= second.top());
    let module = board.context.debug_bounds("board-module:board-happened");
    assert!(second.bottom() < module.unwrap().bottom());
    board.close();
}

#[gpui::test]
fn a_press_shows_all_of_it_in_every_graph(cx: &mut TestAppContext) {
    // Goal: the row leads to the graphs, which go on following the Mac. Method: press the first
    // over a recording shorter than it, whose whole length the graphs then show.
    let mut board = open_happened(cx, "lasting-press");
    board.update(|page, cx| page.set_range(crate::time_range::Range::Last(2), cx));

    board.press("board-lasting:0");

    let (span, following) = board.page.read_with(&board.context, |page, _| {
        (
            page.view_window().unwrap().span,
            page.charts_follow_newest(),
        )
    });
    assert!(span >= 6, "{span}");
    assert!(following);
    board.close();
}

#[gpui::test]
fn a_held_second_is_told_nothing_of_now(cx: &mut TestAppContext) {
    // Goal: no page mixes an earlier second with what goes on now. Method: hold a second.
    let mut board = open_happened(cx, "lasting-held");

    board.update(|page, cx| page.show_seconds(super::MORNING, 3, cx));

    assert_eq!(board.still_going(), Vec::<String>::new());
    assert!(!board.shows("board-lasting:0"));
    board.close();
}

#[gpui::test]
fn nothing_is_still_going_once_the_recording_stopped(cx: &mut TestAppContext) {
    // Goal: "now" is never said of what was read a while ago. Method: a week whose last ten minutes
    // nobody recorded, asked for at its end.
    let mut board = open_happened(cx, "lasting-stopped");
    let mut made = runaway_made(&app("Steady"));
    made.unrecorded(MINUTES - 10..MINUTES);

    board.update(|page, cx| page.repeats_given(made.week(), cx));

    let newest = minutes(0..MINUTES).end;
    let going = board.page.read_with(&board.context, |page, _| {
        page.board.repeats.still_going(newest).len()
    });
    assert_eq!(going, 0);
    board.close();
}

#[gpui::test]
fn an_app_singled_out_is_told_only_what_it_keeps_doing(cx: &mut TestAppContext) {
    // Goal: a page about one App says nothing of another. Method: single out the other App.
    let mut board = open_happened(cx, "lasting-singled");

    board.update(|page, cx| page.board_single(app("Surge"), cx));

    assert_eq!(board.still_going(), Vec::<String>::new());
    board.close();
}

#[gpui::test]
fn a_short_module_says_how_many_it_leaves_out(cx: &mut TestAppContext) {
    // Goal: nothing flagged goes missing without a word. Method: a module with room for one row,
    // over one that fills the page.
    let mut board = open_happened(cx, "lasting-short");

    board.update(|page, cx| {
        page.board.dashboard.modules = vec![
            (Module::Happened, place(0, 0, 6, 6)),
            (Module::ThisMac, place(0, 6, 6, 60)),
        ];
        cx.notify();
    });

    assert!(board.shows("board-lasting:0"));
    assert!(!board.shows("board-lasting:1"));
    assert!(board.shows("lasting-label:Still going, the first 1 of 2"));
    board.close();
}

#[gpui::test]
fn the_simple_page_opens_on_a_program_that_outgrew_every_app(cx: &mut TestAppContext) {
    // Goal: the plainest page says the one thing that matters. Method: count such a week while the
    // page shows what it opens on.
    let mut board = open_simple(cx, "lasting-simple");

    board.update(|page, cx| page.repeats_given(runaway_week(&fseventsd()), cx));

    assert_eq!(board.part(), Part::Memory);
    assert_eq!(
        board.headline(),
        "fseventsd has kept taking memory for at least 10 hours"
    );
    assert!(board.shows("simple-outgrowing"));
    board.close();
}

#[gpui::test]
fn the_simple_page_keeps_the_part_the_user_picked(cx: &mut TestAppContext) {
    // Goal: the page never turns under its reader. Method: pick a part before the week is counted.
    let mut board = open_simple(cx, "lasting-simple-picked");
    board.update(|page, cx| page.simple_pick(Part::Disk, cx));

    board.update(|page, cx| page.repeats_given(runaway_week(&fseventsd()), cx));

    assert_eq!(board.part(), Part::Disk);
    assert!(!board.shows("simple-outgrowing"));
    board.close();
}

#[gpui::test]
fn the_simple_page_never_turns_under_its_reader(cx: &mut TestAppContext) {
    // Goal: as above, for a program that outgrows the others while the page is read. Method: count
    // a calm week first.
    let mut board = open_simple(cx, "lasting-simple-later");
    board.update(|page, cx| page.repeats_given(rested(0..MINUTES).week(), cx));

    board.update(|page, cx| page.repeats_given(runaway_week(&fseventsd()), cx));

    assert_eq!(board.part(), Part::Processor);
    assert!(board.shows("simple-part-alarm:Memory"));
    board.close();
}

#[gpui::test]
fn the_simple_page_turns_once_the_whole_week_is_read(cx: &mut TestAppContext) {
    // Goal: the last day, which is counted first and names nothing, does not count as a page the
    // reader has seen. Method: count the day of a runaway week and then all of it.
    let mut board = open_simple(cx, "lasting-simple-day");
    board.update(|page, cx| page.repeats_given_day(runaway_week(&fseventsd()), cx));

    board.update(|page, cx| page.repeats_given(runaway_week(&fseventsd()), cx));

    assert_eq!(board.part(), Part::Memory);
    board.close();
}

#[gpui::test]
fn the_simple_page_turns_as_it_is_opened_again(cx: &mut TestAppContext) {
    // Goal: a window closed for hours opens on what grew meanwhile. Method: count a calm hour, and
    // then ten hours at whose end a program outgrew the others.
    let mut board = open_simple(cx, "lasting-simple-again");
    board.update(|page, cx| page.repeats_given(rested(0..60).week(), cx));

    board.update(|page, cx| page.repeats_given(runaway_week(&fseventsd()), cx));

    assert_eq!(board.part(), Part::Memory);
    board.close();
}

#[gpui::test]
fn the_simple_page_turns_while_another_page_is_read(cx: &mut TestAppContext) {
    // Goal: the reader meets it at the next visit. Method: count a calm week and then a runaway one
    // on the page of every graph, and go to Simple.
    let mut board = Board::open(cx, "lasting-simple-away");
    board.update(|page, cx| page.repeats_given(rested(0..MINUTES).week(), cx));
    board.update(|page, cx| page.repeats_given(runaway_week(&fseventsd()), cx));

    board.update(|page, cx| page.navigate(SIMPLE_ROUTE, cx));

    assert_eq!(board.part(), Part::Memory);
    board.close();
}

#[gpui::test]
fn a_held_second_keeps_the_part_it_was_held_on(cx: &mut TestAppContext) {
    // Goal: what goes on now changes nothing of a page that shows an earlier second. Method: hold a
    // second on Simple before the week is counted.
    let mut board = open_simple(cx, "lasting-simple-held");
    board.update(|page, cx| page.show_seconds(super::MORNING, 3, cx));

    board.update(|page, cx| page.repeats_given(runaway_week(&fseventsd()), cx));

    assert_eq!(board.part(), Part::Processor);
    board.close();
}

#[gpui::test]
fn a_press_on_its_graph_shows_the_program_alone(cx: &mut TestAppContext) {
    // Goal: the sentence leads to the graphs of that program. Method: press the graph beside it.
    let mut board = open_simple(cx, "lasting-simple-press");
    board.update(|page, cx| page.repeats_given(runaway_week(&fseventsd()), cx));

    board.press("simple-outgrowing");

    let (route, singled) = board.page.read_with(&board.context, |page, _| {
        (page.request.route.clone(), page.board_singled().cloned())
    });
    assert_eq!(route, EVERYTHING_ROUTE);
    assert_eq!(singled, Some(fseventsd()));
    board.close();
}
