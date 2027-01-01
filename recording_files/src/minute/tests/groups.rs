//! What the process groups of a minute read in each second under one measure, which a chart by
//! App or by process draws.
use super::super::ids;
use super::{
    MinuteEncoder, MinuteFile, open_minute, open_minute_of_many_apps, open_minute_with,
    open_minute_without_a_row, read_counted, sealed,
};
use crate::ReadError;
use crate::minute::{MINUTE_MAGIC, Observed};
use crate::second::{Absence, PROCESS_READINGS, RESIDENT_BYTES, USER_NS, Usage};
use crate::summary::{AppSecond, MEASURES};
use crate::test_files::{columns_of, columns_written};

/// The thread count, as an index into `MEASURES`.
const THREADS_MEASURE: usize = 9;

/// The seconds the process group `executable` of the App whose key ends with `app` holds under
/// measure `measure` in the minute file `bytes`, each its offset in the file's seconds and its
/// sum, read with the rows of that App's groups alone.
pub(super) fn group_seconds_of(
    bytes: &[u8],
    (app, executable): (&[u8], &[u8]),
    measure: usize,
) -> Vec<(usize, AppSecond)> {
    let mut minute = MinuteFile::read(bytes).unwrap();
    let apps = minute.apps(bytes).unwrap();
    let app = u32::try_from(apps.iter().position(|(_, key)| key.ends_with(app)).unwrap()).unwrap();
    let groups = minute.groups(bytes, apps.len()).unwrap();
    let rows = groups.partition_point(|&(owner, _)| owner < app)
        ..groups.partition_point(|&(owner, _)| owner <= app);
    let wanted = rows.start
        + groups[rows.clone()]
            .iter()
            .position(|(_, name)| name == executable)
            .unwrap();
    let mut seconds = Vec::new();
    minute
        .group_seconds_each(
            bytes,
            (measure, groups.len()),
            rows,
            |group, second, one| {
                if group == wanted {
                    seconds.push((second, one.second));
                }
                Ok(())
            },
        )
        .unwrap();

    seconds
}

#[test]
fn a_process_group_s_second_sums_its_members_under_a_measure_the_overview_does_not_draw() {
    // Goal: a page charts a process group's seconds under any measure from the group's
    // own seconds, so it reads one App's groups rather than every process row of the minute.
    // Method: seal a minute of 25 processes, of which processes 10 and 24 run Brave's tool-10,
    // each with 3 threads, and read that group's thread count over its App's groups alone.
    let bytes = sealed(&open_minute(60, 25));

    let seconds = group_seconds_of(&bytes, (b"Brave Browser.app", b"tool-10"), THREADS_MEASURE);

    let both = AppSecond {
        known_sum: 6,
        known: 2,
        unknown: 0,
    };
    assert_eq!(
        seconds,
        (0..60).map(|second| (second, both)).collect::<Vec<_>>()
    );
}

#[test]
fn a_group_s_second_sums_its_known_members_and_counts_withheld_ones_as_unknown() {
    // Goal: a chart of a group's, or its App's, newest sixteen minutes draws each second's sum of
    // the members whose change is known, and says a second is partial where a member's change is
    // withheld or across an exec.
    // Method: seal a minute of three tools, the third with its CPU withheld at second 5 and
    // across an exec at second 6, and read the third tool's group's seconds 4 to 7.
    let bytes = sealed(&open_minute(60, 3));

    let seconds = group_seconds_of(&bytes, (b"tool-2", b"tool-2"), 0);

    let known = |known_sum| AppSecond {
        known_sum,
        known: 1,
        unknown: 0,
    };
    let unknown = AppSecond {
        known_sum: 0,
        known: 0,
        unknown: 1,
    };
    assert_eq!(
        seconds[4..8],
        [
            (4, known(4 * 3_000_000)),
            (5, unknown),
            (6, unknown),
            (7, known(7 * 3_000_000)),
        ]
    );
    assert_eq!(seconds.len(), 60);
}

