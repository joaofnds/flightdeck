use recording_files::minute::MinuteFile;
use recording_files::open_file::DecodedFile;

use super::{NEWEST_HOUR, minute_bytes};

#[test]
fn a_minute_of_more_rows_than_a_file_holds_seals_as_parts_holding_its_60_seconds() {
    // Goal: past the 131,072 process rows an open file holds, the bench's minute is the parts the
    // recording process seals, so no figure is of the seconds the first part held alone. Method: a
    // minute of 2,500 processes, 150,000 rows, sealed and then decoded part by part.
    let names: Vec<String> = (0..2_500)
        .map(|program| format!("generated-tool-{program}"))
        .collect();

    let parts = minute_bytes(NEWEST_HOUR * 60, 2_500, 25, &names).unwrap();

    let seconds: Vec<usize> = parts
        .iter()
        .map(|part| {
            let mut minute = MinuteFile::read(part.as_slice()).unwrap();
            let mut decoded = DecodedFile::new();
            minute.decode_whole(part.as_slice(), &mut decoded).unwrap();
            decoded.seconds.len()
        })
        .collect();
    assert_eq!(seconds, vec![52, 8]);
}
