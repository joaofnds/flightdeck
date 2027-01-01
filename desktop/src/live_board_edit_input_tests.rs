//! What a pointer and a key do to a dashboard being edited, and what is left of it after.
use gpui::{TestAppContext, point, px, size};

use super::Board;
use crate::live_board::place;
use crate::live_graphs::shipped;

#[path = "live_board_edit_harness.rs"]
mod harness;

mod with_the_pointer {
    use super::*;

    #[gpui::test]
    fn dragging_a_module_puts_it_where_it_is_let_go(cx: &mut TestAppContext) {
        // Goal: a module goes where the user drops it, and what stood there makes room.
        // Method: carry the memory module three columns to the right, onto the cores module.
        let mut board = Board::editing(cx, "edit-drag");

        board.carry("edit-module:board-memory", 3.0, 0.0);

        assert_eq!(board.place("board-memory"), Some(place(3, 12, 4, 6)));
        assert!(board.place("board-cores").unwrap().row >= 18);
        board.close();
    }

    #[gpui::test]
    fn dragging_a_corner_sizes_the_module(cx: &mut TestAppContext) {
        // Goal: a module takes as much of the page as the user gives it.
        // Method: drag the corner of the cores module two rows down and a little left.
        let mut board = Board::editing(cx, "edit-size");

        board.carry("edit-size:board-cores", -0.4, 2.0);

        assert_eq!(board.place("board-cores"), Some(place(4, 12, 3, 8)));
        board.close();
    }

    #[gpui::test]
    fn a_module_held_follows_the_pointer_and_shows_where_it_would_land(cx: &mut TestAppContext) {
        // Goal: the user sees what they carry and what letting go would do before they let go.
        // Method: hold the memory module less than half a column from its place, and read where it
        // is drawn and where it stands.
        let mut board = Board::editing(cx, "edit-held");
        let left = board.left_of("edit-module:board-memory");
        let from = board.point_in("edit-module:board-memory");

        board.hold(from);
        board.pull(from + point(px(30.0), px(4.0)));

        assert_eq!(board.left_of("edit-module:board-memory"), left + px(30.0));
        assert_eq!(board.place("board-memory"), Some(place(0, 12, 4, 6)));
        board.release(from);
        board.close();
    }

    #[gpui::test]
    fn pressing_the_cross_takes_the_module_off(cx: &mut TestAppContext) {
        // Goal: the user keeps only what they want to look at, and the rest closes up.
        // Method: remove the table of Apps, which the processor module can then grow into.
        let mut board = Board::editing(cx, "edit-remove");

        board.press("edit-remove:apps");

        assert_eq!(board.place("apps"), None);
        assert!(!board.shows("board-module:board-apps"));
        board.close();
    }

    #[gpui::test]
    fn a_dashboard_without_a_graph_still_says_where_the_work_went(cx: &mut TestAppContext) {
        // Goal: whoever wants only the split and the list on the Apps page can take its graphs off.
        // Method: remove every graph of that dashboard and leave the edit.
        let mut board = Board::open_programs(cx, "edit-remove-graphs");
        board.press("simple-see-all");
        board.keys("e");

        assert!(board.shows("flow:steady helper:20%"));

        board.remove_graphs();
        board.keys("e");

        let left: Vec<String> = board.arranged().into_iter().map(|(id, _)| id).collect();
        assert_eq!(left, ["flow", "apps"]);
        assert!(board.shows("flow:steady helper:20%"));
        board.close();
    }

    #[gpui::test]
    fn pressing_a_graph_in_the_drawer_adds_it(cx: &mut TestAppContext) {
        // Goal: a graph the dashboard leaves out is one press away.
        // Method: press the tile of the threads graph, and look for its module in the window.
        let mut board = Board::editing(cx, "edit-add");
        assert_eq!(board.place("board-threads"), None);

        board.press("edit-add:board-threads");

        assert!(board.place("board-threads").is_some());
        assert!(board.shows("edit-module:board-threads"));
        assert_eq!(board.focused().as_deref(), Some("board-threads"));
        board.close();
    }

