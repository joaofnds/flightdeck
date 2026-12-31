//! What the files are read for as an edit of the page begins and ends, which over a long range
//! takes seconds, so a read of what the page is about to leave holds up the one it needs.
use gpui::{TestAppContext, px, size};

use super::Board;
use crate::live_dashboard::{Ending, LiveDashboard};

impl Board {
    /// How wide the widest plot is that the next read is for, in points.
    fn read_width(page: &LiveDashboard) -> i64 {
        i64::from(page.files_chart.as_ref().unwrap().window.plot_points)
    }

    /// The same once a window `width` points wide has laid the page out.
    fn width_drawn_in(&mut self, width: f32) -> i64 {
        (self.context).simulate_resize(size(px(width), px(900.0)));
        self.page.update(&mut self.context, |_, cx| cx.notify());
        self.context.run_until_parked();
        self.page
            .read_with(&self.context, |page, _| Self::read_width(page))
    }
}

#[gpui::test]
fn an_edit_reads_the_graphs_for_the_width_they_get_beside_the_drawer(cx: &mut TestAppContext) {
    // Goal: the graphs an edit offers are read once, rather than again at the width the first frame
    // gives them. Method: begin and end an edit in windows of three widths, in the last of which
    // the names stand beside the widest plot until the edit begins, and compare the width the files
    // are to be read for before a frame drew with the one it then drew.
    let mut board = Board::open(cx, "edit-read-width");
    for width in [1_100.0, 1_320.0, 1_710.0] {
        let alone = board.width_drawn_in(width);

        let began = board.page.update(&mut board.context, |page, cx| {
            page.edit_begin(cx);
            Board::read_width(page)
        });
        let beside = board.width_drawn_in(width);
        let ended = board.page.update(&mut board.context, |page, cx| {
            page.edit_finish(Ending::Cancel);
            cx.notify();
            Board::read_width(page)
        });

        assert_ne!(beside, alone);
        assert!((began - beside).abs() <= 1, "{began} for {beside}");
        assert!((ended - alone).abs() <= 1, "{ended} for {alone}");
    }
    board.close();
}

#[gpui::test]
fn an_edit_that_ended_reads_no_graph_it_only_offered(cx: &mut TestAppContext) {
    // Goal: leaving an edit waits for no graph the page does not show. Method: end an edit, and
    // name the graphs the next read takes before a frame drew the page without the drawer.
    let mut board = Board::open(cx, "edit-read-ended");
    board.width_drawn_in(1_320.0);
    let read = |page: &LiveDashboard| page.files_chart.as_ref().unwrap().window.shown.clone();
    let placed = board
        .page
        .read_with(&board.context, |page, _| page.board_placed());
    (board.page).update(&mut board.context, LiveDashboard::edit_begin);
    board.context.run_until_parked();
    let offered = board.page.read_with(&board.context, |page, _| read(page));

    let left = board.page.update(&mut board.context, |page, _| {
        page.edit_finish(Ending::Cancel);
        read(page)
    });

    assert!(offered.unwrap().len() > placed.len());
    assert_eq!(left, Some(placed));
    board.close();
}
