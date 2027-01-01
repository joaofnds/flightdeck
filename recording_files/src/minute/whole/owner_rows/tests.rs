//! The rows a question reads beside those of the whole file, of a minute sealed now and of one
//! Flightdeck 0.8.17 sealed.
use std::collections::BTreeMap;

use super::{MINUTE_BYTES, OwnerRows, PROCESS_BYTES, ReadingRows, Row, RowReadings};
use crate::minute::ids::Column;
use crate::minute::{MinuteFile, OLDER_MAGIC, RowKind};
use crate::open_file::DecodedFile;
use crate::property_tests::{column_files_swept, minute_file};
use crate::second::{Attribution, COALITION_READINGS, PROCESS_READINGS, Usage};
use crate::summary::MEASURES;
use crate::test_files::{EVERY_ITEM_OLDER, columns_of, columns_written, magic_of};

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
    for valid in [minute_file(), EVERY_ITEM_OLDER.to_vec()] {
        let (processes, coalitions) = whole_file_rows(&valid).unwrap();
        assert!(processes.iter().any(|row| row.3 != Attribution::App));
        assert!(processes.iter().any(|row| !row.2.has(0)));
        assert!(!coalitions.is_empty());
        let of_rows = columns_of_rows(&valid);

        let files = column_files_swept(&valid, magic_of(&valid))
            .into_iter()
            .chain(with_a_byte_past_each_column(&valid))
            .filter(|(id, _)| of_rows.contains(id));

        for (case, (id, bytes)) in files.enumerate() {
            assert_eq!(
                question_rows(&bytes),
                whole_file_rows(&bytes),
                "case {case}, column {id:#x}"
            );
        }
    }
}

#[test]
fn a_byte_past_the_end_of_a_column_of_readings_refuses_the_rows() {
    // Goal: a column that holds more than its rows take is damaged, so no row is read from it.
    // Method: append a byte to each column of the rows.
    for valid in [minute_file(), EVERY_ITEM_OLDER.to_vec()] {
        let of_rows = columns_of_rows(&valid);

        let read: Vec<u64> = with_a_byte_past_each_column(&valid)
            .into_iter()
            .filter(|(id, _)| of_rows.contains(id))
            .filter(|(_, bytes)| question_rows(bytes).is_some())
            .map(|(id, _)| id)
            .collect();

        assert_eq!(read, []);
    }
}

#[test]
fn a_question_of_one_reading_loses_no_absence_of_it() {
    // Goal: a question of one reading tells a reading a row lacks from a zero.
    // Method: read each reading of the processes alone and compare its rows with the whole file's.
    let bytes = minute_file();
    let (processes, _) = whole_file_rows(&bytes).unwrap();
    let mut absent = 0;

    for reading in 0..PROCESS_READINGS {
        let wanted = RowReadings {
            processes: 1 << reading,
            coalitions: 0,
        };
        let (rows, owners) = asked_rows(&bytes, wanted).unwrap();

        absent += processes.iter().filter(|row| !row.2.has(reading)).count();
        let read = rows_of_readings(&rows.processes, owners.0, &[reading]);
        let of_file =
            (processes.iter()).map(|row| row.2.has(reading).then(|| row.2.values[reading]));
        let of_question =
            (read.iter()).map(|row| row.2.has(reading).then(|| row.2.values[reading]));
        assert!(of_question.eq(of_file), "reading {reading}");
    }

    assert!(absent > 0);
}

#[test]
fn a_sum_counts_the_rows_that_hold_every_reading_of_a_measure() {
    // Goal: what an owner did in a minute adds up the rows that hold every reading a measure takes,
    // in the seconds and of the attributions asked, and no others.
    // Method: add up each measure of each owner over all the seconds and over every other, with and
    // without the rows its App takes no changes of, and add up the rows of the file decoded whole.
    let every = RowReadings {
        processes: (1 << PROCESS_READINGS) - 1,
        coalitions: (1 << COALITION_READINGS) - 1,
    };
    for bytes in [minute_file(), EVERY_ITEM_OLDER.to_vec()] {
        let (processes, coalitions) = whole_file_rows(&bytes).unwrap();
        let (rows, owners) = asked_rows(&bytes, every).unwrap();
        // The first two are of the processor, of which each row holds some.
        sums_match((&rows.processes, &processes), owners.0, (&[0, 1], true));
        for measure in &MEASURES {
            let of_process = (measure.readings, measure.without_last);
            sums_match((&rows.processes, &processes), owners.0, of_process);
            let of_coalition = (measure.coalition_readings, measure.without_last);
            if !measure.coalition_readings.is_empty() {
                sums_match((&rows.coalitions, &coalitions), owners.1, of_coalition);
            }
        }
    }
}

