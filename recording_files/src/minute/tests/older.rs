//! The minute files Flightdeck 0.8.17 and before sealed, of which `fixtures/minute4` holds one of
//! every item a minute can have and the open file it was sealed from. Its readings are kept to no
//! step, as that version recorded them.
use super::super::ids::{self, Column};
use super::super::older_ids;
use super::{DecodedFile, MinuteFile, OpenFileReader, sealed};
use crate::ReadError;
use crate::held_minute::HeldMinute;
use crate::lines::LineCode;
use crate::machine::Kind;
use crate::minute::{Observed, RowKind};
use crate::read::Evidence;
use crate::second::{
    COALITION_FASTEST_NS, FASTEST_NS, NETWORK_RECEIVED_BYTES, NETWORK_SENT_BYTES, PROCESS_READINGS,
    Series,
};
use crate::steps::{MEASURE_STEPS, gauge_kept, sum_kept};
use crate::summary::{AppSummary, LineSummary, MEASURES, MEASURES_LATER, measure_named};
use crate::test_files::{EVERY_ITEM_OLDER, EVERY_ITEM_OPEN, columns_of, columns_written};

fn open_file() -> DecodedFile {
    let mut file = DecodedFile::new();
    let read = OpenFileReader::new().read(EVERY_ITEM_OPEN, &mut file);
    assert!(!read.stopped_early);
    file
}

/// The measures whose unread members both versions count for the same reasons. Neither holds the
/// network, of which the older one says only who ran.
fn measures_compared() -> std::ops::Range<usize> {
    0..measure_named("network_bytes").unwrap()
}

fn held(bytes: &[u8]) -> Result<HeldMinute, ReadError> {
    let mut file = DecodedFile::new();
    MinuteFile::read(bytes)?.decode_whole(bytes, &mut file)?;
    Ok(HeldMinute::of(&file))
}

#[test]
fn an_older_minute_reads_back_as_its_open_file_held_it() {
    // Goal: an update keeps every reading of the recording it finds.
    // Method: read the older minute whole and compare it with the open file it was sealed from.
    assert_eq!(held(EVERY_ITEM_OLDER), Ok(HeldMinute::of(&open_file())));
}

#[test]
fn a_minute_sealed_now_reads_back_as_the_older_one_does() {
    // Goal: a recording that crosses the update reads the same on both sides of it.
    // Method: seal the older minute's open file now and compare the two read whole.
    let now = sealed(&open_file());

    assert_eq!(held(&now), held(EVERY_ITEM_OLDER));
}

/// What each process group of the minute file `bytes` read in each second under each measure.
fn groups_observed(bytes: &[u8]) -> Vec<(usize, usize, usize, Observed)> {
    let mut minute = MinuteFile::read(bytes).unwrap();
    let apps = minute.apps(bytes).unwrap().len();
    let groups = minute.groups(bytes, apps).unwrap().len();
    let mut seconds = Vec::new();
    for measure in measures_compared() {
        minute
            .group_seconds_each(bytes, (measure, groups), 0..groups, |group, second, one| {
                seconds.push((measure, group, second, *one));
                Ok(())
            })
            .unwrap();
    }
    seconds
}

#[test]
fn the_groups_of_an_older_minute_read_as_those_of_one_sealed_now() {
    // Goal: a chart by App draws one line across the update, with the same gaps, to within the
    // step a sum is kept to now.
    // Method: compare what each group read in each second under each measure in both files, the
    // older one's sums taken to their step.
    let now = sealed(&open_file());
    let mut older = groups_observed(EVERY_ITEM_OLDER);

    for (measure, _, _, one) in &mut older {
        let (sum, step) = (&mut one.second.known_sum, MEASURE_STEPS[*measure]);
        *sum = match MEASURES[*measure].kind {
            Kind::Counter => sum_kept(*sum, step),
            Kind::Gauge | Kind::Float => gauge_kept(*sum, step),
        };
    }

    assert_eq!(older, groups_observed(&now));
}

#[test]
fn the_names_of_an_older_minute_read_as_those_of_one_sealed_now() {
    // Goal: an App keeps its place in a page across the update.
    // Method: compare the Apps and the process groups of both files.
    let now = sealed(&open_file());
    let names = |bytes: &[u8]| {
        let mut minute = MinuteFile::read(bytes).unwrap();
        let apps = minute.apps(bytes).unwrap();
        let groups = minute.groups(bytes, apps.len()).unwrap();
        (apps, groups)
    };

    assert_eq!(names(EVERY_ITEM_OLDER), names(&now));
}

/// What an hour takes from the minute file `bytes`: the spans of each line, and those of each App
/// and process group under each measure with who was read and how long none was.
type HourTaken = (
    Vec<(u16, u32, usize, LineSummary)>,
    Vec<(usize, bool, usize, usize, Evidence, u64, u64)>,
);

