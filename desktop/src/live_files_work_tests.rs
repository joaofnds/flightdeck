//! What a page does with a read that ended before it brought anything.
use std::sync::Arc;
use std::time::Duration;

use gpui::TestAppContext;

use super::super::everything_tests::recording;
use super::super::tests::{MORNING, window_from_files_on};
use super::{Finished, LET_GO};
use crate::live_dashboards::EVERYTHING_ROUTE;

#[gpui::test]
fn a_read_the_user_ended_is_read_again_and_is_no_failure(cx: &mut TestAppContext) {
    // Goal: a user who steps elsewhere and back while the processes under a row are read never
    // sees an error, nor a page that rests as it does after one.
    // Method: hand the page the end of the read it waits for, as a read nobody waits for ends, and
    // ask for its error and whether it reads again.
    let recording = recording("work-let-go");
    let (page, mut context) = window_from_files_on(cx, EVERYTHING_ROUTE, recording, MORNING + 6);
    context.run_until_parked();

    page.update(&mut context, |page, cx| {
        assert!(page.schedule_page(false, cx));
    });
    // A failed read rests in proportion to how long it took.
    let scheduler = context.dispatcher.scheduler();
    scheduler.clock().advance(Duration::from_secs(1));

    page.update(&mut context, |page, cx| {
        let chart = page.files_chart.as_ref().unwrap();
        let selection = Arc::clone(&chart.work.active.as_ref().unwrap().selection);
        let ended = Finished {
            page: Box::new(chart.page.following()),
            panels: Some(Vec::new()),
            directories_changed: false,
            watched: Ok(()),
            read: Err(LET_GO),
        };
        page.page_ready(&selection, ended, cx);

        assert_eq!(page.files_chart_error(), None);
        assert!(page.files_loading());
    });
}
