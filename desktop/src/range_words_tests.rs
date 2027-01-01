use super::{Asked, asked_range};
use crate::chart_axes::{interval_dated, span_text, span_text_in};
use crate::hour_cycle::HourCycle;
use crate::live_time_navigation::local_second;

/// A Tuesday at 14:20:30, away from any clock change.
const NOW: &str = "2026-12-22 14:20:30";

fn at(text: &str) -> u64 {
    local_second(text).unwrap()
}

fn asked(text: &str) -> Result<Asked, String> {
    asked_range(text, at(NOW), HourCycle::TwentyFour)
}

/// The same where the Mac writes twelve hours.
fn asked_of_twelve(text: &str) -> Result<Asked, String> {
    asked_range(text, at(NOW), HourCycle::Twelve)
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
    // name of a range of whole minutes and that of one that starts and ends within one, of today,
    // of an earlier day, across a midnight and of the year before.
    for (first, end) in [
        ("2026-12-22 13:00:00", "2026-12-22 14:10:00"),
        ("2026-12-22 13:00:05", "2026-12-22 13:07:35"),
        ("2026-12-20 13:00:05", "2026-12-20 13:07:35"),
        ("2026-12-20 23:00:00", "2026-12-21 01:00:00"),
        ("2025-12-30 09:00:00", "2025-12-30 10:00:00"),
    ] {
        let name = span_text(&(at(first)..at(end)), at(NOW));

        assert_eq!(asked(&name), Ok(between(first, end)), "{name}");
    }
}

#[test]
fn the_ends_a_range_is_named_by_in_twelve_hours_ask_for_it_again() {
    // Goal: as above, where the two times say their half of the day once. Method: the same over an
    // afternoon, noon, a midnight and an earlier day, read by a Mac of either clock.
    for (first, end) in [
        ("2026-12-22 13:05:00", "2026-12-22 13:20:00"),
        ("2026-12-22 11:50:00", "2026-12-22 12:05:00"),
        ("2026-12-22 01:05:05", "2026-12-22 01:07:35"),
        ("2026-12-20 13:00:00", "2026-12-20 14:00:00"),
        ("2026-12-20 23:00:00", "2026-12-21 01:00:00"),
    ] {
        let name = span_text_in(&(at(first)..at(end)), at(NOW), HourCycle::Twelve);

        assert_eq!(asked_of_twelve(&name), Ok(between(first, end)), "{name}");
        assert_eq!(asked(&name), Ok(between(first, end)), "{name}");
    }
}

macro_rules! rows_of_twelve {
    ($($name:ident: $text:expr => $asked:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a reader whose Mac writes twelve hours types a time as they read it, and
                // need not say which half of the day it is of. Method: read such words at 14:20:30
                // on a Tuesday.
                assert_eq!(asked_of_twelve($text), $asked);
            }
        )*
    };
}

rows_of_twelve! {
    reads_a_time_of_either_half_as_the_latest_that_has_passed:
        "1:05" => Ok(Asked::At(at("2026-12-22 13:05:00")));
    reads_a_time_whose_afternoon_is_still_to_come_as_the_morning:
        "9:00" => Ok(Asked::At(at("2026-12-22 09:00:00")));
    reads_since_a_time_of_either_half:
        "since 1:00" => Ok(Asked::Past(at(NOW) - at("2026-12-22 13:00:00") + 1));
    reads_two_times_of_either_half:
        "1:00 - 2:10" => Ok(between("2026-12-22 13:00:00", "2026-12-22 14:10:00"));
    reads_two_times_of_either_half_over_noon:
        "11:00 - 1:00" => Ok(between("2026-12-22 11:00:00", "2026-12-22 13:00:00"));
    reads_twelve_as_noon_where_it_has_passed:
        "12:00 - 1:00" => Ok(between("2026-12-22 12:00:00", "2026-12-22 13:00:00"));
    reads_a_half_said_once:
        "1:00 - 2:10 am" => Ok(between("2026-12-22 01:00:00", "2026-12-22 02:10:00"));
    reads_a_half_said_first:
        "11 pm - 1:00" => Ok(between("2026-12-21 23:00:00", "2026-12-22 01:00:00"));
    reads_an_hour_with_its_zero_as_written:
        "01:05" => Ok(Asked::At(at("2026-12-22 01:05:00")));
    reads_an_hour_past_twelve_as_written:
        "13:05" => Ok(Asked::At(at("2026-12-22 13:05:00")));
    reads_the_times_of_two_days_as_written:
        "sun 9:00 - mon 10:00" => Ok(between("2026-12-20 09:00:00", "2026-12-21 10:00:00"));
    follows_the_mac_where_the_end_is_still_to_come_in_twelve_hours:
        "today 1:00 - 3:00" => Ok(Asked::Past(at(NOW) - at("2026-12-22 13:00:00") + 1));
}

