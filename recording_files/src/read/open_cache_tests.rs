use std::sync::Arc;

use super::Grouped;
use crate::apps::KeyKind;
use crate::open_file::OpenTables;
use crate::read::By;
use crate::read::apps::FileOwners;
use crate::read::question::{Question, Ranking};
use crate::second::Tick;

const MEASURES: [usize; 3] = [0, 1, 2];

fn ranking(question: &Arc<Question>, measure: usize) -> Ranking<'_> {
    Ranking { question, measure }
}

/// The owners of a file of `ticks` ticks that ranks `apps` Apps, none of which read anything.
fn grouped(ranking: Ranking<'_>, ticks: u64, apps: u8) -> Arc<FileOwners> {
    let mut tables = OpenTables::new();
    tables.ticks.extend((0..ticks).map(|tick| Tick {
        tick,
        wall_ns: 0,
        continuous_ns: 0,
        awake_ns: 0,
        elapsed_ns: None,
        sources: 0,
    }));
    let keys = (0..apps)
        .map(|app| (KeyKind::Executable, vec![app]))
        .collect();
    let owners = FileOwners::told(ranking, keys, &tables, std::iter::empty());
    Arc::new(owners.unwrap())
}

#[test]
fn the_owners_used_longest_ago_make_room_for_those_a_page_reads_now() {
    // Goal: turning through every page within a minute keeps no more of it than a read may.
    // Method: keep three measures, the first of which names many Apps, use the second again, then
    // leave room for the two used last.
    const TICKS: usize = 0;
    let question = Arc::new(Question::new(By::App, &MEASURES));
    let mut kept = Grouped::default();
    for (measure, apps) in MEASURES.into_iter().zip([200, 0, 0]) {
        kept.keep(grouped(ranking(&question, measure), 0, apps));
    }
    let used = kept.take(ranking(&question, 1), TICKS).unwrap();
    let room = 2 * used.kept_bytes();
    kept.keep(used);

    kept.trim(room);

    let left = MEASURES.map(|measure| kept.take(ranking(&question, measure), TICKS).is_some());
    assert_eq!(left, [false, true, true]);
}

#[test]
fn a_file_that_reads_shorter_than_it_did_is_grouped_anew() {
    // Goal: seconds a damaged file no longer gives are drawn for no App.
    // Method: keep the owners of three ticks, and ask for those of a file of two.
    let question = Arc::new(Question::new(By::App, &MEASURES));
    let mut kept = Grouped::default();
    kept.keep(grouped(ranking(&question, 0), 3, 0));

    let owners = kept.take(ranking(&question, 0), 2);

    assert!(owners.is_none());
}
