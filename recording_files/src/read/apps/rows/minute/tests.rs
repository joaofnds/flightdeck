//! What the owners of a sealed minute read, which says who did little, against the same minute
//! decoded whole.
use super::super::UnnamedOwners;
use crate::apps::AppGrouping;
use crate::convert::u32_from_usize;
use crate::minute::{MinuteEncoder, MinuteFile, OwnerRows, RowReadings};
use crate::open_file::{DecodedFile, FileStarter, OpenFileReader};
use crate::read::question::{By, Question};
use crate::second::{Attribution, ProgramUnavailable};
use crate::summary::MEASURES;
use crate::test_files::{COALITIONS_OPEN, EVERY_ITEM_OLDER, EVERY_ITEM_OPEN};

#[test]
fn owners_read_as_much_by_their_own_rows_as_by_those_of_each_second() {
    // Goal: whoever did much over a minute stays apart in a ranking of the biggest, since what the
    // minute's rows say each owner read is what the whole file says it read.
    // Method: add up every measure for every kind of owner of three minutes from the rows a
    // question reads, and from the rows of each second of the file decoded whole.
    let mut read_something = 0;
    for bytes in [
        sealed(EVERY_ITEM_OPEN),
        sealed(COALITIONS_OPEN),
        EVERY_ITEM_OLDER.to_vec(),
    ] {
        let bytes = bytes.as_slice();
        let mut minute = MinuteFile::read(bytes).unwrap();
        let mut whole = DecodedFile::new();
        minute.decode_whole(bytes, &mut whole).unwrap();
        let mut file = DecodedFile::new();
        minute.decode_machine(bytes, &mut file, &[]).unwrap();
        minute.decode_owners(bytes, &mut file, true).unwrap();
        let mut rows = OwnerRows::default();
        let wanted = RowReadings::of(MEASURES.iter());
        (minute.decode_owner_rows(bytes, &file, wanted, &mut rows)).unwrap();
        let mut grouping = AppGrouping::new();
        grouping.group(&file.tables);

        for by in [
            By::App,
            By::Executable,
            By::Starter,
            By::Started,
            By::Process,
        ] {
            for (index, measure) in MEASURES.iter().enumerate() {
                let question = Question::new(by, &[index]).biggest();
                let owners = UnnamedOwners::new(&question, &grouping, &file.tables);

                let sums = owners
                    .minute_folded_sums(&file.tables, &rows, measure)
                    .unwrap();

                assert_eq!(
                    sums,
                    owners.folded_sums(&whole, measure).unwrap(),
                    "{by:?}, {}",
                    measure.name
                );
                read_something += usize::from(sums.iter().any(|&sum| sum > 0));
            }
        }
    }
    assert!(read_something > MEASURES.len());
}

/// The open file `open` sealed once every process has a starter, and its rows in turn count for
/// their App and for neither of the two reasons they may not.
fn sealed(open: &[u8]) -> Vec<u8> {
    let mut file = DecodedFile::new();
    OpenFileReader::new().read(open, &mut file);
    let attributions = [
        Attribution::App,
        Attribution::WithheldAcrossExec,
        Attribution::ProgramUnread(ProgramUnavailable::Refused),
    ];
    for (row, attribution) in file
        .process_rows
        .iter_mut()
        .zip(attributions.into_iter().cycle())
    {
        row.attribution = attribution;
    }
    file.tables.starters.clear();
    for process in 0..u32_from_usize(file.tables.processes.len()) {
        file.tables.starters.push(FileStarter {
            process,
            program: 0,
        });
    }
    let mut bytes = Vec::new();
    MinuteEncoder::new().encode(&file, 5, &mut bytes).unwrap();
    bytes
}
