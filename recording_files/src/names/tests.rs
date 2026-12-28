use super::{FileName, day_of_date, name_parse};

const RUN: &str = "0123456789abcdef0123456789abcdef";

fn run_bytes() -> [u8; 16] {
    [
        0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd,
        0xef,
    ]
}

#[test]
fn a_minute_file_s_name_gives_its_minute_run_part_and_stamp() {
    // Goal: a reader knows from a minute file's place what its header must say.
    // Method: parse a minute file's name in its day's directory.
    let name = format!("13-04Z-{RUN}-6-1764595440.minute");

    let parsed = name_parse("2026-12-01", &name);

    let minute = day_of_date("2026-12-01").unwrap() * 1_440 + 13 * 60 + 4;
    assert_eq!(
        parsed,
        Ok(FileName::Minute {
            wall_minute: minute,
            run: run_bytes(),
            part: 6,
            stamp: 1_764_595_440
        })
    );
}

#[test]
fn an_hour_and_a_day_file_s_names_give_their_start_and_stamp() {
    // Goal: a reader knows from an hour or day file's place what its header must say.
    // Method: parse an hour file's and a day file's names in their day's directory.
    let day = day_of_date("2026-12-01").unwrap();

    let hour = name_parse("2026-12-01", "12Z-1764590400.hour");
    let whole = name_parse("2026-12-01", "day-1764633600.day");

    assert_eq!(
        hour,
        Ok(FileName::Hour {
            wall_hour: day * 24 + 12,
            stamp: 1_764_590_400
        })
    );
    assert_eq!(
        whole,
        Ok(FileName::Day {
            wall_day: day,
            stamp: 1_764_633_600
        })
    );
}

#[test]
fn an_open_file_s_name_gives_its_minute_of_the_day_run_and_part() {
    // Goal: recovery knows from an open file's name what its header must say.
    // Method: parse an open file's name, which has no day directory.
    let parsed = name_parse("open", &format!("13-05Z-{RUN}-7.open"));

    assert_eq!(
        parsed,
        Ok(FileName::Open {
            minute_of_day: 13 * 60 + 5,
            run: run_bytes(),
            part: 7
        })
    );
}

#[test]
fn the_dates_of_the_epoch_and_a_leap_day_are_the_days_they_name() {
    // Goal: a day directory's date gives the wall day the files in it begin.
    // Method: convert 1970-01-01, 2024-02-29 and 2026-12-01.
    assert_eq!(day_of_date("1970-01-01"), Ok(0));
    assert_eq!(day_of_date("2024-02-29"), Ok(19_782));
    assert_eq!(day_of_date("2026-12-01"), Ok(20_788));
}

macro_rules! refused_cases {
    ($($name:ident: $directory:expr, $file:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a name the format does not give is no file of the recording.
                // Method: parse it.
                assert!(name_parse($directory, &$file).is_err());
            }
        )*
    };
}

refused_cases! {
    a_minute_past_the_hour_is_refused: "2026-12-01", format!("13-60Z-{RUN}-6-1.minute");
    an_hour_past_the_day_is_refused: "2026-12-01", "24Z-1.hour";
    a_run_of_capitals_is_refused: "2026-12-01",
        format!("13-04Z-{}-6-1.minute", RUN.to_uppercase());
    a_short_run_is_refused: "2026-12-01", "13-04Z-0123-6-1.minute";
    a_part_with_a_sign_is_refused: "2026-12-01", format!("13-04Z-{RUN}-+6-1.minute");
    a_stamp_past_u64_is_refused: "2026-12-01",
        format!("13-04Z-{RUN}-6-99999999999999999999.minute");
    a_date_that_is_no_day_is_refused: "2026-02-30", "12Z-1.hour";
    the_29th_of_february_of_a_common_year_is_refused: "2025-02-29", "12Z-1.hour";
    the_29th_of_february_of_a_century_that_is_not_leap_is_refused: "2100-02-29",
        "12Z-1.hour";
    a_date_in_another_shape_is_refused: "2026-2-01", "12Z-1.hour";
    a_name_of_another_kind_is_refused: "2026-12-01", "12Z-1.hours";
    a_temporary_name_is_refused: "open", ".13-04Z-1.minute.tmp";
    a_part_with_a_leading_zero_is_refused: "2026-12-01", format!("13-04Z-{RUN}-06-1.minute");
    a_minute_s_stamp_with_a_leading_zero_is_refused: "2026-12-01",
        format!("13-04Z-{RUN}-6-01764595440.minute");
    an_hour_s_stamp_with_a_leading_zero_is_refused: "2026-12-01", "12Z-01764590400.hour";
    a_day_s_stamp_with_leading_zeros_is_refused: "2026-12-01", "day-001764590400.day";
    an_open_file_s_part_with_a_leading_zero_is_refused: "open",
        format!("13-04Z-{RUN}-07.open");
    a_minute_s_stamp_past_the_clock_s_range_is_refused: "2026-12-01",
        format!("13-04Z-{RUN}-6-9223372037.minute");
    an_hour_s_stamp_past_the_clock_s_range_is_refused: "2026-12-01",
        "12Z-18446744073709551615.hour";
    a_day_s_stamp_past_the_clock_s_range_is_refused: "2026-12-01", "day-9223372037.day";
}

