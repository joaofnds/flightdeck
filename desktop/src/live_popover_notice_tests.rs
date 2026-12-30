//! Goal: the popover says in few words what is wrong with the recording, why, and since when.
//! Method: each test words a status that the recording's policy gives, and reads the words.
use gpui::TestAppContext;

use super::*;
use crate::chart_axes::{clock, other_day};

const NOW: u64 = 1_796_119_200;

fn worded(status: &str) -> (String, String) {
    let notice = Notice::new((status.to_owned(), false), None, NOW);
    (notice.title, notice.detail)
}

#[test]
fn a_reason_stands_under_what_it_explains() {
    assert_eq!(
        worded("Recording paused: the disk is full"),
        ("Recording paused".into(), "The disk is full.".into())
    );
}

#[test]
fn a_reason_with_a_colon_of_its_own_stays_whole() {
    let status = "Recording stopped: the app cannot read the recording process: a line is not text";

    let (title, detail) = worded(status);

    assert_eq!(title, "Recording stopped");
    assert_eq!(
        detail,
        "The app cannot read the recording process: a line is not text."
    );
}

#[test]
fn what_flightdeck_does_about_it_stands_under_what_happened() {
    assert_eq!(
        worded("Recording, but a minute could not be saved. Flightdeck will try again."),
        (
            "Recording, but a minute could not be saved".into(),
            "Flightdeck will try again.".into()
        )
    );
}

#[test]
fn a_status_that_says_all_has_nothing_under_it() {
    assert_eq!(
        worded("The newest reading could not be saved."),
        (
            "The newest reading could not be saved".into(),
            String::new()
        )
    );
}

#[test]
fn a_second_fault_stands_after_the_first() {
    let status = "No new readings for 6 s\nOld readings could not be deleted. Flightdeck will try \
                  again.";

    let (title, detail) = worded(status);

    assert_eq!(title, "No new readings for 6 s");
    assert_eq!(
        detail,
        "Old readings could not be deleted. Flightdeck will try again."
    );
}

#[test]
fn it_says_when_the_last_reading_was_taken() {
    let status = || ("Recording stopped: the disk is full".to_owned(), true);
    let from = |last: u64| Notice::new(status(), Some(last), NOW).detail;

    let today = clock(NOW - 60, false);
    assert_eq!(
        from(NOW - 60),
        format!("The disk is full. The last reading is from {today}.")
    );
    let two_days_ago = NOW - 2 * 86_400;
    let day = other_day(two_days_ago, NOW).unwrap();
    let time = clock(two_days_ago, false);
    assert_eq!(
        from(two_days_ago),
        format!("The disk is full. The last reading is from {day} {time}.")
    );
}

#[gpui::test]
fn it_grows_with_its_words_up_to_three_lines_under_the_title(cx: &mut TestAppContext) {
    let height = |reason: &str| {
        let notice = Notice::new((format!("Recording stopped: {reason}"), false), None, NOW);
        cx.update(|cx| notice.height(cx))
    };

    let one = height("the disk is full");
    let three = height(&"the disk is full ".repeat(6));

    assert!(one < three);
    assert_eq!(height(&"the disk is full ".repeat(30)), one + LINE * 2.0);
}