#[test]
fn the_ends_a_sentence_gives_across_midnight_ask_for_it_again() {
    // Goal: the times a sentence of the page gives can be typed as they stand. Method: read those
    // of two hours across a midnight, where the sentence names both days.
    let (first, end) = ("2026-12-20 23:00:00", "2026-12-21 01:00:00");
    let name = interval_dated(&(at(first)..at(end)), at(NOW));

    assert_eq!(asked(&name), Ok(between(first, end)), "{name}");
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
    reads_one_of_a_unit: "last hour" => Ok(Asked::Past(3_600));
    reads_a_week: "last week" => Ok(Asked::Past(604_800));
    reads_weeks: "2w" => Ok(Asked::Past(1_209_600));
    reads_a_weekday_alone_as_all_of_it:
        "monday" => Ok(between("2026-12-21 00:00:00", "2026-12-22 00:00:00"));
    reads_the_weekday_of_today_as_the_seconds_since_midnight:
        "tue" => Ok(Asked::Past(at(NOW) - at("2026-12-22 00:00:00") + 1));
    reads_a_date_alone_as_all_of_it:
        "2026-12-20" => Ok(between("2026-12-20 00:00:00", "2026-12-21 00:00:00"));
    reads_a_day_of_a_month:
        "20 Dec" => Ok(between("2026-12-20 00:00:00", "2026-12-21 00:00:00"));
    reads_a_month_before_its_day:
        "December 20" => Ok(between("2026-12-20 00:00:00", "2026-12-21 00:00:00"));
    puts_a_day_still_to_come_in_the_year_before:
        "24 dec 9:00 - 10:00" => Ok(between("2025-12-24 09:00:00", "2025-12-24 10:00:00"));
    reads_since_a_day:
        "since monday" => Ok(Asked::Past(at(NOW) - at("2026-12-21 00:00:00") + 1));
    reads_from_a_day:
        "from monday" => Ok(Asked::Past(at(NOW) - at("2026-12-21 00:00:00") + 1));
    reads_a_day_until_now:
        "20 dec - now" => Ok(Asked::Past(at(NOW) - at("2026-12-20 00:00:00") + 1));
    reads_a_time_ago_as_a_second_to_go_to:
        "2h ago" => Ok(Asked::At(at("2026-12-22 12:20:30")));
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
    reads_yesterday_after_a_time: "3pm yesterday" => Ok(Asked::At(at("2026-12-21 15:00:00")));
    reads_yesterday_after_two_times:
        "9:00 - 10:00 yesterday" => Ok(between("2026-12-21 09:00:00", "2026-12-21 10:00:00"));
    reads_a_day_of_a_month_after_a_time:
        "3 pm 20 dec" => Ok(Asked::At(at("2026-12-20 15:00:00")));
    reads_at_before_a_time: "yesterday at 15:00" => Ok(Asked::At(at("2026-12-21 15:00:00")));
    reads_from_and_to_after_a_day:
        "yesterday from 9:00 to 10:00"
            => Ok(between("2026-12-21 09:00:00", "2026-12-21 10:00:00"));
    reads_on_before_a_day: "on monday" => Ok(between("2026-12-21 00:00:00", "2026-12-22 00:00:00"));
    ends_a_range_of_days_with_the_last_of_them:
        "18 dec - 20 dec" => Ok(between("2026-12-18 00:00:00", "2026-12-21 00:00:00"));
    ends_a_range_of_days_that_goes_on_now:
        "monday - tuesday" => Ok(Asked::Past(at(NOW) - at("2026-12-21 00:00:00") + 1));
    reads_a_time_until_the_end_of_a_day:
        "fri 9:00 - sun" => Ok(between("2026-12-18 09:00:00", "2026-12-21 00:00:00"));
    reads_a_day_until_a_time_of_another:
        "sat - mon 12:00" => Ok(between("2026-12-19 00:00:00", "2026-12-21 12:00:00"));
    starts_on_the_latest_weekday_before_the_end:
        "tue - mon" => Ok(between("2026-12-15 00:00:00", "2026-12-22 00:00:00"));
    ends_now_where_the_end_is_still_to_come:
        "today 14:00 - 15:00" => Ok(Asked::Past(at(NOW) - at("2026-12-22 14:00:00") + 1));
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
    refuses_days_in_the_wrong_order: "2026-12-21 - 2026-12-20";
    refuses_a_day_no_month_has: "31 nov";
    refuses_a_time_before_all_time: "3000w ago";
}

macro_rules! days_asked_for {
    ($($name:ident: $text:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a day beside a number that may be another day or a time is never guessed
                // at, and the message says how to name two days. Method: read such words.
                assert_eq!(asked($text), Err("Name both days, as in 28 dec - 29 dec.".into()));
            }
        )*
    };
}

days_asked_for! {
    asks_for_the_month_of_a_number_after_a_day: "dec 10 - 12";
    asks_for_the_month_of_a_number_before_a_day: "10 - 12 dec";
    asks_for_the_month_of_a_number_no_clock_shows: "dec 28 - 29";
    asks_for_a_day_before_a_day: "9:00 - yesterday";
}