#[test]
fn a_stamp_at_the_end_of_the_clock_s_range_is_a_file() {
    // Goal: the range refuses only stamps whose place in nanoseconds would not fit the clock's
    // signed offset, the year 2262, so every stamp of this era names a file.
    // Method: parse an hour file's name stamped at the last whole second that fits.
    let parsed = name_parse("2026-12-01", "12Z-9223372036.hour");

    assert!(parsed.is_ok());
}

mod when_a_header_is_checked_against_its_name {
    use super::*;
    use crate::minute::MinuteHeader;
    use crate::open_file::DecodedFile;
    use crate::period::{LeftOut, Period, PeriodHeader};

    fn minute_name() -> FileName {
        name_parse("2026-12-01", &format!("13-04Z-{RUN}-6-1764595440.minute")).unwrap()
    }

    fn minute_header() -> MinuteHeader {
        MinuteHeader {
            run: run_bytes(),
            part: 6,
            wall_minute: 20_788 * 1_440 + 13 * 60 + 4,
            stamp: 1_764_595_440,
            ..MinuteHeader::default()
        }
    }

    fn period_header(start: u64, stamp: u64) -> PeriodHeader {
        PeriodHeader {
            start,
            stamp,
            left_out: LeftOut::default(),
            places: 0,
            runs: 0,
            apps: 0,
            groups: 0,
            facts: Vec::new(),
            totals: Vec::new(),
        }
    }

    macro_rules! minute_cases {
        ($($name:ident: $change:expr => $read:expr;)*) => {
            $(
                #[test]
                fn $name() {
                    // Goal: a minute file reads only under the name its header gives, so a copy
                    // under another name is refused rather than counted twice.
                    // Method: change one field of the header and check it against the name.
                    let mut header = minute_header();
                    let change: fn(&mut MinuteHeader) = $change;
                    change(&mut header);

                    assert_eq!(minute_name().minute_check(&header).is_ok(), $read);
                }
            )*
        };
    }

    minute_cases! {
        a_minute_under_its_own_name_reads: |_| {} => true;
        a_minute_of_another_minute_is_refused: |header| header.wall_minute += 1 => false;
        a_minute_of_another_run_is_refused: |header| header.run[15] ^= 1 => false;
        a_minute_of_another_part_is_refused: |header| header.part += 1 => false;
        a_minute_of_another_stamp_is_refused: |header| header.stamp += 1 => false;
    }

    macro_rules! period_cases {
        ($($name:ident: $period:expr, $change:expr => $read:expr;)*) => {
            $(
                #[test]
                fn $name() {
                    // Goal: an hour or day file reads only under the name its header gives, so
                    // a copy under another hour, day or stamp is refused (review T6).
                    // Method: change one field of the header and check it against the name.
                    let (period, name, mut header) = $period;
                    let change: fn(&mut PeriodHeader) = $change;
                    change(&mut header);

                    assert_eq!(name.period_check(period, &header).is_ok(), $read);
                }
            )*
        };
    }

    /// Hour 12 of 2026-12-01, its name and its header.
    fn hour() -> (Period, FileName, PeriodHeader) {
        let name = name_parse("2026-12-01", "12Z-1764590400.hour").unwrap();
        (
            Period::Hour,
            name,
            period_header(20_788 * 24 + 12, 1_764_590_400),
        )
    }

    /// 2026-12-01, its day file's name and its header.
    fn day() -> (Period, FileName, PeriodHeader) {
        let name = name_parse("2026-12-01", "day-1796169600.day").unwrap();
        (Period::Day, name, period_header(20_788, 1_796_169_600))
    }

    period_cases! {
        an_hour_under_its_own_name_reads: hour(), |_| {} => true;
        an_hour_of_another_hour_is_refused: hour(), |header| header.start += 1 => false;
        an_hour_of_another_stamp_is_refused: hour(), |header| header.stamp += 1 => false;
        an_hour_read_as_a_day_is_refused: (Period::Day, hour().1, hour().2), |_| {} => false;
        a_day_under_its_own_name_reads: day(), |_| {} => true;
        a_day_of_another_day_is_refused: day(), |header| header.start += 1 => false;
        a_day_of_another_stamp_is_refused: day(), |header| header.stamp += 1 => false;
    }