#[test]
fn a_minute_s_rows_are_weighed_by_its_processes_and_the_readings_asked() {
    // Goal: a read knows what a minute takes to decode before it decodes it, in a file of either
    // version, so that threads decoding side by side keep to their budget.
    // Method: weigh files for a question of one reading and of every one, and compare each weight
    // with the processes, statuses and values the rows then hold.
    for bytes in [minute_file(), EVERY_ITEM_OLDER.to_vec()] {
        for readings in [1, PROCESS_READINGS] {
            let wanted = RowReadings {
                processes: (1 << readings) - 1,
                coalitions: 0,
            };
            let (rows, owners) = asked_rows(&bytes, wanted).unwrap();
            let values: usize = rows.processes.values.iter().map(Vec::len).sum();
            let eights = values + rows.processes.placed.statuses.len();
            let held = MINUTE_BYTES + owners.0 * PROCESS_BYTES + eights * 8;

            let weighed = (MinuteFile::read(&bytes[..]).unwrap()).owner_rows_bytes(wanted);

            assert!(weighed.abs_diff(held) <= (held - MINUTE_BYTES) / 10);
        }
    }
}

/// Checks what `rows` say each of `owners` owners read of `readings` against `file`, the same rows
/// of the file decoded whole.
fn sums_match<const READINGS: usize>(
    (rows, file): (&ReadingRows<READINGS>, &Rows<READINGS>),
    owners: usize,
    readings: (&[usize], bool),
) {
    for seconds in [u128::MAX, u128::MAX / 3] {
        for every_attribution in [true, false] {
            let takes = |of: Attribution| every_attribution || of == Attribution::App;
            let mut sums = vec![0; owners];
            for (second, owner, usage, attribution) in file {
                let has = readings.0.iter().all(|&reading| usage.has(reading));
                if has && takes(*attribution) && seconds & (1 << second) != 0 {
                    sums[usize::try_from(*owner).unwrap()] += together(usage, readings);
                }
            }

            for (owner, sum) in (0..).zip(sums) {
                let read = rows.sum(owner, readings, (seconds, takes)).unwrap();
                assert_eq!(read, sum, "owner {owner}, readings {readings:?}");
            }
        }
    }
}

/// What a row's readings come to, the last being a part of the others where the second says so.
fn together<const READINGS: usize>(
    usage: &Usage<READINGS>,
    (readings, without_last): (&[usize], bool),
) -> i64 {
    let read = readings.iter().map(|&reading| usage.values[reading]);
    let last = usage.values[*readings.last().unwrap()];
    if without_last {
        (read.sum::<i64>() - 2 * last).max(0)
    } else {
        read.sum()
    }
}

/// The ids of the columns of the rows `valid` holds.
fn columns_of_rows(valid: &[u8]) -> Vec<u64> {
    let minute = MinuteFile::read(valid).unwrap();
    let ids = minute.columns().entries().iter().map(|entry| entry.id);
    let held: Vec<u64> = ids
        .filter(|&id| {
            matches!(
                minute.column_of(id),
                Some(Column::RowSeconds(_) | Column::RowStatuses(_) | Column::RowValues(..))
            )
        })
        .collect();
    let values = |kind: RowKind| {
        let columns = held.iter().map(|&id| minute.column_of(id));
        columns
            .filter(|&column| matches!(column, Some(Column::RowValues(of, _)) if of == kind))
            .count()
    };
    // Nothing reads a process's instructions on the fastest cores, which an older file holds, and
    // it holds neither the memory of a coalition nor the network of either.
    let later = usize::from(magic_of(valid) == OLDER_MAGIC);
    assert_eq!(values(RowKind::Process), PROCESS_READINGS - 3 * later);
    assert_eq!(values(RowKind::Coalition), COALITION_READINGS - 4 * later);
    held
}

/// `valid` with a byte past the end of each of its columns in turn, by the column's id.
fn with_a_byte_past_each_column(valid: &[u8]) -> Vec<(u64, Vec<u8>)> {
    let columns = columns_of(valid, magic_of(valid));
    (0..columns.0.len())
        .filter_map(|column| {
            let mut changed = columns.clone();
            changed.0[column].bytes.push(0);
            Some((
                changed.0[column].id,
                columns_written(&changed, magic_of(valid))?,
            ))
        })
        .collect()
}

/// The rows a question of every reading reads, none where a reading was refused.
fn question_rows(bytes: &[u8]) -> Option<FileRows> {
    let wanted = RowReadings {
        processes: (1 << PROCESS_READINGS) - 1,
        coalitions: (1 << COALITION_READINGS) - 1,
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
    minute.decode_owners(bytes, &mut file, false).ok()?;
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
    let mut read = BTreeMap::new();
    for owner in 0..u32::try_from(owners).unwrap() {
        for &reading in readings {
            rows.each(owner, (&[reading], false), |second, row| {
                let (usage, attribution) = read
                    .entry((second, owner))
                    .or_insert((Usage::read([0; READINGS]), Attribution::App));
                match row {
                    Row::Whole(value) => usage.values[reading] = value,
                    Row::Withheld(one, counts_for) => {
                        usage.values[reading] = one.values[reading];
                        if let Some(absence) = one.absences[reading] {
                            usage.withhold(reading, absence);
                        }
                        *attribution = counts_for;
                    }
                }
                Ok(())
            })
            .unwrap();
        }
    }
    let rows = read.into_iter();
    rows.map(|((second, owner), (usage, attribution))| (second, owner, usage, attribution))
        .collect()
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
