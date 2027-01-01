//! The time each process spent on the Mac's fastest cores and on the slower ones, and the minute
//! files Flightdeck 0.8.18 and 0.8.19 sealed, which hold none of it.
use super::super::ids;
use super::super::ids::Column;
use super::{DecodedFile, MinuteFile, OpenFileReader, member_second, open_minute, sealed};
use crate::minute::{MINUTE_MAGIC, Observed, RowKind};
use crate::second::{
    Absence, COALITION_CPU_NS, COALITION_FASTEST_NS, COALITION_FOOTPRINT_BYTES, COALITION_READINGS,
    FASTEST_NS, NETWORK_RECEIVED_BYTES, NETWORK_SENT_BYTES, PROCESS_READINGS, SYSTEM_NS, USER_NS,
    Usage,
};
use crate::summary::{MEASURES, MEASURES_LATER, measure_named};
use crate::test_files::{EVERY_ITEM_OPEN, columns_of, columns_written};

/// `minute`, sealed now, as Flightdeck 0.8.19 sealed it but for the instructions its rows held.
fn sealed_before(minute: &[u8]) -> Vec<u8> {
    let mut columns = columns_of(minute, MINUTE_MAGIC);
    let kept = columns.0.len();
    columns.0.retain(|column| {
        !matches!(
            ids::column_of(column.id),
            Some(
                Column::GroupSums(MEASURES_LATER..)
                    | Column::RowValues(
                        RowKind::Process,
                        FASTEST_NS | NETWORK_RECEIVED_BYTES | NETWORK_SENT_BYTES
                    )
                    | Column::RowValues(
                        RowKind::Coalition,
                        COALITION_FASTEST_NS | COALITION_FOOTPRINT_BYTES
                    )
            )
        )
    });
    assert_eq!(columns.0.len(), kept - 10);
    columns_written(&columns, MINUTE_MAGIC).unwrap()
}

/// What each process group of the minute file `bytes` read in each second under `measure`.
fn groups_observed(bytes: &[u8], measure: usize) -> Vec<(usize, usize, Observed)> {
    let mut minute = MinuteFile::read(bytes).unwrap();
    let apps = minute.apps(bytes).unwrap().len();
    let groups = minute.groups(bytes, apps).unwrap().len();
    let mut seconds = Vec::new();
    minute
        .group_seconds_each(bytes, (measure, groups), 0..groups, |group, second, one| {
            seconds.push((group, second, *one));
            Ok(())
        })
        .unwrap();
    seconds
}

fn whole(bytes: &[u8]) -> DecodedFile {
    let mut file = DecodedFile::new();
    MinuteFile::read(bytes)
        .unwrap()
        .decode_whole(bytes, &mut file)
        .unwrap();
    file
}

#[test]
fn a_minute_of_an_older_version_says_nobody_read_the_time_on_the_fastest_cores() {
    // Goal: an update draws a gap for the time before it, never an App that used no super core.
    // Method: seal a minute, take out what 0.8.19 did not keep, and compare what each group read
    // of the two later measures with who ran in it, which its CPU time says.
    let minute = sealed_before(&sealed(&open_minute(60, 25)));
    let mut unread = groups_observed(&minute, 0);
    for (_, _, one) in &mut unread {
        one.second.unknown += one.second.known;
        (one.second.known, one.second.known_sum) = (0, 0);
    }
    assert!(!unread.is_empty());

    for measure in MEASURES_LATER..MEASURES.len() {
        assert_eq!(groups_observed(&minute, measure), unread);
    }
}

#[test]
fn a_minute_of_an_older_version_keeps_every_other_reading() {
    // Goal: an update loses nothing of the recording it finds.
    // Method: read a minute whole as it is sealed now and as 0.8.19 sealed it, and compare each
    // row, those of the first without their time on the fastest cores, their network and their
    // coalitions' memory.
    let now = sealed(&open_minute(60, 25));
    let before = whole(&sealed_before(&now));
    let mut now = whole(&now);
    for row in &mut now.process_rows {
        let cpu = [USER_NS, SYSTEM_NS].map(|reading| row.usage.absences[reading]);
        row.usage.withhold(FASTEST_NS, Absence::of_part(cpu));
        for reading in [NETWORK_RECEIVED_BYTES, NETWORK_SENT_BYTES] {
            row.usage.withhold(reading, Absence::NoBaseline);
        }
    }
    for row in &mut now.coalition_rows {
        let cpu = [row.usage.absences[COALITION_CPU_NS]];
        row.usage
            .withhold(COALITION_FASTEST_NS, Absence::of_part(cpu));
        (row.usage).withhold(COALITION_FOOTPRINT_BYTES, Absence::NoBaseline);
    }

    assert!(!before.process_rows.is_empty());
    assert!(!before.coalition_rows.is_empty());
    assert!(before.process_rows.iter().eq(now.process_rows.iter()));
    assert!(before.coalition_rows.iter().eq(now.coalition_rows.iter()));
}