    #[gpui::test]
    fn pressing_a_graph_the_dashboard_shows_leads_to_it(cx: &mut TestAppContext) {
        // Goal: the drawer never puts a second copy of a graph on the page.
        // Method: press the tile of the processor graph and compare the modules.
        let mut board = Board::editing(cx, "edit-add-placed");
        let before = board.arranged();

        board.press("edit-add:board-cpu");

        assert_eq!(board.arranged(), before);
        assert_eq!(board.focused().as_deref(), Some("board-cpu"));
        board.close();
    }

    #[gpui::test]
    fn a_chart_being_arranged_reads_no_second(cx: &mut TestAppContext) {
        // Goal: a drag that moves a chart never picks a range of it or reads a second under it.
        // Method: carry the processor module by its plot and read the range and the hover.
        let mut board = Board::editing(cx, "edit-no-hover");
        let range = |board: &Board| {
            let page = &board.page;
            page.read_with(&board.context, |page, _| page.view_window())
        };
        let before = range(&board);

        board.carry("edit-module:board-cpu", 2.0, 0.0);

        assert_eq!(range(&board), before);
        assert!(!board.shows("chart-tooltip:board-cpu"));
        assert_eq!(board.place("board-cpu"), Some(place(2, 0, 7, 12)));
        board.close();
    }

    #[gpui::test]
    fn a_button_that_came_up_elsewhere_lets_go(cx: &mut TestAppContext) {
        // Goal: a module never clings to a pointer that holds no button.
        // Method: hold a module, then move the pointer with the button up.
        let mut board = Board::editing(cx, "edit-lost-release");
        let from = board.point_in("edit-module:board-memory");
        board.hold(from);
        board.pull(from + board.cells(1.0, 0.0));

        let keys = gpui::Modifiers::none();
        let away = from + board.cells(2.0, 0.0);
        board.context().simulate_mouse_move(away, None, keys);
        board.context().run_until_parked();
        board.context().simulate_mouse_move(from, None, keys);
        board.context().run_until_parked();

        assert_eq!(board.place("board-memory").unwrap().column, 2);
        board.close();
    }
}

mod with_the_keyboard {
    use super::*;

    #[gpui::test]
    fn arrow_keys_move_the_module_that_has_the_focus(cx: &mut TestAppContext) {
        // Goal: a dashboard can be arranged without a pointer.
        // Method: step the memory module right, then up past the processor module.
        let mut board = Board::editing(cx, "edit-key-move");
        board.focus("board-memory");

        board.keys("right up");

        assert_eq!(board.place("board-memory"), Some(place(1, 0, 4, 6)));
        assert_eq!(board.place("board-cpu"), Some(place(0, 6, 7, 12)));
        board.close();
    }

    #[gpui::test]
    fn a_module_chosen_takes_the_arrow_keys_from_the_time(cx: &mut TestAppContext) {
        // Goal: the button that leads to the time before names the arrow key only while it does
        // the same. Method: rest on it with no module chosen, and with one.
        let mut board = Board::editing(cx, "edit-key-time-button");
        board.rest_on("board-earlier");
        let before = board.shows("purpose-key:←");

        board.focus("board-memory");
        board.move_to(point(px(1.0), px(1.0)));
        board.rest_on("board-earlier");

        assert!(before);
        assert!(board.shows("purpose:Earlier"));
        assert!(!board.shows("purpose-key:←"));
        board.close();
    }

    #[gpui::test]
    fn shift_and_an_arrow_key_size_it(cx: &mut TestAppContext) {
        // Goal: everything the corner does has a key.
        // Method: make the module of this Mac's facts, which nothing stands under, taller.
        let mut board = Board::editing(cx, "edit-key-size");
        board.focus("this-mac");

        board.keys("shift-down shift-down");

        assert_eq!(board.place("this-mac"), Some(place(6, 43, 6, 10)));
        board.close();
    }

    #[gpui::test]
    fn delete_removes_it_and_leads_to_the_next(cx: &mut TestAppContext) {
        // Goal: a user clearing a dashboard keeps their place on it.
        // Method: delete the memory module and read which has the focus.
        let mut board = Board::editing(cx, "edit-key-delete");
        board.focus("board-memory");

        board.keys("backspace");

        assert_eq!(board.place("board-memory"), None);
        assert_eq!(board.focused().as_deref(), Some("board-cores"));
        board.close();
    }

