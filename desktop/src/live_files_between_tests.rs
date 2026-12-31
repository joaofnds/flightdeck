//! What a page says of the Mac between two seconds of the recorder.
use std::path::PathBuf;
use std::time::Duration;

use gpui::{Entity, TestAppContext, VisualTestContext};

use super::everything_tests::recording;
use super::tests::{MORNING, window_from_files_on};
use crate::live_dashboard::LiveDashboard;
use crate::live_dashboard::input_tests::close_dashboard_window;
use crate::live_dashboards::EVERYTHING_ROUTE;
use crate::live_updates::Updates;

/// The whole Mac's share of its processor in every second of the test's recording.
const RECORDED: Option<f32> = Some(37.5);
/// Longer than a reading needs to stand apart from the one it counts from.
const APART: Duration = Duration::from_millis(250);
/// The window's clock from one turn of two updates a second to the next, which its page counts from
/// the second its clock stands at.
const TURN: Duration = Duration::from_millis(600);

pub(super) struct Board {
    pub(super) page: Entity<LiveDashboard>,
    pub(super) context: VisualTestContext,
}

impl Board {
    /// A page that follows a recording of five seconds, whose Mac is not this one, so what the
    /// page says of this one tells itself apart.
    pub(super) fn open(cx: &mut TestAppContext, label: &str) -> Self {
        let path: PathBuf = recording(label);
        let (page, context) = window_from_files_on(cx, EVERYTHING_ROUTE, path, MORNING + 6);
        // A reading takes its time from this Mac's clock, whatever clock the window has.
        context.executor().allow_parking();
        Self { page, context }
    }

    pub(super) fn choose(&mut self, updates: Updates) {
        self.page.update(&mut self.context, |page, cx| {
            page.updates_choose(updates, cx);
            page.tick(cx);
        });
        self.context.run_until_parked();
    }

    /// Lets `turns` turns come, each of which this Mac answers.
    pub(super) fn pass(&mut self, turns: u32) {
        for _turn in 0..turns {
            std::thread::sleep(APART);
            self.context.executor().advance_clock(TURN);
            self.context.run_until_parked();
        }
    }

    /// The files open on the Mac the page speaks of, which the test's recording has no reading of.
    pub(super) fn open_files(&self) -> Option<u64> {
        self.page.read_with(&self.context, |page, _| {
            page.files_summary()?["open_files"].as_u64()
        })
    }

    fn cpu(&self) -> Option<f32> {
        self.page.read_with(&self.context, |page, _| {
            let mut panels = page.panels.iter();
            let panel = panels.find(|panel| panel.id == "board-cpu")?;
            let mut lines = panel.lines.iter();
            let line = lines.position(|line| line.name == "Whole Mac")?;
            page.board_value(panel, line, panel.selected_index)
        })
    }

    pub(super) fn close(mut self) {
        close_dashboard_window(&mut self.context, &self.page);
    }
}

#[gpui::test]
fn a_page_updated_twice_a_second_says_what_the_mac_does_between_seconds(cx: &mut TestAppContext) {
    // Goal: the numbers change more often than the recorder writes.
    // Method: show a recording that goes on no further, without its open files, ask for two
    // updates a second, and check the page then gives this Mac's open files and processor.
    let mut board = Board::open(cx, "between");
    assert_eq!(board.open_files(), None);
    assert_eq!(board.cpu(), RECORDED);

    board.choose(Updates::Twice);
    board.pass(2);

    assert!(board.open_files() > Some(0));
    assert!(board.cpu().is_some());
    assert_ne!(board.cpu(), RECORDED);
    board.close();
}

#[gpui::test]
fn a_page_updated_once_a_second_says_what_the_recorder_read(cx: &mut TestAppContext) {
    // Goal: nothing reads the Mac beside the recorder unless the user asks for it.
    // Method: let the same time pass on a page as Flightdeck ships it.
    let mut board = Board::open(cx, "between-once");

    board.choose(Updates::Once);
    board.pass(2);

    assert_eq!(board.open_files(), None);
    assert_eq!(board.cpu(), RECORDED);
    board.close();
}

#[gpui::test]
fn a_page_that_holds_a_second_says_what_that_second_read(cx: &mut TestAppContext) {
    // Goal: a second the user holds never shows a number of the present Mac.
    // Method: have the page say what the Mac does now, hold a recorded second, and compare its
    // numbers with the recorded ones, then again once more turns have come.
    let mut board = Board::open(cx, "between-held");
    board.choose(Updates::Twice);
    board.pass(2);
    assert_ne!(board.cpu(), RECORDED);

    board.page.update(&mut board.context, |page, cx| {
        page.pin_second(MORNING + 2, cx);
    });
    board.context.run_until_parked();
    assert_eq!(board.open_files(), None);

    board.pass(2);
    assert_eq!(board.open_files(), None);
    board.close();
}