#[test]
fn a_group_s_second_sums_each_of_its_members() {
    // Goal: a group of several processes, such as Brave's helpers of one executable, draws one
    // line of their sum, and a member's withheld change leaves the others' sum, partial.
    // Method: seal a minute of 25 processes, of which 10 and 24 run Brave's tool-10, the last
    // with its CPU withheld at second 20, and read that group's CPU seconds 19 and 20.
    let open = open_minute_with(60, 25, |offset, second| {
        if offset == 20 {
            second.processes[24]
                .usage
                .withhold(USER_NS, Absence::Refused);
        }
    });
    let bytes = sealed(&open);

    let seconds = group_seconds_of(&bytes, (b"Brave Browser.app", b"tool-10"), 0);

    assert_eq!(
        seconds[19..21],
        [
            (
                19,
                AppSecond {
                    known_sum: 19 * (11 + 25) * 1_000_000,
                    known: 2,
                    unknown: 0,
                }
            ),
            (
                20,
                AppSecond {
                    known_sum: 20 * 11 * 1_000_000,
                    known: 1,
                    unknown: 1,
                }
            ),
        ]
    );
}

#[test]
fn a_group_without_a_member_in_a_second_has_no_value_there() {
    // Goal: a chart breaks a group's line at a second the group had no process in, rather than
    // draw a zero there.
    // Method: seal four seconds of three tools, the third absent from second 1, and read the
    // seconds its group holds.
    let bytes = sealed(&open_minute_without_a_row());

    let seconds = group_seconds_of(&bytes, (b"tool-2", b"tool-2"), 1);

    let held: Vec<usize> = seconds.iter().map(|&(second, _)| second).collect();
    assert_eq!(held, [0, 2, 3]);
}

#[test]
fn a_minute_without_the_sums_of_a_measure_is_refused() {
    // Goal: a chart draws no line of a measure the file does not hold.
    // Method: take the column of the groups' resident memory out of a minute and read it.
    assert_eq!(
        resident_read_without(ids::group_sums(1)),
        Err(ReadError::Refused)
    );
}

#[test]
fn a_minute_without_the_members_of_its_groups_is_refused() {
    // Goal: a sum says nothing without how many members it adds up, so no chart draws one.
    // Method: take the members' column out of a minute and read its groups' resident memory.
    assert_eq!(
        resident_read_without(ids::GROUP_MEMBERS),
        Err(ReadError::Refused)
    );
}

/// Reads the resident memory of the groups of a minute whose column `id` is taken out.
fn resident_read_without(id: u64) -> Result<(), ReadError> {
    let mut columns = columns_of(&sealed(&open_minute(4, 3)), MINUTE_MAGIC);
    columns.0.retain(|column| column.id != id);
    let bytes = columns_written(&columns, MINUTE_MAGIC).unwrap();
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

    minute.group_seconds_each(bytes.as_slice(), (1, 3), 0..3, |_, _, _| {
        unreachable!("a second of a column the file lacks")
    })
}

#[test]
fn a_read_of_some_groups_hands_out_what_a_read_of_all_does_for_them() {
    // Goal: a chart of one App reads that App's groups alone and draws what a chart of every App
    // draws of it, whatever the groups before it hold.
    // Method: seal a minute whose groups lose members in different seconds, and compare a read of
    // its middle groups with the same groups of a read of all, under each measure.
    let bytes = sealed(&open_minute_with(60, 9, |offset, second| {
        let place = usize::try_from(offset % 9).unwrap();
        second.processes[place]
            .usage
            .withhold(USER_NS, Absence::Refused);
        second.processes[8 - place / 2]
            .usage
            .withhold(RESIDENT_BYTES, Absence::Gone);
        if offset % 7 == 0 {
            second.processes.remove(place);
        }
    }));
    let groups = 9;
    let read = |rows: std::ops::Range<usize>, measure: usize| {
        let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();
        let mut seconds: Vec<(usize, usize, Observed)> = Vec::new();
        minute
            .group_seconds_each(
                bytes.as_slice(),
                (measure, groups),
                rows,
                |group, second, one| {
                    seconds.push((group, second, *one));
                    Ok(())
                },
            )
            .unwrap();
        seconds
    };

    let some: Vec<_> = (0..MEASURES.len())
        .map(|measure| read(3..6, measure))
        .collect();

    let all: Vec<_> = (0..MEASURES.len())
        .map(|measure| {
            let mut seconds = read(0..groups, measure);
            seconds.retain(|(group, _, _)| (3..6).contains(group));
            seconds
        })
        .collect();
    assert_eq!(some, all);
}

