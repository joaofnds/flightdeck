use gpui::{Modifiers, TestAppContext};
use model::programs::Program;
use recording_files::lifecycle::{Outcome, Recording};
use recording_files::second::{
    Absence, Attribution, PROCESS_READINGS, ProcessIdentity, Second, SecondProcess, USER_NS, Usage,
};

use super::{InputDriver, InputHarness, OPENED_SECOND};
use crate::live_projection::files_projection::tests::{appender_start, tick_at};
use crate::live_request::{AppKey, app_key_bytes_hex};

/// An App beside the open one: its name, and the CPU its one process takes, in percent of one
/// core, none where macOS refused the read.
type ListedApp<'a> = (&'a str, Option<u64>);

/// Three Apps beside the open one, whose CPU readings order them apart from their names.
const APPS: [ListedApp<'static>; 3] = [("Alpha", Some(5)), ("Bravo", None), ("Charlie", Some(30))];

/// `APPS` a second later, whose CPU readings order them the other way.
const REORDERED_APPS: [ListedApp<'static>; 3] = [
    ("Alpha", Some(50)),
    ("Bravo", Some(40)),
    ("Charlie", Some(1)),
];

/// The bundle of the App the page opens, which takes more CPU than any App beside it, so the page
/// chooses it, in two process groups: two `worker` processes and a `helper`.
const OPEN_APP: &str = "/Applications/Example.app";

#[gpui::test]
fn opening_the_app_picker_lists_the_busiest_apps_first(cx: &mut TestAppContext) {
    // Goal: opening the picker lists Apps by CPU, busiest first, with missing readings last.
    // Method: reopen the picker over Apps whose CPU readings differ from their name order.
    let mut harness = open_apps(cx, &APPS);
    harness.driver.click_app_select();

    harness.driver.click_app_select();

    assert_eq!(harness.driver.listed(), ["Charlie", "Alpha", "Bravo"]);
    harness.teardown();
}

#[gpui::test]
fn a_new_second_leaves_the_open_app_pickers_rows_where_they_were(cx: &mut TestAppContext) {
    // Goal: a new second whose readings order the Apps otherwise leaves the open picker's rows
    // where they were, so the row under the pointer is still the App it showed.
    // Method: open the picker over three Apps listed by CPU, collect seconds that reverse their
    // CPU order, then read the order of the names.
    let mut harness = open_apps(cx, &APPS);

    harness.driver.collect_apps(&REORDERED_APPS);

    assert_eq!(harness.driver.listed(), ["Charlie", "Alpha", "Bravo"]);
    harness.teardown();
}

#[gpui::test]
fn a_new_second_shows_its_readings_in_the_open_app_pickers_rows(cx: &mut TestAppContext) {
    // Goal: the rows the open picker keeps in place show the newest second's readings.
    // Method: open the picker over three Apps, collect seconds where Alpha's CPU is 50%, and look
    // for that reading on the screen.
    let mut harness = open_apps(cx, &APPS);

    harness.driver.collect_apps(&REORDERED_APPS);

    assert!(harness.driver.context.debug_bounds("50%").is_some());
    harness.teardown();
}

#[gpui::test]
fn reopening_the_app_picker_lists_the_apps_by_the_newest_readings(cx: &mut TestAppContext) {
    // Goal: the picker fixes its rows again each time it opens, so a reopened picker lists the
    // Apps by the readings of the second it opened at.
    // Method: close the picker over three Apps, collect seconds that reverse their CPU order,
    // open it again, and read the order of the names.
    let mut harness = open_apps(cx, &APPS);
    harness.driver.click_app_select();
    harness.driver.collect_apps(&REORDERED_APPS);

    harness.driver.click_app_select();

    assert_eq!(harness.driver.listed(), ["Alpha", "Bravo", "Charlie"]);
    harness.teardown();
}

#[gpui::test]
fn apps_that_arrive_after_the_picker_opened_list_below_the_ones_it_showed(cx: &mut TestAppContext) {
    // Goal: Apps of a second that arrives after the picker opened join the list below the rows
    // it already showed, even an App busier than those, so a picker opened before the Apps
    // arrived still lists them without moving a row.
    // Method: open the picker over Alpha alone, collect seconds of all three Apps, of which
    // Charlie is busier than Alpha, and read the names the picker lists.
    let mut harness = open_apps(cx, &APPS[..1]);

    harness.driver.collect_apps(&APPS);

    assert_eq!(harness.driver.listed(), ["Alpha", "Charlie", "Bravo"]);
    harness.teardown();
}

#[gpui::test]
fn an_app_that_leaves_gives_its_row_to_the_next_app_the_search_names(cx: &mut TestAppContext) {
    // Goal: when a listed App leaves, the Apps below it move up one row and the next App the
    // search names takes the last row, so the picker still lists ten.
    // Method: list twelve Apps by name, collect seconds without the first, and look for the
    // eleventh name and the count line.
    let names = numbered_names(12);
    let mut harness = open_apps(cx, &unread_apps(&names));
    harness.driver.click_heading("App");

    harness.driver.collect_apps(&unread_apps(&names[1..]));

    let context = &mut harness.driver.context;
    assert!(context.debug_bounds("Echo 000").is_none());
    assert!(context.debug_bounds("Echo 010").is_some());
    assert!(
        context
            .debug_bounds("app-search-count:12 Apps, 10 listed")
            .is_some()
    );
    harness.teardown();
}

#[gpui::test]
fn the_highlight_stays_on_its_row_when_its_app_leaves(cx: &mut TestAppContext) {
    // Goal: when the highlighted App leaves, the highlight stays on its row, now the next App's,
    // so Return still opens an App.
    // Method: search for a letter two of three names contain, which lists Charlie then Alpha,
    // press Down to Alpha, collect seconds without Alpha, then press Return.
    let mut harness = open_apps(cx, &APPS);
    harness.driver.search_apps("h");
    harness.driver.press("down");
    harness.driver.collect_apps(&APPS[1..]);

    harness.driver.press("enter");

    assert_eq!(harness.driver.open_app(), Some(app_key("Charlie")));
    harness.teardown();
}

#[gpui::test]
fn a_new_search_lists_the_apps_by_the_readings_it_was_typed_at(cx: &mut TestAppContext) {
    // Goal: a search typed after a new second lists the Apps it names in that second's order,
    // since the picker fixes its order again whenever a person changes the search.
    // Method: open the picker over three Apps, collect seconds that reverse their CPU order,
    // type a letter two of the names contain, and read the order of the names.
    let mut harness = open_apps(cx, &APPS);
    harness.driver.collect_apps(&REORDERED_APPS);

    harness.driver.type_text("r");

    assert_eq!(harness.driver.listed(), ["Bravo", "Charlie"]);
    harness.teardown();
}

#[gpui::test]
fn return_opens_the_first_app_the_picker_lists(cx: &mut TestAppContext) {
    // Goal: Return in the App picker opens the App it lists first and closes the picker, so a
    // person can type part of a name and press Return without reaching for the pointer.
    // Method: search for a letter two of three names contain, which lists Charlie then Alpha,
    // press Return, and read the App the page opens and whether the picker still draws its
    // table, since the opened App's name stands on the page outside the picker too.
    let mut harness = open_apps(cx, &APPS);
    harness.driver.search_apps("h");

    harness.driver.press("enter");

    assert_eq!(harness.driver.open_app(), Some(app_key("Charlie")));
    assert!(!harness.driver.app_picker_is_open());
    harness.teardown();
}

#[gpui::test]
fn down_then_return_opens_the_second_app_the_picker_lists(cx: &mut TestAppContext) {
    // Goal: Down moves the App picker's highlight to the next App, and Return opens that App.
    // Method: search for a letter two of three names contain, which lists them by CPU, press Down
    // and Return, and read the App the page opens.
    let mut harness = open_apps(cx, &APPS);
    harness.driver.search_apps("h");

    harness.driver.press("down");
    harness.driver.press("enter");

    assert_eq!(harness.driver.open_app(), Some(app_key("Alpha")));
    harness.teardown();
}

#[gpui::test]
fn up_from_the_first_app_stays_on_the_first(cx: &mut TestAppContext) {
    // Goal: Up on the first App leaves the highlight on it rather than moving it off the list.
    // Method: search for a letter two of three names contain, which lists them by CPU, press
    // Down, Up twice and Return, and read the App the page opens.
    let mut harness = open_apps(cx, &APPS);
    harness.driver.search_apps("h");

    harness.driver.press("down");
    harness.driver.press("up");
    harness.driver.press("up");
    harness.driver.press("enter");

    assert_eq!(harness.driver.open_app(), Some(app_key("Charlie")));
    harness.teardown();
}

#[gpui::test]
fn down_from_the_last_app_stays_on_the_last(cx: &mut TestAppContext) {
    // Goal: Down on the last App leaves the highlight on it rather than moving it off the list.
    // Method: search for a letter two of three names contain, which lists them by CPU, press
    // Down twice and Return, and read the App the page opens.
    let mut harness = open_apps(cx, &APPS);
    harness.driver.search_apps("h");

    harness.driver.press("down");
    harness.driver.press("down");
    harness.driver.press("enter");

    assert_eq!(harness.driver.open_app(), Some(app_key("Alpha")));
    harness.teardown();
}

#[gpui::test]
fn down_moves_the_blue_edge_to_the_next_apps_row(cx: &mut TestAppContext) {
    // Goal: the row of the App Return opens carries the blue edge, which Down moves.
    // Method: search for a letter two of three names contain, which lists Charlie then Alpha,
    // press Down, and look for the edge level with Alpha's name.
    let mut harness = open_apps(cx, &APPS);
    harness.driver.search_apps("h");

    harness.driver.press("down");

    let context = &mut harness.driver.context;
    let edge = context.debug_bounds("app-highlight").expect("the edge");
    let alpha = context.debug_bounds("Alpha").expect("Alpha");
    let charlie = context.debug_bounds("Charlie").expect("Charlie");
    assert!(edge.top() <= alpha.center().y);
    assert!(alpha.center().y <= edge.bottom());
    assert!(charlie.center().y < edge.top());
    harness.teardown();
}

#[gpui::test]
fn escape_closes_the_app_picker(cx: &mut TestAppContext) {
    // Goal: Escape closes the App picker without opening another App.
    // Method: search for a letter two of three names contain, press Escape, and see the picker
    // list none of them and the page keep the App it had open.
    let mut harness = open_apps(cx, &APPS);
    harness.driver.search_apps("h");

    harness.driver.press("escape");

    assert!(harness.driver.listed().is_empty());
    assert_eq!(harness.driver.open_app(), Some(bundle_key(OPEN_APP)));
    harness.teardown();
}

#[gpui::test]
fn escape_closes_the_app_picker_after_a_click_on_a_heading(cx: &mut TestAppContext) {
    // Goal: the picker's keys work wherever the page's focus is, so a click on a heading, which
    // takes the focus from the search field, leaves Escape closing the picker.
    // Method: open the picker over three Apps, click the CPU heading, press Escape, and see the
    // picker list none of them.
    let mut harness = open_apps(cx, &APPS);
    harness.driver.click_heading("CPU %");

    harness.driver.press("escape");

    assert!(harness.driver.listed().is_empty());
    harness.teardown();
}

#[gpui::test]
fn reopening_the_app_picker_keeps_the_order_chosen_by_a_heading(cx: &mut TestAppContext) {
    // Goal: reopening the picker keeps the order a person chose instead of resetting to CPU.
    // Method: sort the Apps by name, close and reopen the picker, and read their shown order.
    let mut harness = open_apps(cx, &APPS);

    harness.driver.click_heading("App");
    harness.driver.click_app_select();
    harness.driver.click_app_select();

    assert_eq!(harness.driver.listed(), ["Alpha", "Bravo", "Charlie"]);
    harness.teardown();
}

#[gpui::test]
fn clicking_the_cpu_heading_lists_the_apps_by_cpu_the_most_first(cx: &mut TestAppContext) {
    // Goal: a click on the CPU heading of the open App picker orders its Apps by CPU, the most
    // first, with the App that has no reading last.
    // Method: list three Apps whose names order them otherwise, click the heading, and read the
    // order the names stand in on the screen.
    let mut harness = open_apps(cx, &APPS);
    harness.driver.click_heading("App");

    harness.driver.click_heading("CPU %");

    assert_eq!(harness.driver.listed(), ["Charlie", "Alpha", "Bravo"]);
    harness.teardown();
}

#[gpui::test]
fn a_second_click_on_the_cpu_heading_lists_the_apps_the_least_first(cx: &mut TestAppContext) {
    // Goal: a second click on the heading the Apps are sorted by turns the order around, and the
    // App with no reading stays last.
    // Method: click the CPU heading twice and read the order of the names on the screen.
    let mut harness = open_apps(cx, &APPS);
    harness.driver.click_heading("App");
    harness.driver.click_heading("CPU %");

    harness.driver.click_heading("CPU %");

    assert_eq!(harness.driver.listed(), ["Alpha", "Charlie", "Bravo"]);
    harness.teardown();
}

#[gpui::test]
fn a_click_on_the_app_heading_lists_the_apps_by_name_from_a(cx: &mut TestAppContext) {
    // Goal: the App heading sorts by name from A whatever column the Apps were sorted by.
    // Method: sort by CPU, click the App heading, and read the order of the names on the screen.
    let mut harness = open_apps(cx, &APPS);
    harness.driver.click_heading("CPU %");

    harness.driver.click_heading("App");

    assert_eq!(harness.driver.listed(), ["Alpha", "Bravo", "Charlie"]);
    harness.teardown();
}

#[gpui::test]
fn typing_in_the_app_search_lists_only_the_apps_whose_name_contains_it(cx: &mut TestAppContext) {
    // Goal: text typed in the open App picker's search field keeps only the Apps whose name
    // contains it, in the order the list had.
    // Method: list three Apps, type two letters that two of the names contain, and read which
    // names the screen shows and in what order.
    let mut harness = open_apps(cx, &APPS);

    harness.driver.search_apps("ha");

    assert_eq!(harness.driver.listed(), ["Charlie", "Alpha"]);
    harness.teardown();
}

#[gpui::test]
fn typing_right_after_opening_the_app_picker_searches_its_apps(cx: &mut TestAppContext) {
    // Goal: the App picker's search field takes keystrokes as soon as a click opens the picker,
    // with no click in the field.
    // Method: close the picker the harness opened, open it again with a click on the App
    // select, type two letters that two of three names contain, and read which names the screen
    // shows.
    let mut harness = open_apps(cx, &APPS);
    harness.driver.click_app_select();

    harness.driver.click_app_select();
    harness.driver.type_text("ha");

    assert_eq!(harness.driver.listed(), ["Charlie", "Alpha"]);
    harness.teardown();
}

#[gpui::test]
fn typing_right_after_reopening_the_app_picker_starts_a_new_search(cx: &mut TestAppContext) {
    // Goal: text typed right after the App picker opens again replaces the search it closed
    // with, so a person who reopens it to find another App lists that App.
    // Method: search for two letters, close and reopen the picker with clicks on the App select,
    // type the start of another name, and read which names the screen shows.
    let mut harness = open_apps(cx, &APPS);
    harness.driver.search_apps("ha");
    harness.driver.click_app_select();
    harness.driver.click_app_select();

    harness.driver.type_text("br");

    assert_eq!(harness.driver.listed(), ["Bravo"]);
    harness.teardown();
}

#[gpui::test]
fn the_app_search_finds_an_app_listed_after_the_first_ten(cx: &mut TestAppContext) {
    // Goal: a search looks through every App of a second, not only the ten the picker lists
    // before it.
    // Method: list 600 Apps, search for the last one's name, and look for it on the screen.
    let names = numbered_names(600);
    let mut harness = open_apps(cx, &unread_apps(&names));

    harness.driver.search_apps("Echo 599");

    assert!(harness.driver.context.debug_bounds("Echo 599").is_some());
    harness.teardown();
}

#[gpui::test]
fn the_app_picker_lists_ten_of_600_apps(cx: &mut TestAppContext) {
    // Goal: the open App picker lists ten Apps at most, however many the second holds.
    // Method: list 600 Apps by name, then look for the tenth and the eleventh on the screen, and
    // for the heading of the table below the picker, which shows the list was drawn past it.
    let names = numbered_names(600);
    let mut harness = open_apps(cx, &unread_apps(&names));

    harness.driver.click_heading("App");

    let context = &mut harness.driver.context;
    assert!(context.debug_bounds("Echo 009").is_some());
    assert!(context.debug_bounds("Echo 010").is_none());
    assert!(
        context
            .debug_bounds("app-column:executables:Process group")
            .is_some()
    );
    harness.teardown();
}

#[gpui::test]
fn a_search_more_than_ten_app_names_contain_lists_ten(cx: &mut TestAppContext) {
    // Goal: a search that more than ten App names contain lists ten of those Apps at most.
    // Method: list 600 Apps by name, search for text the first hundred names contain, then look
    // for the tenth and the eleventh of them on the screen, and for the heading of the table
    // below the picker, which shows the list was drawn past it.
    let names = numbered_names(600);
    let mut harness = open_apps(cx, &unread_apps(&names));

    harness.driver.search_apps("Echo 0");

    let context = &mut harness.driver.context;
    assert!(context.debug_bounds("Echo 009").is_some());
    assert!(context.debug_bounds("Echo 010").is_none());
    assert!(
        context
            .debug_bounds("app-column:executables:Process group")
            .is_some()
    );
    harness.teardown();
}

#[gpui::test]
fn the_app_picker_marks_the_open_app_and_no_other(cx: &mut TestAppContext) {
    // Goal: the App picker marks the row of the App the page shows as selected, and no other.
    // Method: list three Apps beside the open one and look for the selected mark on the open
    // App's name and on another App's.
    let mut harness = open_apps(cx, &APPS);

    let context = &mut harness.driver.context;
    assert!(context.debug_bounds("selected:Example").is_some());
    assert!(context.debug_bounds("selected:Alpha").is_none());
    harness.teardown();
}

#[gpui::test]
fn the_app_picker_draws_its_apps_as_the_inside_app_table_draws_its_process_groups(
    cx: &mut TestAppContext,
) {
    // Goal: the App picker lists its Apps in the table that lists the process groups inside the
    // App, with a heading as tall, rows as tall and a name column as wide.
    // Method: list three Apps beside the open App's two process groups, then measure the name
    // heading and the first two names of each table on the screen and compare the two.
    let mut harness = open_apps(cx, &APPS);

    harness.driver.click_heading("App");

    let picker = harness
        .driver
        .table_geometry("app-column:apps:App", ["Alpha", "Bravo"]);
    let groups = harness
        .driver
        .table_geometry("app-column:executables:Process group", ["worker", "helper"]);
    assert_eq!(picker, groups);
    harness.teardown();
}

#[gpui::test]
fn the_last_app_the_picker_lists_closes_its_panel(cx: &mut TestAppContext) {
    // Goal: the App picker's panel closes under the last App it lists, and under no App above.
    // Method: list three Apps, search for two letters the first and the third names contain,
    // and look for the panel's bottom edge on the row of each.
    let mut harness = open_apps(cx, &APPS);
    harness.driver.click_heading("App");

    harness.driver.search_apps("ha");

    assert!(harness.driver.closes_app_panel("Charlie"));
    assert!(!harness.driver.closes_app_panel("Alpha"));
    harness.teardown();
}

#[gpui::test]
fn a_search_no_app_name_contains_says_so_in_place_of_the_table(cx: &mut TestAppContext) {
    // Goal: when no App's name contains the search, the picker says so and draws no empty
    // table.
    // Method: list three Apps, search for letters none of the names contains, and look for the
    // message and for the table's App heading.
    let mut harness = open_apps(cx, &APPS);

    harness.driver.search_apps("zzz");

    let context = &mut harness.driver.context;
    assert!(
        context
            .debug_bounds("app-search-count:No App's name contains \u{201c}zzz\u{201d}")
            .is_some()
    );
    assert!(context.debug_bounds("app-column:apps:App").is_none());
    harness.teardown();
}

#[gpui::test]
fn the_app_picker_says_how_many_apps_it_lists_of_all(cx: &mut TestAppContext) {
    // Goal: beside the search, the open picker says it lists ten of the second's Apps.
    // Method: open the picker over 600 Apps, which with the open App makes 601, and read the
    // line.
    let names = numbered_names(600);

    let mut harness = open_apps(cx, &unread_apps(&names));

    assert!(
        harness
            .driver
            .context
            .debug_bounds("app-search-count:601 Apps, 10 listed")
            .is_some()
    );
    harness.teardown();
}

#[gpui::test]
fn a_search_says_how_many_apps_match_and_how_many_it_lists(cx: &mut TestAppContext) {
    // Goal: beside the search, the picker says how many Apps match and that it lists ten.
    // Method: list 600 Apps and search for text the first hundred names contain.
    let names = numbered_names(600);
    let mut harness = open_apps(cx, &unread_apps(&names));

    harness.driver.search_apps("Echo 0");

    assert!(
        harness
            .driver
            .context
            .debug_bounds("app-search-count:100 Apps match, 10 listed")
            .is_some()
    );
    harness.teardown();
}

#[gpui::test]
fn a_search_one_app_matches_says_it_matches(cx: &mut TestAppContext) {
    // Goal: a search that lists every App it matches gives the count alone, in the singular for
    // one.
    // Method: list three Apps and search for letters only Bravo's name contains.
    let mut harness = open_apps(cx, &APPS);

    harness.driver.search_apps("brav");

    assert!(
        harness
            .driver
            .context
            .debug_bounds("app-search-count:1 App matches")
            .is_some()
    );
    harness.teardown();
}

#[gpui::test]
fn the_last_process_group_closes_the_inside_app_panel(cx: &mut TestAppContext) {
    // Goal: the panel of the process groups inside the App closes under the last group it lists,
    // and under no group above.
    // Method: show the open App's two process groups and look for the panel's bottom edge on the
    // row of each.
    let mut harness = open_apps(cx, &APPS);

    let context = &mut harness.driver.context;
    assert!(context.debug_bounds("panel-bottom:executable-1").is_some());
    assert!(context.debug_bounds("panel-bottom:executable-0").is_none());
    harness.teardown();
}

#[gpui::test]
fn opening_the_app_picker_leaves_the_process_groups_where_they_were_scrolled(
    cx: &mut TestAppContext,
) {
    // Goal: the App picker, whose table is narrower than the process groups' table below it,
    // leaves that table where a person scrolled it sideways.
    // Method: in a window wider than the picker's table and narrower than the process groups',
    // close the picker, turn the wheel sideways past the end of the process groups, open the
    // picker, and see a group's name stay where the wheel left it.
    let mut harness = open_apps(cx, &APPS);
    harness.driver.resize_window(1000.0, 1200.0);
    harness.driver.click_app_select();
    let unscrolled = harness.driver.name_left("worker");
    harness.driver.wheel_sideways("worker", -600.0);
    let scrolled = harness.driver.name_left("worker");

    harness.driver.click_app_select();

    assert!(scrolled < unscrolled);
    assert_eq!(harness.driver.name_left("worker"), scrolled);
    harness.teardown();
}

#[gpui::test]
fn a_vertical_wheel_over_the_app_picker_scrolls_the_page_and_leaves_its_columns(
    cx: &mut TestAppContext,
) {
    // Goal: turning the wheel up or down over the App picker's table, which scrolls sideways in a
    // narrow window, scrolls the page and leaves the table's columns where they stood.
    // Method: in a window narrower than the table and shorter than the page, turn the wheel down
    // over an App's name and see the name rise with the page and keep its left edge.
    let mut harness = open_apps(cx, &APPS);
    harness.driver.resize_window(640.0, 900.0);

    let (before, after) = harness.driver.wheel_down_over("Alpha");

    assert_eq!(after.left(), before.left());
    assert!(after.top() < before.top(), "{before:?} {after:?}");
    harness.teardown();
}

#[gpui::test]
fn a_vertical_wheel_over_the_process_groups_scrolls_the_page_and_leaves_their_columns(
    cx: &mut TestAppContext,
) {
    // Goal: turning the wheel up or down over the table of the process groups inside the App,
    // which scrolls sideways in a narrow window, scrolls the page and leaves the table's columns
    // where they stood.
    // Method: as for the App picker, over a process group's name, with the picker closed so the
    // groups stand on the screen.
    let mut harness = open_apps(cx, &APPS);
    harness.driver.resize_window(640.0, 900.0);
    harness.driver.click_app_select();

    let (before, after) = harness.driver.wheel_down_over("worker");

    assert_eq!(after.left(), before.left());
    assert!(after.top() < before.top(), "{before:?} {after:?}");
    harness.teardown();
}

/// Opens the Apps page over two seconds of the open App and `apps`, ending the second before the
/// window's clock, in a window tall enough to show the picker above the process groups, and
/// opens the picker.
fn open_apps(cx: &mut TestAppContext, apps: &[ListedApp<'_>]) -> InputHarness {
    let recording = InputHarness::recording();
    append_apps(
        &Recording::open(&recording).unwrap(),
        [1; 16],
        OPENED_SECOND - 2,
        apps,
    );
    let mut harness = InputHarness::open_over(cx, "apps", recording);
    harness.driver.resize_window(1536.0, 2400.0);
    harness.driver.click_app_select();
    harness
}

/// Appends ticks 0 and 1 of run `run` from wall second `first`, each with the open App's
/// processes and one process of each of `apps`, so tick 1, a tick after tick 0 of its run, gives
/// each App's CPU.
fn append_apps(recording: &Recording, run: [u8; 16], first: u64, apps: &[ListedApp<'_>]) {
    let paths: Vec<String> = apps
        .iter()
        .map(|(name, _)| format!("/Applications/{name}.app"))
        .collect();
    let mut appender = appender_start(recording, run);
    let mut second = Second::new();

    for tick in 0..2 {
        tick_at(&mut second, first + tick, tick);
        // The open App's two workers and its helper take 90% of a core together.
        for (pid, program, cpu) in [(10, 0, Some(40)), (11, 0, Some(40)), (12, 1, Some(10))] {
            second.processes.push(listed_process(pid, program, cpu));
        }
        for ((pid, program), &(_, cpu)) in (100..).zip(2..).zip(apps) {
            second.processes.push(listed_process(pid, program, cpu));
        }
        let outcome = appender.append(&second, |program| match program {
            0 => Program {
                executable_name: b"worker",
                app_path: Some(OPEN_APP.as_bytes()),
            },
            1 => Program {
                executable_name: b"helper",
                app_path: Some(OPEN_APP.as_bytes()),
            },
            _ => {
                let place = usize::try_from(program - 2).unwrap();
                Program {
                    executable_name: apps[place].0.as_bytes(),
                    app_path: Some(paths[place].as_bytes()),
                }
            }
        });
        assert_eq!(outcome, Outcome::Written);
    }
    appender.close();
}

/// The process `pid` of program `program`, attributed to its App, which took `cpu` percent of a
/// core, its CPU time refused where `cpu` is none.
fn listed_process(pid: i32, program: u32, cpu: Option<u64>) -> SecondProcess {
    let mut values = [0; PROCESS_READINGS];
    values[USER_NS] = i64::try_from(cpu.unwrap_or(0) * 10_000_000).unwrap();
    let mut usage = Usage::read(values);
    if cpu.is_none() {
        usage.withhold(USER_NS, Absence::Refused);
    }
    SecondProcess {
        identity: ProcessIdentity {
            pid,
            unique_id: u64::try_from(pid).unwrap(),
            pid_version: 0,
            start_awake_ns: 0,
        },
        program,
        usage,
        attribution: Attribution::App,
    }
}

/// The names Echo 000, Echo 001 and on, `count` of them.
fn numbered_names(count: usize) -> Vec<String> {
    (0..count).map(|index| format!("Echo {index:03}")).collect()
}

/// Apps of the names `names`, none with a CPU reading.
fn unread_apps(names: &[String]) -> Vec<ListedApp<'_>> {
    names.iter().map(|name| (name.as_str(), None)).collect()
}

/// The key of the App named `name` beside the open one.
fn app_key(name: &str) -> AppKey {
    bundle_key(&format!("/Applications/{name}.app"))
}

/// The key of the App of the bundle at `path`.
fn bundle_key(path: &str) -> AppKey {
    AppKey {
        kind: "bundle".into(),
        bytes_hex: app_key_bytes_hex(path.as_bytes()),
    }
}

/// Where a table draws its name heading and its first two rows' names, as distances that do not
/// depend on where the table stands on the page.
#[derive(Debug, PartialEq)]
struct TableGeometry {
    heading_width: gpui::Pixels,
    name_width: gpui::Pixels,
    name_height: gpui::Pixels,
    heading_to_first_row: gpui::Pixels,
    first_row_to_second: gpui::Pixels,
}

impl InputDriver {
    /// Appends ticks 0 and 1 of a new run from the window's clock, as `append_apps` appends them,
    /// and lets the clock pass them. Each call passes two seconds, so the seconds since the window
    /// opened tell each call's run apart from the runs before it.
    fn collect_apps(&mut self, apps: &[ListedApp<'_>]) {
        let since_opened = self.clock_second.get() - OPENED_SECOND;
        let run = u8::try_from(since_opened + 2).unwrap();
        append_apps(
            &Recording::open(&self.shown_recording()).unwrap(),
            [run; 16],
            self.clock_second.get(),
            apps,
        );

        self.pass_seconds(2);
    }

    /// The geometry of the table whose name heading has the selector `heading` and whose rows
    /// have the names `names`, in either order.
    fn table_geometry(&mut self, heading: &'static str, names: [&'static str; 2]) -> TableGeometry {
        let heading = self.context.debug_bounds(heading).expect(heading);
        let mut rows = names.map(|name| self.context.debug_bounds(name).expect(name));
        rows.sort_by(|first, second| f32::from(first.top()).total_cmp(&f32::from(second.top())));
        let [first, second] = rows;

        TableGeometry {
            heading_width: heading.size.width,
            name_width: first.size.width,
            name_height: first.size.height,
            heading_to_first_row: first.center().y - heading.center().y,
            first_row_to_second: second.center().y - first.center().y,
        }
    }

    /// Clicks the App select, which opens the App picker or closes it.
    fn click_app_select(&mut self) {
        let bounds = self.context.debug_bounds("app-select").expect("app-select");
        self.context
            .simulate_click(bounds.center(), Modifiers::none());
        self.context.run_until_parked();
    }

    /// Turns the wheel sideways by `distance` over the middle of the name `name`, which must be
    /// on the screen.
    fn wheel_sideways(&mut self, name: &'static str, distance: f32) {
        let bounds = self.context.debug_bounds(name).expect(name);
        self.context.simulate_event(gpui::ScrollWheelEvent {
            position: bounds.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(distance), gpui::px(0.0))),
            modifiers: Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        self.context.run_until_parked();
    }

    /// Turns the wheel down by 48 pixels over the middle of the name `name`, which must be on the
    /// screen, and gives where the name stood before and after.
    fn wheel_down_over(
        &mut self,
        name: &'static str,
    ) -> (gpui::Bounds<gpui::Pixels>, gpui::Bounds<gpui::Pixels>) {
        let before = self.context.debug_bounds(name).expect(name);
        self.scroll_at(before.center(), -48.0);
        self.context.run_until_parked();
        let after = self.context.debug_bounds(name).expect(name);
        (before, after)
    }

    /// Whether the App picker's panel closes under the row of the App named `name`, whose row
    /// the picker names by the App's place in the list of the Apps the page lists.
    fn closes_app_panel(&mut self, name: &str) -> bool {
        let key = serde_json::json!(app_key(name).bytes_hex);
        let index = self.view.read_with(&self.context, |dashboard, _| {
            let list = dashboard.apps_page_list().expect("the Apps the page lists");
            let apps = list["apps"].as_array().expect("the Apps");
            apps.iter()
                .position(|app| app["key"]["bytes_hex"] == key)
                .expect(name)
        });
        let selector: &'static str = format!("panel-bottom:app-choice-{index}").leak();
        self.context.debug_bounds(selector).is_some()
    }

    /// Where the name `name` starts on the screen, from its left.
    fn name_left(&mut self, name: &'static str) -> gpui::Pixels {
        self.context.debug_bounds(name).expect(name).left()
    }

    fn click_heading(&mut self, heading: &str) {
        let selector: &'static str = format!("app-column:apps:{heading}").leak();
        let bounds = self.context.debug_bounds(selector).expect(selector);
        self.context
            .simulate_click(bounds.center(), Modifiers::none());
        self.context.run_until_parked();
    }

    /// Clicks the App picker's search field and types `text` into it.
    fn search_apps(&mut self, text: &str) {
        let bounds = self.context.debug_bounds("app-search").expect("app-search");
        self.context
            .simulate_click(bounds.center(), Modifiers::none());
        self.type_text(text);
    }

    /// Whether the App picker is open, which draws the heading of its table of Apps.
    fn app_picker_is_open(&mut self) -> bool {
        self.context.debug_bounds("app-column:apps:App").is_some()
    }

    /// The key of the App the page has open.
    fn open_app(&self) -> Option<AppKey> {
        self.view
            .read_with(&self.context, |dashboard, _| dashboard.request.app.clone())
    }

    /// Types `text` into whatever has the keyboard's focus.
    fn type_text(&mut self, text: &str) {
        self.context.simulate_input(text);
        self.context.run_until_parked();
    }

    /// The names of `APPS` the picker draws, in its order, top first.
    fn listed(&mut self) -> Vec<&'static str> {
        let mut tops: Vec<_> = APPS
            .iter()
            .filter_map(|&(name, _)| Some((self.context.debug_bounds(name)?.top(), name)))
            .collect();
        tops.sort_by(|first, second| f32::from(first.0).total_cmp(&f32::from(second.0)));
        tops.into_iter().map(|(_, name)| name).collect()
    }
}
