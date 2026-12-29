use super::AskedText;
use crate::live_board_format::{ChartFormat, Format};

const GIGABYTES: ChartFormat = ChartFormat {
    format: Format::Gigabytes,
    alone: false,
};

#[test]
fn the_numbers_of_the_heading_add_up_as_they_are_said() {
    // Goal: a reader who subtracts gets the number they read. Method: ask for a reading that
    // rounds up past the memory the Mac has, one that rounds to it, and one below it.
    let said = |asked| AskedText::of(GIGABYTES, (asked, 48.0), None);

    assert_eq!(said(68.6).whole(), "69 GB asked for, 21 GB more than fits");
    assert_eq!(said(48.4).whole(), "48 GB asked for");
    assert_eq!(said(40.0).whole(), "40 GB asked for");
}

#[test]
fn a_heading_without_room_keeps_its_first_part_whole() {
    // Goal: no reader meets a sentence cut short. Method: give room for one part and for both.
    let said = AskedText::of(GIGABYTES, (69.0, 48.0), None);

    assert_eq!(
        said.clone().within(|text| text.len() < 20),
        "69 GB asked for"
    );
    assert_eq!(said.clone().within(|_| true), said.whole());
}
