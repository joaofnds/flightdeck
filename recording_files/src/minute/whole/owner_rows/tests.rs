//! The rows a question reads beside those of the whole file.
use super::{OwnerRows, ReadingRows, RowReadings};
use crate::minute::whole::{COALITION_READINGS_ALL, PROCESS_READINGS_ALL};
use crate::minute::{MINUTE_MAGIC, MinuteFile, ids};
use crate::open_file::DecodedFile;
use crate::property_tests::{column_files_swept, minute_file};
use crate::second::{Attribution, COALITION_READINGS, PROCESS_READINGS, Usage};
use crate::test_files::{columns_of, columns_written};

/// Rows of one kind of owner, each with its second, its owner, its readings and what it counts
/// for, in the order of their seconds, then of their owners.
type Rows<const READINGS: usize> = Vec<(usize, u32, Usage<READINGS>, Attribution)>;

/// The process and coalition rows of a file.
type FileRows = (Rows<PROCESS_READINGS>, Rows<COALITION_READINGS>);

#[test]
fn a_question_s_rows_are_those_of_the_whole_file() {
    // Goal: rows read for a question give each reading, absence and attribution the whole file
    // gives, and are refused where the whole file is, however the file was damaged.
    // Method: sweep each column of the rows through edge values, value counts one off and a byte
    // past its end, and read every file both ways, over all the readings.
    let valid = minute_file();
    let (processes, coalitions) = whole_file_rows(&valid).unwrap();
    assert!(processes.iter().any(|row| row.3 != Attribution::App));
    assert!(processes.iter().any(|row| !row.2.has(0)));
    assert!(!coalitions.is_empty());

    let files = column_files_swept(&valid, MINUTE_MAGIC)
        .into_iter()
        .chain(with_a_byte_past_each_column(&valid))
        .filter(|&(id, _)| of_rows(id));

    for (case, (id, bytes)) in files.enumerate() {
        let column = ids::column_of(id);
        assert_eq!(
            question_rows(&bytes),
            whole_file_rows(&bytes),
            "case {case}, {column:?}"
        );
    }
}

#[test]
fn a_byte_past_the_end_of_a_column_of_readings_refuses_the_rows() {
    // Goal: a column that holds more than its rows take is damaged, so no row is read from it.
    // Method: append a byte to each column of the rows' readings, absences and attributions.
    let presence = |id| {
        matches!(
            ids::column_of(id),
            Some(ids::Column::ProcessPresence | ids::Column::CoalitionPresence)
        )
    };
    let files = with_a_byte_past_each_column(&minute_file());

    let read: Vec<_> = files
        .into_iter()
        .filter(|&(id, _)| of_rows(id) && !presence(id))
        .filter(|(_, bytes)| question_rows(bytes).is_some())
        .map(|(id, _)| ids::column_of(id))
        .collect();

    assert_eq!(read, []);
}

#[test]
fn an_attribution_that_leaves_out_nothing_refuses_the_rows() {
    // Goal: the attributions name only rows that do not count for their App, so one that names
    // another is damaged and no row is read beside it.
    // Method: rewrite the first attribution, a row's place and what it counts for, as its App's.
    let mut columns = columns_of(&minute_file(), MINUTE_MAGIC);
    let attributions = (columns.0.iter_mut())
        .find(|column| column.id == ids::PROCESS_ATTRIBUTION)
        .unwrap();
    attributions.bytes[1] = Attribution::App.code();

    let rows = question_rows(&columns_written(&columns, MINUTE_MAGIC).unwrap());

    assert_eq!(rows, None);
}

#[test]
fn a_question_s_rows_list_only_the_absences_it_asks_about() {
    // Goal: a minute of builds, whose thousands of new processes lack most readings, takes a
    // question of one reading no more room than that reading needs, and no absence of it is lost.
    // Method: read each reading of the processes alone and compare its rows with the whole file's.
    let bytes = minute_file();
    let (processes, _) = whole_file_rows(&bytes).unwrap();
    let mut listed = 0;

    for reading in 0..PROCESS_READINGS {
        let wanted = RowReadings {
            processes: 1 << reading,
            coalitions: 0,
        };
        let (rows, owners) = asked_rows(&bytes, wanted).unwrap();

        let absent = processes.iter().filter(|row| !row.2.has(reading)).count();
        assert_eq!(rows.processes.absences.len(), absent);
        listed += absent;
        let read = rows_of_readings(&rows.processes, owners.0, &[reading]);
        let of_file =
            (processes.iter()).map(|row| row.2.has(reading).then(|| row.2.values[reading]));
        let of_question =
            (read.iter()).map(|row| row.2.has(reading).then(|| row.2.values[reading]));
        assert!(of_question.eq(of_file), "reading {reading}");
    }

    assert!(listed > 0);
}

