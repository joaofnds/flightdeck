use std::sync::Arc;

use super::{FileOwners, Observed, Owners, Question, Ranking, SECOND_NS, owners_asked};
use crate::ReadError;
use crate::allocator_count::bytes_kept_by;
use crate::apps::KeyKind;
use crate::open_file::OpenTables;
use crate::second::Tick;
use crate::summary::AppSecond;

#[test]
fn repeated_member_counts_keep_two_thousand_owner_readings_within_48_kib() {
    // At 2,048 readings all 256 sets of counts fit. Include the summaries,
    // keys and tick indexes in the limit and read the rows back for an append.
    let bytes = owner_seconds_round_trip(2_048, 256);

    assert!(bytes <= 48 * 1024, "kept {bytes} bytes");
}

#[test]
fn a_257th_set_of_counts_preserves_every_reading_without_an_extra_table() {
    // Both files keep full readings, below the size threshold and above the
    // count limit. Only the last reading and its tick index should cost more.
    let small = owner_seconds_round_trip(2_047, 2);
    let varied = owner_seconds_round_trip(2_048, 257);

    assert_eq!(varied, small + size_of::<Observed>() + size_of::<u8>());
}

fn owner_seconds_round_trip(count: u32, distinct: u32) -> usize {
    let mut tables = OpenTables::new();
    for tick in 1..=32 {
        tables.ticks.push(Tick {
            tick,
            wall_ns: tick * SECOND_NS,
            continuous_ns: tick * SECOND_NS,
            awake_ns: tick * SECOND_NS,
            elapsed_ns: Some(SECOND_NS),
            sources: 0,
        });
    }
    let keys: Vec<_> = (0..64)
        .map(|owner| (KeyKind::Executable, format!("tool-{owner:02}").into_bytes()))
        .collect();
    let mut readings = Vec::new();
    for index in 0..count {
        // Vary all four counts independently, even at the same sum.
        let pattern = index % distinct;
        let observed = Observed {
            second: AppSecond {
                known_sum: i64::from(index % 117) << 32,
                known: (pattern >> 6) + 1,
                unknown: ((pattern >> 4) & 3) + 6,
            },
            refused: (pattern >> 2) & 3,
            dropped: pattern & 3,
        };
        readings.push((index / 32, index % 32, observed));
    }

    let question = Arc::new(Question::new(crate::read::By::App, &[1]));
    let mut file = None;
    let bytes = bytes_kept_by(|| {
        file = Some(
            FileOwners::seconds(
                Ranking {
                    question: &question,
                    measure: 1,
                },
                keys.clone(),
                &tables,
                readings.clone(),
                (0, 0),
            )
            .unwrap(),
        );
    });
    let file = file.unwrap();
    let mut restored = Vec::new();
    file.rows_before_append(&keys, &mut restored).unwrap();

    assert_eq!(restored, readings);
    assert_eq!(
        file.kept_bytes(),
        usize::try_from(bytes).unwrap() + size_of::<FileOwners>()
    );
    file.kept_bytes()
}

#[test]
fn the_ungrouped_app_s_one_process_group_takes_the_ungrouped_key() {
    // Goal: a read asks the ungrouped App's one process group under the ungrouped key, which names
    // no executable. Method: ask for the process groups of the ungrouped App of a file whose group
    // table gives it one, as every file the recording writes does.
    let ungrouped = (KeyKind::Ungrouped, Vec::new());

    let asked = owners_asked(
        vec![ungrouped.clone()],
        Owners::GroupsOf(&ungrouped),
        |_| Ok(vec![(0, Vec::new())]),
    );

    assert_eq!(asked.map(|asked| asked.keys), Ok(vec![ungrouped]));
}

#[test]
fn a_file_that_gives_the_ungrouped_app_two_process_groups_is_refused() {
    // Goal: a read refuses a file that gives the ungrouped App more than its one process group,
    // which only a hand or a fault writes, since each group would take the one ungrouped key and
    // a chart would draw one of them and count the others in its Other line. Method: ask for the
    // process groups of the ungrouped App of a file whose group table gives it two.
    let ungrouped = (KeyKind::Ungrouped, Vec::new());

    let asked = owners_asked(
        vec![ungrouped.clone()],
        Owners::GroupsOf(&ungrouped),
        |_| Ok(vec![(0, Vec::new()), (0, b"helper".to_vec())]),
    );

    assert_eq!(asked.err(), Some(ReadError::Refused));
}
