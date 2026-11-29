use super::super::sealed::fixture::{range, rewrite};
use super::*;
use crate::live::identity_fixture::Fixture;
use crate::live_app_response::{Metric, Sample};
use persistence::TableManifest;
use persistence::app_tables::{RANKS_VERSION, kind_code, metric_code};
use persistence::schema::APP_PARTS;
use persistence::worker::{Derivation, Derive};
use polars::prelude::Column;

#[test]
fn a_window_keeps_the_ranks_the_replay_of_its_minute_gives() {
    // Goal: the ranks a window keeps from its seal are those the replay of its minute gives.
    // Method: seal three observations with their ranks, and compare the ranks the window keeps
    // with those a replay of its minute gives.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(1000);
    fixture.publish_with_system_rows(1001);
    fixture.publish_with_system_rows(1002);
    fixture.seal_derived(&[], &persistence::sealed_apps::SealedApps::default());
    let session = Session::open(&fixture.root).unwrap();

    let kept = kept_ranks(&session, 1002);

    assert_eq!(kept.len(), 3);
    assert_eq!(kept, replayed_ranks(&session, &kept[2]));
}

#[test]
fn a_partly_expired_minute_keeps_no_ranks_and_its_replay_gives_the_readings_still_covered() {
    // Goal: the ranks a window keeps cover its whole minute, so one with an expired reading is read
    // from its readings, and those give the ranks of the readings the period covers and no others.
    // Method: seal three observations with their ranks, place the cutoff on the second, and read
    // both what the window keeps and what a replay gives.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(1000);
    fixture.publish_with_system_rows(1001);
    fixture.publish_with_system_rows(1002);
    fixture.seal_derived(&[], &persistence::sealed_apps::SealedApps::default());
    let session = Session::open(&fixture.root).unwrap();
    let whole = kept_ranks(&session, 1002);
    crate::session::retention_tests::expire_before(&fixture.root, 1_000_000_000);

    let session = Session::open(&fixture.root).unwrap();
    let kept = kept_ranks(&session, 1002);
    let replayed = replayed_ranks(&session, &whole[2]);

    assert_eq!(whole.len(), 3);
    assert_eq!(kept, []);
    assert_eq!(replayed, whole[1..]);
}

#[test]
fn a_window_keeps_the_rates_its_first_observation_takes_from_the_minute_before() {
    // Goal: the first observation of a window ranks by the rates it takes from the last
    // observation of the sealed minute before it, as the replay ranks it.
    // Method: seal run ticks 59 and 60 in two minutes through one derivation, and compare the
    // CPU ranks of tick 60, which need a rate, with those a replay of both minutes gives.
    let mut fixture = Fixture::new();
    fixture.start_at_run_tick(59);
    fixture.publish_with_system_rows(1059);
    fixture.publish_with_system_rows(1060);
    let derivation = persistence::sealed_apps::SealedApps::default();
    fixture.seal_minute_derived(0, &derivation);
    fixture.seal_minute_derived(1, &derivation);
    let session = Session::open(&fixture.root).unwrap();

    let kept = kept_ranks(&session, 1060);

    assert_eq!(kept.len(), 2);
    assert_eq!(kept[1].metrics[0].metric, Metric::Cpu);
    assert!(!kept[1].metrics[0].entries.is_empty());
    assert_eq!(kept, replayed_ranks(&session, &kept[1]));
}

#[test]
fn a_window_derived_after_a_restart_keeps_the_ranks_a_replay_gives() {
    // Goal: restarting only the persister changes no saved ranking at the boundary between minutes.
    // Method: seal run ticks 59 and 60 in two minutes, each through a derivation of its own, and
    // compare tick 60's ranks with those a replay of both minutes gives.
    let mut fixture = Fixture::new();
    fixture.start_at_run_tick(59);
    fixture.publish_with_system_rows(1059);
    fixture.publish_with_system_rows(1060);
    fixture.seal_minute_derived(0, &persistence::sealed_apps::SealedApps::default());
    fixture.seal_minute_derived(1, &persistence::sealed_apps::SealedApps::default());
    let session = Session::open(&fixture.root).unwrap();

    let kept = kept_ranks(&session, 1060);

    assert_eq!(kept.len(), 2);
    assert_eq!(kept[1].metrics[0].metric, Metric::Cpu);
    assert!(!kept[1].metrics[0].entries.is_empty());
    assert_eq!(kept, replayed_ranks(&session, &kept[1]));
}