    #[gpui::test]
    fn command_z_takes_back_each_change(cx: &mut TestAppContext) {
        // Goal: no change is a risk.
        // Method: move a module, remove it, and undo twice.
        let mut board = Board::editing(cx, "edit-undo");
        let before = board.arranged();
        board.focus("board-memory");
        board.keys("right backspace");

        board.keys("cmd-z cmd-z");

        assert_eq!(board.arranged(), before);
        board.close();
    }

    #[gpui::test]
    fn tab_reaches_every_module_and_no_chart(cx: &mut TestAppContext) {
        // Goal: the keyboard goes from module to module, those out of view included.
        // Method: go on from the processor module as many times as there are others.
        let mut board = Board::editing(cx, "edit-tab");
        board.focus("board-cpu");

        let others = shipped().modules.len() - 1;
        let reached: Vec<_> = (0..others)
            .map(|_| {
                board.keys("tab");
                board.focused()
            })
            .collect();

        assert_eq!(reached.first(), Some(&Some("apps".to_owned())));
        assert_eq!(reached.last(), Some(&Some("this-mac".to_owned())));
        assert!(board.shows("edit-module:this-mac"));
        board.close();
    }

    #[gpui::test]
    fn an_arrow_key_moves_time_while_no_module_has_the_focus(cx: &mut TestAppContext) {
        // Goal: an edit takes only the keys it needs.
        // Method: press an arrow key as the edit begins.
        let mut board = Board::editing(cx, "edit-key-time");
        let before = board.arranged();
        let live = |board: &Board| {
            let page = &board.page;
            page.read_with(&board.context, |page, _| page.following_live_charts())
        };
        assert!(live(&board));

        board.keys("left");

        assert_eq!(board.arranged(), before);
        assert!(!live(&board));
        board.close();
    }
}

#[gpui::test]
fn settings_opened_during_an_edit_lead_back_to_it(cx: &mut TestAppContext) {
    // Goal: a look at Settings costs the user none of an edit.
    // Method: choose a module, open Settings in the same frame, close them and move the module.
    let mut board = Board::editing(cx, "edit-settings");
    board
        .page
        .update_in(&mut board.context, |page, window, cx| {
            page.edit_choose(&crate::live_board::Module::Apps, window, cx);
            page.open_settings(cx);
        });
    board.context.run_until_parked();
    assert!(!board.shows("edit-drawer"));

    board.page.update(&mut board.context, |page, cx| {
        page.navigate(crate::live_dashboards::EVERYTHING_ROUTE, cx);
    });
    board.context.run_until_parked();
    board.focus("apps");
    board.keys("left");

    assert_eq!(board.place("apps"), Some(place(6, 0, 5, 18)));
    board.close();
}

mod before_the_next_frame {
    use super::*;
    use crate::live_board::Module;
    use crate::live_board_arrange::Grip;
    use crate::live_dashboard::Ending;

    #[gpui::test]
    fn the_pointer_moves_and_lets_go_after_the_edit_ended(cx: &mut TestAppContext) {
        // Goal: a key that ends the edit while the pointer holds a module never ends the app.
        // Method: end the edit under a held module and send what the frame still drawn sends.
        let mut board = Board::editing(cx, "edit-stale-pull");
        let before = board.arranged();
        let at = point(px(400.0), px(500.0));

        board
            .page
            .update_in(&mut board.context, |page, window, cx| {
                page.edit_press((&Module::Apps, Grip::Move), at, window, cx);
                page.edit_finish(Ending::Done);
                page.edit_pull(point(px(20.0), px(20.0)), cx);
                page.edit_release(cx);
            });

        assert_eq!(board.arranged(), before);
        board.close();
    }