    macro_rules! open_cases {
        ($($name:ident: $change:expr => $read:expr;)*) => {
            $(
                #[test]
                fn $name() {
                    // Goal: recovery seals an open file only under the minute, run and part it
                    // names (review T6).
                    // Method: change one field of the header and check it against the name.
                    let name = name_parse("open", &format!("13-05Z-{RUN}-7.open")).unwrap();
                    let mut file = DecodedFile::new();
                    file.tables.run = run_bytes();
                    file.tables.part = 7;
                    file.tables.wall_minute = 20_788 * 1_440 + 13 * 60 + 5;
                    let change: fn(&mut DecodedFile) = $change;
                    change(&mut file);

                    assert_eq!(name.open_check(&file.tables).is_ok(), $read);
                }
            )*
        };
    }

    open_cases! {
        an_open_file_under_its_own_name_reads: |_| {} => true;
        an_open_file_of_another_minute_is_refused: |file| file.tables.wall_minute += 1 => false;
        an_open_file_of_another_run_is_refused: |file| file.tables.run[15] ^= 1 => false;
        an_open_file_of_another_part_is_refused: |file| file.tables.part += 1 => false;
    }
}

mod written {
    use super::super::{
        FileName, date_name, day_of_date, minute_name, minute_temp_name, name_parse, open_name,
        period_name, period_temp_name, temporary_parse,
    };
    use super::run_bytes;
    use crate::period::{Period, PeriodName};

    #[test]
    fn a_written_minute_name_parses_back_to_its_minute_run_part_and_stamp() {
        // Goal: the process names a minute file as a reader parses it.
        // Method: write a minute file's name and parse it in its date's directory.
        let wall_minute = day_of_date("2026-12-01").unwrap() * 1_440 + 13 * 60 + 4;

        let name = minute_name(wall_minute, run_bytes(), 6, 1_764_595_440);

        assert_eq!(
            name_parse(date_name(wall_minute / 1_440).as_str(), name.as_str()),
            Ok(FileName::Minute {
                wall_minute,
                run: run_bytes(),
                part: 6,
                stamp: 1_764_595_440
            })
        );
    }

    #[test]
    fn written_hour_day_and_open_names_parse_back_to_what_they_name() {
        // Goal: every name the process writes is one a reader parses to the same file.
        // Method: write an hour's, a day's and an open file's names and parse each.
        let day = day_of_date("2026-12-01").unwrap();
        let date = date_name(day);

        let hour = name_parse(
            date.as_str(),
            period_name(
                Period::Hour,
                PeriodName {
                    start: day * 24 + 12,
                    stamp: 7,
                },
            )
            .as_str(),
        );
        let whole = name_parse(
            date.as_str(),
            period_name(
                Period::Day,
                PeriodName {
                    start: day,
                    stamp: 9,
                },
            )
            .as_str(),
        );
        let open = name_parse(
            "open",
            open_name(day * 1_440 + 601, run_bytes(), 0).as_str(),
        );

        assert_eq!(
            hour,
            Ok(FileName::Hour {
                wall_hour: day * 24 + 12,
                stamp: 7
            })
        );
        assert_eq!(
            whole,
            Ok(FileName::Day {
                wall_day: day,
                stamp: 9
            })
        );
        assert_eq!(
            open,
            Ok(FileName::Open {
                minute_of_day: 601,
                run: run_bytes(),
                part: 0
            })
        );
    }

    macro_rules! date_cases {
        ($($name:ident: $date:expr;)*) => {
            $(
                #[test]
                fn $name() {
                    // Goal: a day directory's name places its files on the day the process
                    // meant.
                    // Method: parse the date, and write the name of the day it gives.
                    let day = day_of_date($date).unwrap();

                    assert_eq!(date_name(day).as_str(), $date);
                }
            )*
        };
    }

    date_cases! {
        the_epoch_s_date_gives_back_its_day: "1970-01-01";
        a_leap_day_gives_back_its_day: "2024-02-29";
        a_day_of_this_year_gives_back_its_day: "2026-12-01";
        the_last_day_of_9999_gives_back_its_day: "9999-12-31";
    }