#[test]
fn a_restart_saves_the_ranks_a_persister_that_stayed_up_saves() {
    // Goal: given the same readings, restarting the persister changes no ranking at the boundary.
    // Method: save one input twice, through one derivation and through one for each minute, and
    // compare the rankings of every tick.
    let saved_through = |derive: &dyn Derive| {
        let mut fixture = Fixture::new();
        fixture.start_at_run_tick(58);
        fixture.publish_with_system_rows(1058);
        fixture.publish_with_system_rows(1059);
        fixture.publish_with_system_rows(1060);
        fixture.seal_minute_derived(0, derive);
        fixture.seal_minute_derived(1, derive);
        let session = Session::open(&fixture.root).unwrap();
        let kept = kept_ranks(&session, 1060);
        kept.into_iter()
            .map(|ranks| ranks.metrics)
            .collect::<Vec<_>>()
    };

    let stayed = saved_through(&persistence::sealed_apps::SealedApps::default());
    let restarted = saved_through(&persistence::canonical::ready_fixture::Restarted);

    assert_eq!(stayed.len(), 3);
    assert!(!stayed[2][0].entries.is_empty());
    assert_eq!(restarted, stayed);
}

#[test]
fn a_window_whose_parts_fail_to_write_keeps_its_ranks() {
    // Goal: a window whose App parts the persister fails to write keeps its ranks, and seals
    // without the parts' table or its file, so the replay gives its parts.
    // Method: seal three observations through a derivation that first puts a file where the
    // parts go, and read the ranks, the tables and the files the window keeps.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(1000);
    fixture.publish_with_system_rows(1001);
    fixture.publish_with_system_rows(1002);
    fixture.seal_derived(&[], &Occupied);
    let session = Session::open(&fixture.root).unwrap();

    let kept = kept_ranks(&session, 1002);

    assert_eq!(kept.len(), 3);
    assert_eq!(kept, replayed_ranks(&session, &kept[2]));
    let window = &session.windows[0];
    let tables: Vec<_> = window.tables.iter().map(|table| table.name).collect();
    assert!(tables.contains(&APP_RANKS));
    assert!(!tables.contains(&APP_PARTS));
    let data = session.root.join(&window.data_directory);
    assert!(!data.join(format!("{APP_PARTS}.parquet")).exists());
}

#[test]
fn a_window_sealed_without_ranks_keeps_none() {
    // Goal: a window sealed before the persister derived ranks leaves its observations to the
    // replay.
    // Method: seal two observations without their ranks and read the ranks their window keeps.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(1000);
    fixture.publish_with_system_rows(1001);
    fixture.seal();
    let session = Session::open(&fixture.root).unwrap();

    let kept = kept_ranks(&session, 1001);

    assert!(kept.is_empty());
}

#[test]
fn a_window_keeps_no_ranks_from_a_table_of_another_version() {
    // Goal: a build reads no ranks from a table a later build wrote in columns it may not know,
    // and leaves the window's observations to the replay.
    // Method: rewrite a sealed window's ranks with the next version, keeping its rows, and read
    // the ranks the window keeps.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(1000);
    fixture.publish_with_system_rows(1001);
    fixture.seal_derived(&[], &persistence::sealed_apps::SealedApps::default());
    let mut session = Session::open(&fixture.root).unwrap();
    rewrite(&mut session, APP_RANKS, |frame| {
        let version = vec![RANKS_VERSION + 1; frame.height()];
        frame
            .replace("version", Column::new("version".into(), version))
            .unwrap();
    });

    let kept = kept_ranks(&session, 1001);

    assert!(kept.is_empty());
}

#[test]
fn a_window_keeps_no_ranks_from_a_table_of_the_version_that_ranked_no_gpu_time() {
    // Goal: a build reads no ranks from a table of version 1, which ranked no GPU time, and
    // leaves the window's observations to the replay, which ranks it.
    // Method: rewrite a sealed window's ranks to version 1 without their GPU rows, and read the
    // ranks the window keeps.
    const { assert!(RANKS_VERSION > 1) };
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(1000);
    fixture.publish_with_system_rows(1001);
    fixture.seal_derived(&[], &persistence::sealed_apps::SealedApps::default());
    let mut session = Session::open(&fixture.root).unwrap();
    rewrite(&mut session, APP_RANKS, |frame| {
        let gpu = metric_code(model::ranks::Metric::Gpu);
        let ranked = polars::prelude::ChunkCompareEq::not_equal(
            frame.column("metric").unwrap().u8().unwrap(),
            gpu,
        );
        *frame = frame.filter(&ranked).unwrap();
        let version = vec![1_u8; frame.height()];
        frame
            .replace("version", Column::new("version".into(), version))
            .unwrap();
    });

    let kept = kept_ranks(&session, 1001);

    assert!(kept.is_empty());
}

