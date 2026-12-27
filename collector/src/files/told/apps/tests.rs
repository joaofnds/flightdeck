use recording_files::work::{APPS_MAX, AppHash, Work};

use super::{Apps, LINE_APPS_MAX};
use crate::files::told::LINE_BYTES_MAX;

fn apps(told_apart: usize, worked: &[(u64, i64)], others_ns: i64) -> Apps {
    let worked: Vec<_> = worked
        .iter()
        .map(|&(hash, ns)| (AppHash(hash), ns))
        .collect();
    Apps::new((7, 1_000_000_123), told_apart, others_ns, &worked)
}

#[test]
fn what_each_app_did_travels_in_a_line() {
    // Goal: the app can draw the Apps of a second without reading the files.
    // Method: encode a line that tells of two of a second's thirteen Apps, and parse it.
    let apps = apps(13, &[(0xabc, 900), (0xffff_ffff_ffff_ffff, 40)], 5);

    let mut buffer = [0; LINE_BYTES_MAX];
    let line = apps.encode(&mut buffer);

    assert_eq!(
        line,
        "apps 1 7 1000000123 13 5 0000000000000abc:900 ffffffffffffffff:40"
    );
    assert_eq!(Apps::parse(line), Some(apps));
}

#[test]
fn the_longest_numbers_fit_a_line() {
    // Goal: no second is too much for the lines, which the recorder would stop over.
    // Method: encode the most Apps, each with the largest numbers there are.
    let most = [(u64::MAX, i64::MAX); LINE_APPS_MAX];
    let apps = Apps {
        tick: u64::MAX,
        elapsed_ns: u64::MAX,
        ..apps(APPS_MAX, &most, i64::MAX)
    };

    let told = Apps::parse(apps.encode(&mut [0; LINE_BYTES_MAX]));

    assert_eq!(told, Some(apps));
}

mod a_second {
    use super::*;

    /// The lines that tell of a second in which `count` Apps each worked a nanosecond more than the
    /// one before, and others for five.
    fn told(count: u8) -> Vec<Apps> {
        let hashes = (0..u64::from(count)).map(AppHash);
        let apps: Vec<_> = hashes.zip(1_i64..).collect();
        let work = Work {
            apps: &apps,
            others_ns: 5,
        };
        Apps::lines((7, 1_000_000_123), work).collect()
    }

    #[test]
    fn is_told_in_as_many_lines_as_its_apps_need() {
        // Goal: each App that worked is told of, however many did, and a reader knows of how many.
        // Method: tell of one App more than fits a line, and read what each line tells.
        let lines = told(12);

        let told: Vec<_> = lines
            .iter()
            .map(|line| (line.told_apart, line.apps().len(), line.others_ns))
            .collect();
        assert_eq!(told, [(12, 11, 5), (12, 1, 5)]);
        assert_eq!(lines[1].apps(), [(AppHash(11), 12)]);
    }

    #[test]
    fn whose_apps_fill_a_line_takes_no_other() {
        // Goal: the recorder writes no line that tells nothing.
        // Method: tell of as many Apps as fit a line.
        assert_eq!(told(11).len(), 1);
    }

    #[test]
    fn in_which_no_app_worked_takes_one() {
        // Goal: a Mac at rest is told as one, not as a second nobody read.
        // Method: tell of a second without Apps, and encode its line.
        let lines = told(0);

        assert_eq!(lines.len(), 1);
        assert_eq!(
            lines[0].encode(&mut [0; LINE_BYTES_MAX]),
            "apps 1 7 1000000123 0 5"
        );
    }
}

mod a_line {
    use super::*;

    fn refuses(line: &str) {
        assert_eq!(Apps::parse(line), None);
    }

    #[test]
    fn refuses_another_version() {
        // Goal: a line of another build's shape never reads as this one's.
        // Method: change the version alone.
        refuses("apps 2 7 1000000000 1 5 00000000000000ab:900");
    }

    #[test]
    fn refuses_a_line_cut_short() {
        // Goal: half a line never passes for a Mac at rest.
        // Method: leave out what the others did.
        refuses("apps 1 7 1000000000 1");
    }

    #[test]
    fn refuses_an_app_without_its_work() {
        // Goal: an App is never drawn at rest for want of its reading.
        // Method: cut the line inside its last App.
        refuses("apps 1 7 1000000000 1 5 00000000000000ab");
    }

    #[test]
    fn refuses_work_below_none() {
        // Goal: no layer of a graph ever has a height below zero.
        // Method: have an App do less than nothing.
        refuses("apps 1 7 1000000000 1 5 00000000000000ab:-900");
    }

    #[test]
    fn refuses_more_apps_than_it_has_room_for() {
        // Goal: a line of another build's bound never reads as part of a second.
        // Method: name one App more than there is room for.
        let apps = " ab:9".repeat(LINE_APPS_MAX + 1);

        refuses(&format!("apps 1 7 1000000000 {APPS_MAX} 5{apps}"));
    }

    #[test]
    fn refuses_more_apps_than_it_says_the_second_has() {
        // Goal: a reader never waits for less than it has.
        // Method: name two Apps of a second that has one.
        refuses("apps 1 7 1000000000 1 5 ab:9 ac:8");
    }

    #[test]
    fn refuses_a_second_of_more_apps_than_are_told_apart() {
        // Goal: no line makes the app hold more Apps of a second than the recorder tells.
        // Method: say that the second has one App more than there may be.
        let too_many = APPS_MAX + 1;

        refuses(&format!("apps 1 7 1000000000 {too_many} 5 ab:9"));
    }
}