fn hour_taken(bytes: &[u8]) -> HourTaken {
    let mut minute = MinuteFile::for_hour();
    minute.hour_begin();
    minute.input_read(0, bytes).unwrap();
    let apps = minute.apps(bytes).unwrap().len();
    let groups = minute.groups(bytes, apps).unwrap().len();
    let mut codes: Vec<LineCode> = Vec::new();
    minute
        .hour_line_codes(bytes, |code| codes.push(code))
        .unwrap();
    let mut lines = Vec::new();
    for line in codes {
        minute
            .hour_lines_each(bytes, line, |instance, span, summary| {
                lines.push((line.code(), instance, span, *summary));
            })
            .unwrap();
    }
    let mut owners = Vec::new();
    for measure in measures_compared() {
        for (by_group, count) in [(false, apps), (true, groups)] {
            minute
                .hour_owners_each(
                    bytes,
                    (measure, by_group),
                    (count, 0..count),
                    |_| true,
                    |owner, span, summary| {
                        let AppSummary {
                            evidence,
                            withheld,
                            partial,
                            ..
                        } = *summary;
                        owners.push((measure, by_group, owner, span, evidence, withheld, partial));
                    },
                )
                .unwrap();
        }
    }
    (lines, owners)
}

#[test]
fn an_hour_takes_from_an_older_minute_what_it_takes_from_one_sealed_now() {
    // Goal: an hour of minutes from both sides of the update is one hour.
    // Method: compare the summaries an hour takes from both files, but for the Apps' sums, which
    // are those of the groups' seconds.
    let now = sealed(&open_file());

    let (lines, owners) = hour_taken(EVERY_ITEM_OLDER);

    assert!(lines.len() > 6);
    assert!(!owners.is_empty());
    assert_eq!((lines, owners), hour_taken(&now));
}

#[test]
fn an_older_minute_whose_every_column_ends_early_is_refused() {
    // Goal: no column of an older file is read past its end, whichever it is.
    // Method: take the last byte of each column a whole read takes, CRCs made to match, and read
    // the minute whole.
    let (columns, fields) = columns_of(EVERY_ITEM_OLDER, older_ids_magic());
    let read_whole = |place: usize| {
        let mut columns = columns.clone();
        columns[place].bytes.pop();
        let bytes = columns_written(&(columns, fields.clone()), older_ids_magic());
        held(&bytes.unwrap())
    };
    let taken = |column: Option<Column>| {
        !matches!(
            column,
            None | Some(Column::GroupMembers | Column::GroupSums(_))
        )
    };

    let read: Vec<u64> = (0..columns.len())
        .filter(|&place| !columns[place].bytes.is_empty())
        .filter(|&place| taken(older_ids::column_of(columns[place].id)))
        .filter(|&place| read_whole(place) != Err(ReadError::Refused))
        .map(|place| columns[place].id)
        .collect();

    // The names of the Apps and of their groups are read by a page, never by a whole read.
    assert_eq!(read, [older_ids::APPS, older_ids::GROUPS]);
}

fn older_ids_magic() -> [u8; 8] {
    super::super::OLDER_MAGIC
}

#[test]
fn each_column_id_of_an_older_minute_names_what_reads_it_now() {
    // Goal: a page loads an older minute's columns by what it draws, so each id says which that
    // is, and an id of a summary nothing reads any more says none.
    // Method: read back the id of every kind of column, and three of columns no reader takes.
    use RowKind::{Coalition, Process};
    let mut made = vec![
        (ids::SECONDS, Column::Seconds),
        (ids::LABELS, Column::Labels),
        (ids::PROCESS_NETWORK, Column::ProcessNetwork),
        (older_ids::APPS, Column::GroupNames),
        (older_ids::GROUPS, Column::GroupNames),
        (older_ids::PROGRAMS, Column::GroupNames),
        (older_ids::MEMBERS, Column::GroupMembers),
        (older_ids::PROCESSES, Column::Processes),
        (older_ids::COALITIONS, Column::Coalitions),
        (older_ids::COALITION_PROGRAMS, Column::Coalitions),
        (older_ids::ATTRIBUTIONS, Column::RowStatuses(Process)),
        (older_ids::EVENTS, Column::Events),
        (
            older_ids::machine(Series {
                reading: 30,
                instance: 7,
            }),
            Column::Machine(30),
        ),
    ];
    // A coalition's last reading came later, and so did a process's network. Its place of the time
    // on the fastest cores held the instructions run there.
    for (kind, readings) in [
        (Process, PROCESS_READINGS),
        (Coalition, COALITION_FASTEST_NS),
    ] {
        made.push((older_ids::presence(kind), Column::RowSeconds(kind)));
        made.push((older_ids::absences(kind), Column::RowStatuses(kind)));
        let later = [FASTEST_NS, NETWORK_RECEIVED_BYTES, NETWORK_SENT_BYTES];
        let taken = (0..readings).filter(|reading| kind == Coalition || !later.contains(reading));
        made.extend(taken.map(|reading| {
            let id = older_ids::values(kind, reading);
            (id, Column::RowValues(kind, reading))
        }));
    }
    made.extend((0..MEASURES_LATER).map(|measure| {
        (
            older_ids::group_seconds(measure),
            Column::GroupSums(measure),
        )
    }));

    for (id, column) in made {
        assert_eq!(older_ids::column_of(id), Some(column), "{id:#x}");
    }
    let instructions = older_ids::values(Process, FASTEST_NS);
    let unread = [2 << 56, 3 << 56, 42 << 56, instructions];
    assert_eq!(unread.map(older_ids::column_of), [None; 4]);
}