    #[gpui::test]
    fn a_press_after_the_edit_ended_changes_nothing(cx: &mut TestAppContext) {
        // Goal: a press on what the last frame of an edit still shows never ends the app.
        // Method: end the edit and send each press it draws a control for.
        let mut board = Board::editing(cx, "edit-stale-press");
        let before = board.arranged();
        let at = point(px(400.0), px(500.0));

        board
            .page
            .update_in(&mut board.context, |page, window, cx| {
                page.edit_finish(Ending::Done);
                page.edit_press((&Module::Apps, Grip::Move), at, window, cx);
                page.edit_remove(&Module::Apps, window, cx);
                page.edit_add(&Module::Chart("board-threads".into()), window, cx);
                page.edit_reset(cx);
            });

        assert_eq!(board.arranged(), before);
        board.close();
    }

    #[gpui::test]
    fn a_press_on_a_module_just_removed_holds_nothing(cx: &mut TestAppContext) {
        // Goal: Delete and a press in one frame never end the app.
        // Method: remove a module and press where it stood before the next frame.
        let mut board = Board::editing(cx, "edit-stale-module");
        let at = point(px(400.0), px(500.0));

        board
            .page
            .update_in(&mut board.context, |page, window, cx| {
                page.edit_remove(&Module::Apps, window, cx);
                page.edit_press((&Module::Apps, Grip::Move), at, window, cx);
            });
        board.context.run_until_parked();

        assert_eq!(board.place("apps"), None);
        board.close();
    }
}

mod what_is_kept {
    use super::*;
    use crate::live_graphs::arrangement;

    fn kept(board: &Board) -> Option<serde_json::Value> {
        let page = &board.page;
        page.read_with(&board.context, |page, _| page.board.kept.clone())
    }

    #[gpui::test]
    fn an_arrangement_opens_as_it_was_left(cx: &mut TestAppContext) {
        // Goal: the user arranges a dashboard once.
        // Method: move a module, and give another window what the app kept.
        let mut board = Board::editing(cx, "edit-kept");
        board.focus("board-memory");
        board.keys("right");
        let (arranged, kept) = (board.arranged(), kept(&board).unwrap());
        board.close();

        let mut opened = Board::wide(cx, "edit-kept-opened");
        opened.restore(kept);

        assert_eq!(opened.arranged(), arranged);
        assert!(!opened.shows("native-notice"));
        opened.close();
    }

    #[gpui::test]
    fn a_window_opened_again_shows_it_too(cx: &mut TestAppContext) {
        // Goal: closing the window in the midst of an edit keeps what was done, as Done does.
        // Method: remove a module, close the window and open it from what it left.
        let mut board = Board::editing(cx, "edit-reopened");
        board.press("edit-remove:apps");
        let arranged = board.arranged();

        let mut opened = board.opened_again(cx);

        assert_eq!(opened.arranged(), arranged);
        assert!(kept(&opened).is_some());
        assert!(!opened.shows("edit-drawer"));
        opened.close();
    }

    #[gpui::test]
    fn an_arrangement_that_cannot_be_read_says_so_and_stays_kept(cx: &mut TestAppContext) {
        // Goal: a user whose arrangement can't be shown learns it, and loses none of it.
        // Method: give a window an arrangement of a graph that is gone, then begin and end an
        // edit that changes nothing.
        let gone = serde_json::json!({"modules": [
            {"show": "board-gone", "column": 0, "row": 0, "columns": 3, "rows": 5},
        ]});
        let mut board = Board::wide(cx, "edit-unreadable");
        let before = board.arranged();

        board.restore(gone.clone());

        assert_eq!(board.arranged(), before);
        assert!(board.shows("native-notice"));
        board.keys("e e");
        assert_eq!(kept(&board), Some(gone));
        board.close();
    }

    #[gpui::test]
    fn a_window_made_narrow_keeps_what_was_done(cx: &mut TestAppContext) {
        // Goal: an edit is never left on a page too narrow to show it, and none of it is lost.
        // Method: remove a module and shrink the window under the least width an edit takes.
        let mut board = Board::editing(cx, "edit-narrowed");
        board.press("edit-remove:apps");
        board.context.simulate_resize(size(px(999.0), px(900.0)));
        board.context.run_until_parked();

        assert!(!board.shows("edit-drawer"));
        assert_eq!(board.place("apps"), None);
        assert!(kept(&board).is_some());
        board.close();
    }

