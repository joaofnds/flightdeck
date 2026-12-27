use super::{RowStatus, StatusReader, StatusWriter};
use crate::Refusal;
use crate::second::{Absence, Attribution, COALITION_READINGS, PROCESS_READINGS, USER_NS, Usage};
use crate::sparse::{Codes, sparse_write};
use crate::varint::Writer;

fn withholding(readings: &[(usize, Absence)]) -> Usage<PROCESS_READINGS> {
    let mut usage = Usage::read([7; PROCESS_READINGS]);
    for &(reading, absence) in readings {
        usage.withhold(reading, absence);
    }
    usage
}

fn codes_of(statuses: &[RowStatus]) -> Vec<u64> {
    let mut codes = Vec::new();
    let mut writer = StatusWriter::default();
    for &status in statuses {
        writer
            .write(status, &mut |code| {
                codes.push(code);
                Ok(())
            })
            .unwrap();
    }
    codes
}

fn statuses_of<const READINGS: usize>(
    codes: &[u64],
    rows: usize,
) -> Result<Vec<RowStatus>, Refusal> {
    let mut bytes = vec![0; 64 + codes.len() * 20];
    let mut writer = Writer::new(&mut bytes);
    sparse_write(codes, &mut writer).unwrap();
    let length = writer.length();
    let mut read = Codes::new(&bytes[..length], codes.len());
    let mut reader = StatusReader::<READINGS>::default();
    let statuses = (0..rows).map(|_| reader.read(&mut read)).collect();
    read.end()?;
    statuses
}

#[test]
fn a_status_keeps_each_absence_and_the_attribution() {
    // Goal: a row reads back withholding what it withheld, each reading for its own reason.
    // Method: take the status of a row whose first and last readings are absent and whose App
    // takes none of its changes.
    let usage = withholding(&[
        (USER_NS, Absence::Refused),
        (PROCESS_READINGS - 1, Absence::ExitUnknown),
    ]);

    let status = RowStatus::of(&usage, Attribution::WithheldAcrossExec).unwrap();

    assert_eq!(status.attribution(), Attribution::WithheldAcrossExec);
    for reading in 0..PROCESS_READINGS {
        assert_eq!(status.absence(reading), usage.absences[reading]);
        assert_eq!(status.has(reading), usage.has(reading));
    }
    assert!(!status.whole());
}

#[test]
fn a_row_absent_for_no_reason_is_refused() {
    // Goal: no row is saved as one whose reading is there where it is not.
    // Method: take a reading's bit out without a reason, and give a reason to one that is there.
    let mut without = withholding(&[]);
    without.present &= !1;
    let mut with = withholding(&[]);
    with.absences[0] = Some(Absence::Gone);

    for usage in [without, with] {
        assert_eq!(RowStatus::of(&usage, Attribution::App), Err(Refusal));
    }
}

#[test]
fn a_status_seen_before_takes_a_number() {
    // Goal: thousands of rows that withhold alike cost a small code each.
    // Method: write rows of two statuses among rows that withhold nothing, and read them back.
    let first = withholding(&[(3, Absence::NoBaseline)]);
    let second = withholding(&[(3, Absence::Gone)]);
    let [first, second] =
        [first, second].map(|usage| RowStatus::of(&usage, Attribution::App).unwrap());
    let whole = RowStatus::default();
    let statuses = [whole, first, whole, second, first, second, second];

    let codes = codes_of(&statuses);

    assert_eq!(codes, [0, 17, 4 << 9, 0, 17, 2 << 9, 1, 2, 2]);
    assert_eq!(
        statuses_of::<PROCESS_READINGS>(&codes, 7),
        Ok(statuses.to_vec())
    );
}

#[test]
fn more_statuses_than_a_column_numbers_read_back() {
    // Goal: a status that comes back after its number went to another still reads as itself.
    // Method: write seventeen statuses twice over, one more than have a number.
    let statuses: Vec<RowStatus> = (0..PROCESS_READINGS - 1)
        .chain(0..PROCESS_READINGS - 1)
        .map(|reading| {
            let usage = withholding(&[(reading, Absence::WentBack)]);
            RowStatus::of(&usage, Attribution::App).unwrap()
        })
        .collect();

    let codes = codes_of(&statuses);

    assert_eq!(
        statuses_of::<PROCESS_READINGS>(&codes, statuses.len()),
        Ok(statuses)
    );
}

#[test]
fn a_status_a_fault_made_is_refused() {
    // Goal: a damaged column never makes a reading absent that its rows do not have.
    // Method: read a number past the numbers, one no status had, a whole status that withholds
    // nothing, one past a process's attribution, and a coalition's with an attribution.
    for codes in [&[18, 0][..], &[1, 0], &[17, 0], &[17, 1 << 57]] {
        assert_eq!(statuses_of::<PROCESS_READINGS>(codes, 1), Err(Refusal));
    }
    let past = 1_u64 << (3 * COALITION_READINGS);
    assert!(statuses_of::<PROCESS_READINGS>(&[17, past], 1).is_ok());
    assert_eq!(
        statuses_of::<COALITION_READINGS>(&[17, past], 1),
        Err(Refusal)
    );
}