#[test]
fn an_open_file_of_an_older_version_holds_no_time_on_the_fastest_cores() {
    // Goal: the minute an update finds half written is kept, and the instructions its rows hold in
    // the place of the time are never read as nanoseconds.
    // Method: read an open file of that version and check what each row withholds and why.
    let mut file = DecodedFile::new();
    let read = OpenFileReader::new().read(EVERY_ITEM_OPEN, &mut file);

    assert!(!read.stopped_early);
    assert!(!file.process_rows.is_empty());
    for row in &file.process_rows {
        let cpu = [USER_NS, SYSTEM_NS].map(|reading| row.usage.absences[reading]);
        assert!(!row.usage.has(FASTEST_NS));
        assert_eq!(row.usage.values[FASTEST_NS], 0);
        assert_eq!(row.usage.absences[FASTEST_NS], Some(Absence::of_part(cpu)));
    }
    assert!(!file.coalition_rows.is_empty());
    for row in &file.coalition_rows {
        let cpu = [row.usage.absences[COALITION_CPU_NS]];
        assert_eq!(
            row.usage.absences[COALITION_FASTEST_NS],
            Some(Absence::of_part(cpu))
        );
    }
}

#[test]
fn a_reading_s_part_is_missing_for_the_gravest_reason_its_whole_is() {
    // Goal: an App counts a process macOS refused as refused under every measure of its CPU time.
    // Method: give each pair of absences of the two readings of CPU time.
    use Absence::{Gone, NoBaseline, Overflow, Refused};
    let of = |user, system| Absence::of_part([user, system]);

    assert_eq!(of(None, None), NoBaseline);
    assert_eq!(of(Some(Gone), None), Gone);
    assert_eq!(of(Some(Gone), Some(Refused)), Refused);
    assert_eq!(of(Some(Overflow), Some(Refused)), Overflow);
}

/// What a second of one process that read `user`, `system` and `fastest` nanoseconds of CPU time
/// comes to under `slower_ns`.
fn slower(user: i64, system: i64, fastest: i64) -> i64 {
    let mut values = [0; PROCESS_READINGS];
    (values[USER_NS], values[SYSTEM_NS]) = (user, system);
    values[FASTEST_NS] = fastest;
    let measure = MEASURES[measure_named("slower_ns").unwrap()];
    member_second(&Usage::read(values), measure).known_sum
}

#[test]
fn the_time_on_the_slower_cores_is_what_the_fastest_leave() {
    // Goal: the two kinds of cores add up to all of a process's CPU time.
    // Method: take the time on the fastest cores from both kinds of CPU time.
    assert_eq!(slower(500_000, 300_000, 200_000), 600_000);
    assert_eq!(slower(500_000, 300_000, 800_000), 0);
}

#[test]
fn a_step_more_on_the_fastest_cores_than_in_all_leaves_nothing_on_the_slower() {
    // Goal: rounding each reading to its own step never makes a process give time back.
    // Method: read a step more on the fastest cores than the two kinds of CPU time come to.
    assert_eq!(slower(500_000, 300_000, 900_000), 0);
}

#[test]
fn a_coalition_s_time_on_the_slower_cores_leaves_out_the_fastest_too() {
    // Goal: an App whose processes macOS refuses reads as one it gives does.
    // Method: add a coalition's second under each of the two measures.
    let mut values = [0; COALITION_READINGS];
    (values[COALITION_CPU_NS], values[COALITION_FASTEST_NS]) = (900_000, 200_000);
    let read = |name| {
        let mut second = crate::summary::AppSecond::default();
        let measure = MEASURES[measure_named(name).unwrap()];
        crate::minute::coalition_add(&mut second, &Usage::read(values), &measure).unwrap();
        second.known_sum
    };

    assert_eq!([read("fastest_ns"), read("slower_ns")], [200_000, 700_000]);
}
