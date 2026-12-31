use std::sync::Arc;

use super::{
    FileOwners, Observed, Owners, Question, Ranking, SECOND_NS, owners_asked, seconds_owners_read,
};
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
    // count limit. Only the last reading should cost more, give or take the few bytes that the
    // summaries of other sums take.
    let small = owner_seconds_round_trip(2_047, 2);
    let varied = owner_seconds_round_trip(2_048, 257);

    assert!(varied.abs_diff(small) <= size_of::<Observed>());
}

#[test]
fn a_minute_of_apps_that_run_through_it_takes_little_beside_its_readings() {
    // Goal: a quarter hour of every App under each measure stays small. Each App's summary over the
    // minute took 112 bytes and the tick of each reading one, more than the readings of Apps that
    // mostly rest. Method: keep a minute of 512 Apps that all rest through it, and count the bytes
    // of each App.
    let apps = 512;
    let mut tables = OpenTables::new();
    for tick in 0..60 {
        tables.ticks.push(Tick {
            tick,
            wall_ns: tick * SECOND_NS,
            continuous_ns: tick * SECOND_NS,
            awake_ns: tick * SECOND_NS,
            elapsed_ns: Some(SECOND_NS),
            sources: 0,
        });
    }
    let keys = (0..apps).map(|app| (KeyKind::Bundle, format!("{app:03}").into_bytes()));
    let sums = (0..apps).flat_map(|app| (0..60).map(move |tick| (app, tick, 0)));
    let question = Arc::new(Question::new(crate::read::By::App, &[1]));
    let ranking = Ranking {
        question: &question,
        measure: 1,
    };

    let file = FileOwners::told(ranking, keys.collect(), &tables, sums).unwrap();

    let bytes = file.kept_bytes() / 512;
    assert!(bytes <= 112, "kept {bytes} bytes of each App");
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
fn an_owner_without_a_reading_in_the_seconds_asked_is_let_go() {
    // Goal: a second of a minute that ran fifty thousand processes keeps the names of those that
    // ran in it alone. Method: leave the owners before and between those with readings none.
    let mut keys: Vec<_> = (0..5_u8).map(|key| (KeyKind::Process, vec![key])).collect();
    let mut readings: Vec<_> = [(1, 7), (3, 7), (3, 8)]
        .map(|(owner, tick)| (owner, tick, Observed::default()))
        .into();

    seconds_owners_read(&mut keys, &mut readings);

    let keys: Vec<Vec<u8>> = keys.into_iter().map(|(_, key)| key).collect();
    assert_eq!(keys, [[1], [3]]);
    let places: Vec<_> = readings
        .iter()
        .map(|&(owner, tick, _)| (owner, tick))
        .collect();
    assert_eq!(places, [(0, 7), (1, 7), (1, 8)]);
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
