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

    #[test]
    fn an_hour_reads_under_its_own_name_and_no_other() {
        // Goal: an hour file reads only under its own hour and stamp, and never as a day.
        // Method: check an hour's header against its name, a later hour's name and a day's.
        let header = period_header(20_788 * 24 + 12, 1_764_590_400);
        let own = name_parse("2026-12-01", "12Z-1764590400.hour").unwrap();
        let later = name_parse("2026-12-01", "13Z-1764590400.hour").unwrap();
        let day = name_parse("2026-12-01", "day-1764590400.day").unwrap();

        assert!(own.period_check(Period::Hour, &header).is_ok());
        assert!(later.period_check(Period::Hour, &header).is_err());
        assert!(day.period_check(Period::Day, &header).is_err());
        assert!(own.period_check(Period::Day, &header).is_err());
    }

    #[test]
    fn a_day_reads_under_its_own_name_and_no_other() {
        // Goal: a day file reads only under its own day and stamp.
        // Method: check a day's header against its name and the next day's.
        let header = period_header(20_788, 1_796_169_600);
        let own = name_parse("2026-12-01", "day-1796169600.day").unwrap();
        let next = name_parse("2026-12-02", "day-1796169600.day").unwrap();

        assert!(own.period_check(Period::Day, &header).is_ok());
        assert!(next.period_check(Period::Day, &header).is_err());
    }

    #[test]
    fn an_open_file_reads_under_its_own_name_and_no_other() {
        // Goal: recovery seals an open file only under the minute, run and part it names.
        // Method: check an open file's header against its name and against another part's.
        let mut file = DecodedFile::new();
        file.run = run_bytes();
        file.part = 7;
        file.wall_minute = 20_788 * 1_440 + 13 * 60 + 5;
        let own = name_parse("open", &format!("13-05Z-{RUN}-7.open")).unwrap();
        let other = name_parse("open", &format!("13-05Z-{RUN}-8.open")).unwrap();

        assert!(own.open_check(&file).is_ok());
        assert!(other.open_check(&file).is_err());
    }
}