#[test]
fn a_window_whose_ranks_lack_a_row_its_seal_counted_is_refused() {
    // Goal: ranks that lost a row since the window sealed are an error, not a shorter ranking.
    // Method: rewrite a sealed window's ranks without their last row, and read them.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(1000);
    fixture.publish_with_system_rows(1001);
    fixture.seal_derived(&[], &persistence::sealed_apps::SealedApps::default());
    let mut session = Session::open(&fixture.root).unwrap();
    rewrite(&mut session, APP_RANKS, |frame| {
        *frame = frame.head(Some(frame.height() - 1));
    });

    let result = session.visit_sealed_ranks(range(1001), |_ranks| Ok(()));

    assert!(matches!(result, Err(Error::Bound("sealed ranks rows"))));
}

#[test]
fn a_window_whose_ranks_skip_a_position_is_refused() {
    // Goal: a ranking with a gap in its positions is an error, not a ranking that misplaces
    // its Apps.
    // Method: rewrite a sealed window's ranks with the first ranked App moved to the next
    // position, and read them.
    let mut fixture = Fixture::new();
    fixture.publish_with_system_rows(1000);
    fixture.publish_with_system_rows(1001);
    fixture.seal_derived(&[], &persistence::sealed_apps::SealedApps::default());
    let mut session = Session::open(&fixture.root).unwrap();
    rewrite(&mut session, APP_RANKS, |frame| {
        let positions: Vec<Option<u8>> = (0..frame.height())
            .map(|index| {
                let position: Option<u8> = Row::new(frame, index).unwrap().get(13).unwrap();
                position.map(|value| value + 1)
            })
            .collect();
        frame
            .replace("position", Column::new("position".into(), positions))
            .unwrap();
    });

    let result = session.visit_sealed_ranks(range(1001), |_ranks| Ok(()));

    assert!(matches!(result, Err(Error::Bound("sealed ranks position"))));
}

/// Derives a window's Apps as the persister does, after putting a file where their parts go, so
/// writing the parts fails.
struct Occupied;

impl Derive for Occupied {
    fn derive(&self, derivation: &Derivation<'_>) -> Result<Vec<TableManifest>> {
        std::io::Write::write_all(
            &mut derivation
                .pending
                .create_file(&format!("{APP_PARTS}.parquet"))
                .unwrap(),
            b"occupied",
        )
        .unwrap();

        persistence::sealed_apps::SealedApps::default().derive(derivation)
    }
}

/// The ranks the windows of second `second`'s context keep, in publication order.
fn kept_ranks(session: &Session, second: u64) -> Vec<Ranks> {
    let mut kept = Vec::new();
    session
        .visit_sealed_ranks(range(second), |ranks| {
            kept.push(ranks);
            Ok(())
        })
        .unwrap();
    kept.sort_by_key(|ranks| ranks.selected.stamp.publication);

    kept
}

/// The ranks a replay of the saved minutes of `selected`'s context gives, in publication order.
fn replayed_ranks(session: &Session, selected: &Ranks) -> Vec<Ranks> {
    let mut replayed = Vec::new();
    session
        .visit_app_attribution(
            &crate::live_app_response::Selected::ending_at(selected.selected).unwrap(),
            |_observation| Ok(false),
            |frame, previous, _windows| {
                let mut sample = None;
                Sample::capture(frame, previous, &mut sample)?;
                replayed.push(sample.unwrap().ranks()?);
                Ok(())
            },
            |_pin| Ok(()),
        )
        .unwrap();

    replayed
}

#[test]
fn every_code_a_rank_is_written_with_reads_back_as_what_it_was_written_from() {
    // Goal: no kind or ranking the persister writes reads back as another.
    // Method: read back the code the persistence crate writes for each kind and each ranking.
    let bundle = kind_of(kind_code(model::programs::AppKey::Bundle(b"")));
    let executable = kind_of(kind_code(model::programs::AppKey::Executable(b"")));
    assert_eq!(bundle.unwrap(), crate::live_app_response::KeyKind::Bundle);
    assert_eq!(
        executable.unwrap(),
        crate::live_app_response::KeyKind::Executable
    );
    for (written, read) in model::ranks::METRICS.into_iter().zip(METRICS) {
        let code = usize::from(metric_code(written));
        assert_eq!(format!("{:?}", METRICS[code]), format!("{written:?}"));
        assert_eq!(METRICS[code], read);
    }
}