    #[gpui::test]
    fn cancel_keeps_what_was_kept_before(cx: &mut TestAppContext) {
        // Goal: an edit taken back leaves nothing of itself for the next launch.
        // Method: remove a module and cancel.
        let mut board = Board::editing(cx, "edit-kept-cancel");
        board.press("edit-remove:apps");
        assert!(kept(&board).is_some());

        board.press("board-edit-cancel");

        assert_eq!(kept(&board), None);
        board.close();
    }

    #[gpui::test]
    fn the_shipped_arrangement_put_back_is_not_kept(cx: &mut TestAppContext) {
        // Goal: a user who wants Flightdeck's own dashboard gets the one a later release ships.
        // Method: remove a module and put the first arrangement back.
        let mut board = Board::editing(cx, "edit-reset");
        board.press("edit-remove:apps");

        board.reset();

        assert_eq!(kept(&board), None);
        assert_eq!(board.place("apps"), Some(place(7, 0, 5, 18)));
        board.close();
    }

    #[gpui::test]
    fn a_graph_with_no_room_left_says_so(cx: &mut TestAppContext) {
        // Goal: a press that can add nothing never looks ignored.
        // Method: fill the page to its last row, then press a graph's tile.
        let mut modules = Vec::new();
        for (index, (module, _)) in shipped().modules.iter().take(10).enumerate() {
            let row = u16::try_from(index).unwrap() * 24;
            modules.push((module.clone(), place(0, row, 12, 24)));
        }
        let mut board = Board::wide(cx, "edit-full");
        board.restore(arrangement(&modules));
        board.keys("e");

        board.press("edit-add:board-threads");

        assert_eq!(board.place("board-threads"), None);
        assert!(board.shows("edit-notice"));
        board.close();
    }
}

mod when_it_ends {
    use super::*;

    #[gpui::test]
    fn cancel_puts_back_the_arrangement_from_before(cx: &mut TestAppContext) {
        // Goal: a user who only tried things out loses nothing.
        // Method: remove two modules and press Cancel.
        let mut board = Board::editing(cx, "edit-cancel");
        let before = board.arranged();
        board.press("edit-remove:board-cpu");
        board.press("edit-remove:apps");

        board.press("board-edit-cancel");

        assert_eq!(board.arranged(), before);
        assert!(!board.shows("edit-drawer"));
        board.close();
    }

    #[gpui::test]
    fn done_leaves_the_arrangement_and_reads_the_charts_again(cx: &mut TestAppContext) {
        // Goal: an arranged dashboard works as the shipped one does.
        // Method: move a module, press Done, and rest the pointer on its plot.
        let mut board = Board::editing(cx, "edit-done");
        board.focus("board-memory");
        board.keys("right");

        board.press("board-edit-done");
        board.point_at("board-memory-plot", super::super::MORNING + 2);

        assert_eq!(board.place("board-memory").unwrap().column, 1);
        assert!(board.shows("chart-tooltip:board-memory"));
        board.close();
    }

    #[gpui::test]
    fn escape_lets_go_of_the_module_then_of_the_focus_then_ends_the_edit(cx: &mut TestAppContext) {
        // Goal: Escape always steps out of the innermost thing the user is in.
        // Method: press it in the midst of a drag, then twice more.
        let mut board = Board::editing(cx, "edit-escape");
        let before = board.arranged();
        let from = board.point_in("edit-module:board-memory");
        board.hold(from);
        board.pull(from + board.cells(2.0, 0.0));
        assert_ne!(board.arranged(), before);

        board.keys("escape");
        assert_eq!(board.arranged(), before);
        assert_eq!(board.focused().as_deref(), Some("board-memory"));

        board.keys("escape");
        assert_eq!(board.focused(), None);
        assert!(board.shows("edit-drawer"));

        board.keys("escape");
        assert!(!board.shows("edit-drawer"));
        board.close();
    }

    #[gpui::test]
    fn the_page_takes_keys_again(cx: &mut TestAppContext) {
        // Goal: the focus of a module that went away with the edit never swallows a key.
        // Method: end an edit from a module, and begin another with its key.
        let mut board = Board::editing(cx, "edit-again");
        board.focus("board-memory");
        board.keys("e");
        assert!(!board.shows("edit-drawer"));

        board.keys("e");

        assert!(board.shows("edit-drawer"));
        board.close();
    }