#[test]
fn a_chart_by_app_reads_all_it_draws_of_a_minute_at_once() {
    // Goal: a chart by App reads a minute file the disk no longer caches in one read past the
    // file's first, since such a read costs about the same whatever its length.
    // Method: seal a minute of 1,000 Apps, load the columns such a chart draws, and count the
    // reads made after the first, then those a read of the groups' memory still makes.
    use ids::Column;
    let bytes = sealed(&open_minute_of_many_apps());
    let (mut minute, source) = read_counted(&bytes);

    minute
        .load_columns(&source, |column| {
            matches!(
                column,
                Column::Seconds | Column::GroupNames | Column::GroupMembers | Column::GroupSums(1)
            )
        })
        .unwrap();
    let loads = source.reads.get();
    minute
        .group_seconds_each(&source, (1, 1_000), 0..1_000, |_, _, _| Ok(()))
        .unwrap();

    assert_eq!((loads, source.reads.get()), (1, 1));
}

#[test]
fn a_seal_of_a_group_second_summing_past_what_a_minute_holds_fails() {
    // Goal: a minute file holds no group second past its sum bound (bounds.rs, `MINUTE_SUM_MAX`),
    // even where the second's ten-second span sums within it, which only an open file a hand or
    // a fault made holds.
    // Method: give tool-0 a resident memory past the bound at second 1 and its negation at
    // second 2, so span 0 sums within the bound, and seal the minute.
    let past = i64::try_from(crate::bounds::MINUTE_SUM_MAX + 1).unwrap();
    let open = open_minute_with(4, 3, |offset, second| {
        let resident = match offset {
            1 => past,
            2 => -past,
            _ => return,
        };
        let mut values = [0; PROCESS_READINGS];
        values[RESIDENT_BYTES] = resident;
        second.processes[0].usage = Usage::read(values);
    });
    let mut bytes = vec![0_u8; 64 << 20];

    let sealed = MinuteEncoder::new().encode(&open, 9, &mut bytes);

    assert!(sealed.is_err());
}

#[test]
fn each_column_of_the_owners_seconds_keeps_the_measure_it_was_sealed_under() {
    // Goal: a column id names its measure by its place in `MEASURES`, so files already sealed
    // keep their meaning only while every measure keeps its place.
    // Method: name the measure of each place.
    let names = MEASURES.map(|measure| measure.name);

    assert_eq!(
        names,
        [
            "cpu_ns",
            "resident_bytes",
            "disk_bytes",
            "energy_nj",
            "disk_read_bytes",
            "disk_written_bytes",
            "idle_wakeups",
            "pageins",
            "footprint_bytes",
            "threads",
            "fastest_ns",
            "slower_ns",
            "network_bytes",
            "network_received_bytes",
            "network_sent_bytes",
        ]
    );
}

/// Each second's resident memory, as its process's number, its second and its sum, that the
/// process groups' seconds of the minute of `open_minute_of_many_apps` hold, every group of which
/// runs one process of its own.
fn many_groups_resident() -> Vec<(i64, usize, i64)> {
    let bytes = sealed(&open_minute_of_many_apps());
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();
    let apps = minute.apps(bytes.as_slice()).unwrap();
    let groups = minute.groups(bytes.as_slice(), apps.len()).unwrap();
    let process_of =
        |name: &[u8]| -> i64 { std::str::from_utf8(&name[4..]).unwrap().parse().unwrap() };
    let mut read = Vec::new();
    minute
        .group_seconds_each(
            bytes.as_slice(),
            (1, groups.len()),
            0..groups.len(),
            |group, second, one| {
                read.push((process_of(&groups[group].1), second, one.second.known_sum));
                Ok(())
            },
        )
        .unwrap();
    read.sort_unstable();
    read
}

#[test]
fn groups_whose_seconds_take_several_passes_read_back_each_sum() {
    // Goal: a minute whose groups' seconds do not fit the seal's staging in one pass, which a
    // minute of a few hundred groups reaches, still keeps every group's every second.
    // Method: seal the minute of `open_minute_of_many_apps` and read every group's resident
    // memory back against each process's own.
    let read = many_groups_resident();

    let written: Vec<(i64, usize, i64)> = (0..1_000)
        .flat_map(|process| {
            (0..120).map(move |second| {
                let resident = ((process + 1) << 20) + i64::try_from(second).unwrap();
                (process, second, resident)
            })
        })
        .collect();
    assert_eq!(read, written);
}
