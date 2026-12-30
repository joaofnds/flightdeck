use crate::read::Evidence;
use crate::summary::{AppSummary, Name, Named, Reading};

const PEAK: Named = Named {
    name: Name {
        offset: 3_599,
        run: 3,
        part: u32::MAX,
        tick: u64::MAX,
    },
    reading: Reading {
        value: 1_000_000_000,
        elapsed: 1_u64 << 32,
    },
};

#[test]
fn loss_counts_and_their_points_survive_a_whole_and_a_partial_read() {
    // Alternate complete and incomplete points. Read again without the first
    // point so a skipped row must still consume exactly its own counts, and then
    // without the last one too.
    let clean = AppSummary {
        sum: PEAK.reading.value,
        high: Some(PEAK),
        evidence: Evidence {
            measured: 1,
            ..Evidence::default()
        },
        ..AppSummary::default()
    };
    let mixed = AppSummary {
        evidence: Evidence {
            measured: 0,
            missing: 1,
            refused: 1_000,
            dropped: 2,
        },
        ..AppSummary::default()
    };
    let mut bytes = Vec::new();
    let expected = [(0, clean), (2, mixed), (5, clean)];
    for (point, summary) in expected {
        super::write(&mut bytes, point, &summary).unwrap();
    }
    let rows = super::Rows(bytes.into_boxed_slice());

    for (taken, remaining) in [
        (0..6, &expected[..]),
        (1..6, &expected[1..]),
        (1..5, &expected[1..2]),
    ] {
        let mut actual = Vec::new();
        rows.read(0..rows.kept_bytes(), taken, |point, value| {
            actual.push((point, *value));
            Ok(())
        })
        .unwrap();
        assert_eq!(actual, remaining);
    }
}

#[test]
fn consecutive_minutes_keep_their_own_apps_and_missing_rows() {
    // Two entries, one reading. Change the key alone, then the entry that has
    // the reading. Neither change may attach the reading to the previous App.
    use super::super::{FileOwners, Question, RankedOwners, Ranking};
    use crate::apps::KeyKind;
    use crate::minute::SpanTotals;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    let totals = SpanTotals {
        seconds: 1,
        elapsed_ns: 1_000_000_000,
    };
    let reading = AppSummary {
        sum: PEAK.reading.value,
        high: Some(PEAK),
        evidence: Evidence {
            measured: 1,
            ..Evidence::default()
        },
        ..AppSummary::default()
    };
    let question = Arc::new(Question::new(crate::read::By::App, &[1]));
    let ranking = Ranking {
        question: &question,
        measure: 1,
    };
    let mut previous = None;
    for (first, index, expected) in [("A", 0, "A"), ("B", 0, "B"), ("B", 1, "C")] {
        let keys = [first, "C"].map(|name| (KeyKind::Executable, name.as_bytes().to_vec()));
        let owners = FileOwners::spans(
            ranking,
            keys.into(),
            BTreeMap::from([(0, totals)]),
            vec![(index, 0, reading)],
        )
        .unwrap();
        let mut kept = None;
        let bytes = crate::allocator_count::bytes_kept_by(|| {
            kept = owners.packed(Some(0), previous.as_deref()).unwrap();
        });
        let minute = kept.unwrap();
        assert_eq!(
            minute.kept_after(previous.as_deref()),
            usize::try_from(bytes).unwrap() + size_of::<FileOwners>()
        );

        let file = Arc::new(minute);
        let apps = RankedOwners::of(ranking, [&file], &(0..60)).unwrap();
        let [app] = apps.ranked() else {
            panic!("only one App has readings");
        };
        assert_eq!(app.key, expected.as_bytes());
        assert_eq!(apps.reading(app).evidence, reading.evidence);
        previous = Some(file);
    }
}

#[test]
fn a_file_shares_a_name_that_follows_one_only_it_holds() {
    // Goal: an App that starts costs its own name, and none of those that sort after it.
    // Method: look up three names in order in a file that lacks the second.
    use crate::apps::KeyKind;
    use std::sync::Arc;

    let key = |name: &str| Arc::new((KeyKind::Executable, name.as_bytes().to_vec()));
    let held = ["first", "third"].map(key);
    let mut names = super::SharedNames(&held);

    let found = ["first", "second", "third"].map(|name| names.find(&key(name)).cloned());

    assert!(Arc::ptr_eq(found[0].as_ref().unwrap(), &held[0]));
    assert!(found[1].is_none());
    assert!(Arc::ptr_eq(found[2].as_ref().unwrap(), &held[1]));
}