    macro_rules! temporary_cases {
        ($($name:ident: $temporary:expr;)*) => {
            $(
                #[test]
                fn $name() {
                    // Goal: no reader takes a build or seal under way for a file of the
                    // recording.
                    // Method: write the temporary name and parse it in `open/` and in a day's
                    // directory.
                    let day = day_of_date("2026-12-01").unwrap();
                    let name = $temporary(day);

                    let in_open = name_parse("open", name.as_str());
                    let in_day = name_parse("2026-12-01", name.as_str());

                    assert!(name.as_str().starts_with('.'));
                    assert_eq!(name.as_str().rsplit('.').next(), Some("tmp"));
                    assert!(in_open.is_err());
                    assert!(in_day.is_err());
                }
            )*
        };
    }

    temporary_cases! {
        a_seal_s_temporary_name_parses_as_no_file:
            |day| minute_temp_name(day * 1_440, run_bytes(), 1, 5);
        an_hour_build_s_temporary_name_parses_as_no_file:
            |day| period_temp_name(Period::Hour, PeriodName { start: day * 24, stamp: 5 });
        a_day_build_s_temporary_name_parses_as_no_file:
            |day| period_temp_name(Period::Day, PeriodName { start: day, stamp: 5 });
    }

    macro_rules! written_back_cases {
        ($($name:ident: $directory:expr, $file:expr;)*) => {
            $(
                #[test]
                fn $name() {
                    // Goal: a name parsed from a listing names the same file when the process
                    // deletes or opens it, so no listed name is taken as it came.
                    // Method: parse the name and write it back.
                    let file = $file;

                    let parsed = name_parse($directory, &file).unwrap();

                    assert_eq!(parsed.name().as_str(), file);
                }
            )*
        };
    }

    written_back_cases! {
        a_minute_name_writes_back_as_it_was_listed: "2026-12-01",
            format!("13-04Z-{}-6-1764595440.minute", super::RUN);
        an_hour_name_writes_back_as_it_was_listed: "2026-12-01", "12Z-1764590400.hour";
        a_day_name_writes_back_as_it_was_listed: "2026-12-01", "day-1764590400.day";
        an_open_name_writes_back_as_it_was_listed: "open", format!("13-04Z-{}-7.open", super::RUN);
    }

    #[test]
    fn each_temporary_name_the_process_writes_is_its_own_temporary() {
        // Goal: a start deletes the seals and builds a crash left under way.
        // Method: write each temporary name and parse it as a temporary.
        let day = day_of_date("2026-12-01").unwrap();
        let names = [
            minute_temp_name(day * 1_440 + 604, run_bytes(), 1, 5),
            period_temp_name(
                Period::Hour,
                PeriodName {
                    start: day * 24 + 13,
                    stamp: 5,
                },
            ),
            period_temp_name(
                Period::Day,
                PeriodName {
                    start: day,
                    stamp: 5,
                },
            ),
        ];

        for name in names {
            assert_eq!(temporary_parse(name.as_str()), Ok(name), "{name:?}");
        }
    }

    macro_rules! not_temporary_cases {
        ($($name:ident: $file:expr;)*) => {
            $(
                #[test]
                fn $name() {
                    // Goal: a start deletes no file in `open/` the process did not write.
                    // Method: parse the name as a temporary.
                    assert!(temporary_parse(&$file).is_err());
                }
            )*
        };
    }

    not_temporary_cases! {
        finder_s_file_is_not_a_temporary: ".DS_Store";
        a_dot_name_past_every_written_name_is_not_a_temporary: format!(".{}", "a".repeat(120));
        a_minute_name_without_tmp_is_not_a_temporary:
            format!(".13-04Z-{}-6-5.minute", super::RUN);
        a_temporary_stamp_with_a_leading_zero_is_not_a_temporary: ".13Z-05.hour.tmp";
        a_temporary_of_an_open_file_is_not_a_temporary:
            format!(".13-04Z-{}-7.open.tmp", super::RUN);
        a_day_temporary_of_no_date_is_not_a_temporary: ".2026-13-01-5.day.tmp";
        a_short_dot_name_is_not_a_temporary: ".day.tmp";
    }
}

#[test]
fn an_overflow_group_keeps_the_full_run_sequence_number() {
    // A long run can pass the 32-bit boundary before its first overflow.
    let before = u64::from(u32::MAX) + 1;
    let group = super::event_group(8, before, 300_000);

    assert_eq!(group.as_str(), "8.4294967296.300000");
    assert_eq!(
        super::parse_event_group(group.as_str()),
        Ok((8, before, 300_000))
    );
}

#[test]
fn an_inline_tick_cannot_name_an_overflow_group() {
    assert!(super::parse_event_group("7.0.20736").is_err());
}

#[test]
fn an_overflow_group_cannot_wrap_the_last_event_number() {
    assert!(super::parse_event_group("7.18446744073709551615.300000").is_err());
}
