use std::sync::Arc;

use super::{Lacking, Unread};
use crate::level::Level;
use crate::names::FileName;
use crate::read::question::Asked;
use crate::read::summaries::{Coverage, Spans, SummarizedFile};

/// The threads of the read each test is of.
const THREADS: usize = 12;

fn minute(wall_minute: u64) -> Unread {
    Unread::Whole(vec![FileName::Minute {
        wall_minute,
        run: [0; 16],
        part: 0,
        stamp: wall_minute,
    }])
}

fn hour(wall_hour: u64) -> Unread {
    Unread::Whole(vec![FileName::Hour {
        wall_hour,
        stamp: wall_hour,
    }])
}

/// An hour the last read kept, which lacks the rows of a few Apps.
fn hour_kept(wall_hour: u64) -> Unread {
    let asked = Asked {
        lines: &[],
        questions: &[],
    };
    let start = wall_hour * 3_600;
    let file = SummarizedFile {
        name: FileName::Hour {
            wall_hour,
            stamp: wall_hour,
        },
        level: Level::TenSeconds,
        spans: Spans::of(Level::TenSeconds, start..start + 3_600, asked),
        coverage: Coverage {
            inode: None,
            sources: Vec::new(),
            apart: Vec::new(),
            places: 0,
            complete: true,
        },
    };
    let lacking = Lacking {
        lines: false,
        questions: Vec::new(),
    };
    Unread::Joining(Arc::new(file), lacking)
}

fn threads_each(unread: &[Unread]) -> usize {
    let unread: Vec<&Unread> = unread.iter().collect();
    Unread::threads_each(&unread, THREADS)
}

#[test]
fn an_hour_beside_minutes_decodes_on_every_thread() {
    // Goal: a page of the past hour does not wait on the hour file it starts in, which holds far
    // more than a minute file. Method: share a read's threads over an hour and sixty minutes.
    let mut unread: Vec<Unread> = (0..60).map(minute).collect();
    unread.push(hour(0));

    assert_eq!(threads_each(&unread), THREADS);
}

#[test]
fn hours_and_days_share_the_threads_evenly() {
    // Goal: the files that take several threads start no more of them than the read may use.
    // Method: share a read's threads over an hour and a day, beside a minute.
    let day = Unread::Whole(vec![FileName::Day {
        wall_day: 0,
        stamp: 0,
    }]);

    assert_eq!(threads_each(&[hour(24), day, minute(1_500)]), THREADS / 2);
}

#[test]
fn an_hour_read_for_the_rows_it_lacks_takes_its_share() {
    // Goal: an hour that a few Apps join decodes as fast as one read whole. Method: share a read's
    // threads over a kept hour and one to read whole.
    assert_eq!(threads_each(&[hour_kept(0), hour(1)]), THREADS / 2);
}

#[test]
fn an_hour_decodes_on_its_own_thread_where_the_read_has_more_hours_than_threads() {
    // Goal: a read of many hours still decodes each. Method: share a read's threads over one hour
    // more than it has threads.
    let unread: Vec<Unread> = (0..=12).map(hour).collect();

    assert_eq!(threads_each(&unread), 1);
}

#[test]
fn a_read_with_nothing_unread_shares_its_threads_with_no_file() {
    // Goal: a read whose files the last one all kept divides by no count of zero. Method: share a
    // read's threads over nothing.
    assert_eq!(threads_each(&[]), THREADS);
}
