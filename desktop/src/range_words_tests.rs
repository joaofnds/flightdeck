use super::{Asked, asked_range};
use crate::chart_axes::interval_text;
use crate::live_time_navigation::local_second;

/// A Tuesday at 14:20:30, away from any clock change.
const NOW: &str = "2026-12-22 14:20:30";

fn at(text: &str) -> u64 {
    local_second(text).unwrap()
}

fn asked(text: &str) -> Result<Asked, String> {
    asked_range(text, at(NOW))
}

/// The seconds from `first` until `end`, as two clock readings bound them.
fn between(first: &str, end: &str) -> Asked {
    Asked::Between {
        first: at(first),
        last: at(end) - 1,
    }
}

macro_rules! rows {
    ($($name:ident: $text:expr => $asked:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: words name the range a reader would take them to mean at 14:20:30 on a
                // Tuesday. Method: read them and compare with the range they name.
                assert_eq!(asked($text), $asked);
            }
        )*
    };
}

#[test]
fn the_ends_a_range_is_named_by_ask_for_it_again() {
    // Goal: a reader who types what the bar says gets the range it says it of. Method: read the
    // name of a range of whole minutes and that of one that starts and ends within one.
    for (first, end) in [("13:00:00", "14:10:00"), ("13:00:05", "13:07:35")] {
        let [first, end] = [first, end].map(|time| at(&format!("2026-12-22 {time}")));
        let name = interval_text(&(first..end));

        let last = end - 1;
        assert_eq!(asked(&name), Ok(Asked::Between { first, last }));
    }
}

rows! {
    reads_a_number_of_hours: "2h" => Ok(Asked::Past(7_200));
    reads_a_number_with_a_space_and_a_word: " Past 30 minutes " => Ok(Asked::Past(1_800));
    reads_last_before_a_length: "last 90 sec" => Ok(Asked::Past(90));
    reads_a_decimal_length: "1.5 hours" => Ok(Asked::Past(5_400));
    reads_two_units_together: "1h 30m" => Ok(Asked::Past(5_400));
    reads_days: "2d" => Ok(Asked::Past(172_800));
    reads_everything: "All" => Ok(Asked::Everything);
    reads_the_whole_recording: "whole recording" => Ok(Asked::Everything);
    reads_today_as_the_seconds_since_midnight:
        "today" => Ok(Asked::Past(at(NOW) - at("2026-12-22 00:00:00") + 1));
    reads_yesterday: "yesterday" => Ok(between("2026-12-21 00:00:00", "2026-12-22 00:00:00"));
    reads_two_times_today:
        "13:00 - 14:10" => Ok(between("2026-12-22 13:00:00", "2026-12-22 14:10:00"));
    reads_two_times_without_spaces:
        "13:00-14:10" => Ok(between("2026-12-22 13:00:00", "2026-12-22 14:10:00"));
    reads_an_en_dash: "13:00 – 14:10" => Ok(between("2026-12-22 13:00:00", "2026-12-22 14:10:00"));
    reads_to_between_hours:
        "9am to 1pm" => Ok(between("2026-12-22 09:00:00", "2026-12-22 13:00:00"));
    reads_seconds:
        "13:00:05 - 13:00:15" => Ok(between("2026-12-22 13:00:05", "2026-12-22 13:00:15"));
    reads_noon_and_midnight:
        "12am - 12pm" => Ok(between("2026-12-22 00:00:00", "2026-12-22 12:00:00"));
    puts_a_time_still_to_come_on_the_day_before:
        "14:00 - 15:30" => Ok(between("2026-12-21 14:00:00", "2026-12-21 15:30:00"));
    reads_two_times_across_midnight:
        "23:00 - 1:00" => Ok(between("2026-12-21 23:00:00", "2026-12-22 01:00:00"));
    reads_a_day_before_the_first_time:
        "mon 23:00 - 1:00" => Ok(between("2026-12-21 23:00:00", "2026-12-22 01:00:00"));
    reads_a_weekday_as_the_latest_past_one:
        "wednesday 9:00 - 10:00" => Ok(between("2026-12-16 09:00:00", "2026-12-16 10:00:00"));
    reads_yesterday_before_a_time:
        "yesterday 9:00 - 10:00" => Ok(between("2026-12-21 09:00:00", "2026-12-21 10:00:00"));
    reads_dates:
        "2026-12-20 09:00 - 2026-12-21 10:00"
            => Ok(between("2026-12-20 09:00:00", "2026-12-21 10:00:00"));
    reads_a_time_until_now:
        "13:00 - now" => Ok(Asked::Past(at(NOW) - at("2026-12-22 13:00:00") + 1));
    reads_since: "since 13:00" => Ok(Asked::Past(at(NOW) - at("2026-12-22 13:00:00") + 1));
    reads_one_time_as_a_second_to_go_to: "13:05" => Ok(Asked::At(at("2026-12-22 13:05:00")));
    reads_a_full_local_time_as_a_second_to_go_to:
        "2026-12-20 13:05:09" => Ok(Asked::At(at("2026-12-20 13:05:09")));
}

macro_rules! refused {
    ($($name:ident: $text:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: words that name no range are refused with a reason, never guessed at.
                // Method: read them and expect a message.
                let refusal = asked($text).unwrap_err();
                assert!(!refusal.is_empty());
            }
        )*
    };
}

refused! {
    refuses_no_words: "";
    refuses_words_of_no_range: "lunch";
    refuses_a_length_of_nothing: "0m";
    refuses_a_length_past_any_recording: "99999999999999999999h";
    refuses_an_hour_no_clock_shows: "25:00 - 26:00";
    refuses_a_thirteenth_hour_of_the_afternoon: "13pm";
    refuses_a_minute_no_clock_shows: "12:60";
    refuses_a_range_that_ends_before_it_starts: "2026-12-21 10:00 - 2026-12-20 10:00";
    refuses_a_date_still_to_come: "2027-01-01 10:00";
    refuses_three_times: "9:00 - 10:00 - 11:00";
    refuses_a_day_without_a_time_in_a_range: "monday - tuesday";
}