    #[gpui::test]
    fn leaving_the_page_keeps_what_was_arranged(cx: &mut TestAppContext) {
        // Goal: a look at another page loses no work.
        // Method: remove a module, press Simple and come back.
        let mut board = Board::editing(cx, "edit-leave");
        board.press("edit-remove:apps");

        board.press("board-tab-simple");
        assert!(!board.shows("edit-drawer"));
        board.page.update(&mut board.context, |page, cx| {
            page.navigate(crate::live_dashboards::EVERYTHING_ROUTE, cx);
        });
        board.context.run_until_parked();

        assert_eq!(board.place("apps"), None);
        assert!(!board.shows("edit-drawer"));
        board.close();
    }
}

#[gpui::test]
fn the_page_scrolls_along_with_a_module_held_at_its_edge(cx: &mut TestAppContext) {
    // Goal: a module can be carried further than the window shows.
    // Method: hold the processor module at the window's bottom edge for some frames.
    let mut board = Board::editing(cx, "edit-scroll");
    let from = board.point_in("edit-module:board-cpu");
    board.hold(from);

    board.pull(point(from.x, px(890.0)));
    for _ in 0..20 {
        board.context().update(gpui::Window::simulate_next_frame);
        board.context().run_until_parked();
    }

    let scrolled = board
        .page
        .read_with(&board.context, |page, _| page.board.scrolled);
    assert!(scrolled > px(60.0), "{scrolled}");
    board.keys("escape");
    board.close();
}

#[gpui::test]
fn the_others_glide_to_the_places_a_change_gives_them(cx: &mut TestAppContext) {
    // Goal: the user sees where each module went.
    // Method: size the processor module down a row and read where the memory module under it is
    // drawn at once, then after the glide.
    let mut board = Board::editing(cx, "edit-glide");
    board.context().update(|_, cx| cx.set_reduce_motion(false));
    board.focus("board-cpu");
    let top = |board: &mut Board| {
        let bounds = board.context().debug_bounds("edit-module:board-memory");
        bounds.unwrap().top()
    };
    let before = top(&mut board);

    board.keys("shift-up");
    let began = top(&mut board);
    board
        .context()
        .executor()
        .advance_clock(std::time::Duration::from_millis(200));
    board.page.update(&mut board.context, |_, cx| cx.notify());
    board.context().run_until_parked();

    assert_eq!(began, before);
    assert_eq!(top(&mut board), before - px(30.0));
    board.close();
}

#[gpui::test]
fn the_drawer_opens_with_the_readings_of_every_graph_it_offers(cx: &mut TestAppContext) {
    // Goal: no graph of the drawer is empty for a moment, as it opens or as the user scrolls it.
    // Method: open it where the files are quick to read, and count in the very next frame the
    // graphs it offers that the files were not read for.
    let mut board = Board::wide(cx, "edit-drawer-read");
    let executor = board.context().executor();
    executor.set_block_on_ticks(1_000..=1_000);

    (board.page).update(
        &mut board.context,
        crate::live_dashboard::LiveDashboard::edit_begin,
    );

    let [offered, unread] = board.page.read_with(&board.context, |page, _| {
        let read = |id: &String| {
            let mut panels = page.panels.iter();
            panels.any(|panel| panel.id == *id && panel.window.is_some())
        };
        let unread = page.edit_charts().filter(|id| !read(id));
        [page.edit_charts().count(), unread.count()]
    });
    assert!(offered > 0);
    assert_eq!(unread, 0);
    board.close();
}

#[gpui::test]
fn a_window_too_narrow_for_the_columns_offers_no_edit(cx: &mut TestAppContext) {
    // Goal: the user never arranges a page they can't see as it stands.
    // Method: press the edit's key and look for its button in a window 900 points wide.
    let mut board = Board::wide(cx, "edit-narrow");
    board
        .context()
        .simulate_resize(gpui::size(px(900.0), px(900.0)));
    board.context().run_until_parked();

    board.keys("e");

    assert!(!board.shows("board-edit"));
    assert!(!board.shows("edit-drawer"));
    board.close();
}