fn of_rows(id: u64) -> bool {
    matches!(
        ids::column_of(id),
        Some(
            ids::Column::ProcessPresence
                | ids::Column::ProcessAbsences
                | ids::Column::ProcessAttribution
                | ids::Column::ProcessValues(_)
                | ids::Column::CoalitionPresence
                | ids::Column::CoalitionAbsences
                | ids::Column::CoalitionValues(_)
        )
    )
}

/// `valid` with a byte past the end of each of its columns in turn, by the column's id.
fn with_a_byte_past_each_column(valid: &[u8]) -> Vec<(u64, Vec<u8>)> {
    let columns = columns_of(valid, MINUTE_MAGIC);
    (0..columns.0.len())
        .filter_map(|column| {
            let mut changed = columns.clone();
            changed.0[column].bytes.push(0);
            Some((
                changed.0[column].id,
                columns_written(&changed, MINUTE_MAGIC)?,
            ))
        })
        .collect()
}

/// The rows a question of every reading reads, none where a reading was refused.
fn question_rows(bytes: &[u8]) -> Option<FileRows> {
    let wanted = RowReadings {
        processes: PROCESS_READINGS_ALL,
        coalitions: COALITION_READINGS_ALL,
    };
    let (rows, owners) = asked_rows(bytes, wanted)?;
    let held = (rows.processes.held, rows.coalitions.held);
    (held == (wanted.processes, wanted.coalitions)).then(|| {
        (
            rows_of(&rows.processes, owners.0),
            rows_of(&rows.coalitions, owners.1),
        )
    })
}

/// The rows a question of the readings `wanted` reads, with how many processes and coalitions the
/// file names, none where a table of the file was refused.
fn asked_rows(bytes: &[u8], wanted: RowReadings) -> Option<(OwnerRows, (usize, usize))> {
    let mut minute = MinuteFile::read(bytes).ok()?;
    let mut file = DecodedFile::new();
    minute.decode_machine(bytes, &mut file, &[]).ok()?;
    let mut rows = OwnerRows::default();
    minute.decode_owners(bytes, &mut file).ok()?;
    let read = minute.decode_owner_rows(bytes, &file, wanted, &mut rows);
    let held = (rows.processes.held, rows.coalitions.held);
    assert!(read.is_ok() || held == (0, 0));
    Some((
        rows,
        (file.tables.processes.len(), file.tables.coalitions.len()),
    ))
}

fn rows_of<const READINGS: usize>(rows: &ReadingRows<READINGS>, owners: usize) -> Rows<READINGS> {
    rows_of_readings(rows, owners, &(0..READINGS).collect::<Vec<usize>>())
}

fn rows_of_readings<const READINGS: usize>(
    rows: &ReadingRows<READINGS>,
    owners: usize,
    readings: &[usize],
) -> Rows<READINGS> {
    let mut read = Vec::new();
    for owner in 0..u32::try_from(owners).unwrap() {
        rows.each(owner, readings, |second, usage, attribution| {
            read.push((second, owner, *usage, attribution));
            Ok(())
        })
        .unwrap();
    }
    read.sort_by_key(|&(second, owner, ..)| (second, owner));
    read
}

/// The rows of the file decoded whole, none where it was refused.
fn whole_file_rows(bytes: &[u8]) -> Option<FileRows> {
    let mut file = DecodedFile::new();
    MinuteFile::read(bytes)
        .ok()?
        .decode_whole(bytes, &mut file)
        .ok()?;
    let mut processes = Vec::new();
    let mut coalitions = Vec::new();
    for (index, second) in file.seconds.iter().enumerate() {
        let range = |rows: &std::ops::Range<u32>| {
            usize::try_from(rows.start).unwrap()..usize::try_from(rows.end).unwrap()
        };
        for row in &file.process_rows[range(&second.processes)] {
            processes.push((index, row.process, row.usage, row.attribution));
        }
        for row in &file.coalition_rows[range(&second.coalitions)] {
            coalitions.push((index, row.coalition, row.usage, Attribution::App));
        }
    }
    Some((processes, coalitions))
}
