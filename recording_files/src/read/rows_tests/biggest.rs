//! Questions that rank only the biggest owners. The same question of every owner says what each
//! read, and so how far short an owner may be counted.
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

use super::super::Points;
use super::super::apps::row_owners_bytes;
use super::answer::{Key, asking, read};
use super::recording::{CROWD, sealed, sealed_crowded};
use super::{ACROSS_MIDNIGHT, By, CUT, LAST_HOUR, Question, faults, from_rows};
use crate::apps::KeyKind;
use crate::convert::usize_from_u32;
use crate::directory::tests::Scratch;
use crate::level::Level;

level_cases! {
    the_biggest_fall_short_by_little_over_ten_seconds: biggest_match at TenSeconds over CUT;
    the_biggest_fall_short_by_little_over_minutes: biggest_match at Minute over ACROSS_MIDNIGHT;
    the_biggest_fall_short_by_little_over_hours: biggest_match at Hour over ACROSS_MIDNIGHT;
}

/// Goal: ranking only the biggest puts nobody far from its place, and loses nothing of the whole.
/// Method: rank the page faults by App, program and process, once of everyone and once of the
/// biggest, and compare the sums. An owner may be short by two parts in 256 of the whole.
fn biggest_match(path: &Path, level: Level, seconds: Range<u64>) {
    for by in [By::App, By::Executable, By::Process] {
        let every = from_rows(by);
        let everyone = sums(path, (level, seconds.clone()), &every);
        let biggest = sums(path, (level, seconds.clone()), &every.biggest());

        let whole: i64 = everyone.values().sum();
        assert_eq!(biggest.values().sum::<i64>(), whole);
        for (key, sum) in everyone {
            let short = sum - biggest.get(&key).copied().unwrap_or(0);
            let others = key.0 == KeyKind::Ungrouped;
            assert!(others || (0..=whole * 2 / 256).contains(&short), "{key:?}");
        }
    }
}

/// What each owner of `question` read of its first measure over `seconds`.
fn sums(
    path: &Path,
    (level, seconds): (Level, Range<u64>),
    question: &Question,
) -> BTreeMap<Key, i64> {
    let points = read(path, seconds, level, asking(question));
    let ranked = points.ranked(question, faults()).unwrap();
    let owners = ranked.ranked().iter();
    owners
        .map(|owner| ((owner.kind, owner.key.clone()), ranked.reading(owner).sum))
        .collect()
}

#[test]
fn thousands_of_short_processes_count_as_one() {
    // Goal: a build's processes cannot take the memory a ranking of a whole day needs.
    // Method: rank a recording of thousands of processes that fault one page each beside a few
    // that fault hundreds of thousands, once of everyone and once of the biggest.
    let scratch = Scratch::new("rows-crowded");
    let (path, _process) = sealed_crowded(&scratch);
    let every = Question::new(By::Process, &[faults()]);
    let read = |question: &Question| read(&path, LAST_HOUR, Level::Hour, asking(question));
    let everyone = read(&every);

    let biggest = read(&every.clone().biggest());

    let count = |points: &Points, question: &Question| {
        let ranked = points.ranked(question, faults()).unwrap();
        ranked.ranked().len()
    };
    let crowd = usize_from_u32(CROWD) * 100;
    assert!(count(&everyone, &every) > crowd);
    assert!(count(&biggest, &every.biggest()) < 20);
    assert!(row_owners_bytes(&biggest.owners) * 20 < row_owners_bytes(&everyone.owners));
}

#[test]
fn seconds_withheld_from_many_at_once_are_not_added_up() {
    // Goal: a busy Mac gives no reading of many short processes in one second, and those seconds
    // overlap, so counting the processes as one never takes more time from them than passed.
    // Method: rank the recording of thousands of such processes, once of everyone and once of the
    // biggest, and compare what they read together.
    let scratch = Scratch::new("rows-withheld");
    let (path, _process) = sealed_crowded(&scratch);
    let every = Question::new(By::Process, &[faults()]);
    let whole = |question: &Question, level| -> i64 {
        let sums = sums(&path, (level, LAST_HOUR), question);
        sums.values().sum()
    };

    for level in [Level::TenSeconds, Level::Minute, Level::Hour] {
        assert_eq!(whole(&every.clone().biggest(), level), whole(&every, level));
    }
}
