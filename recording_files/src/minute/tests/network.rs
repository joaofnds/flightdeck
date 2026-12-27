use super::{
    DecodedFile, MinuteEncoder, MinuteFile, open_minute, open_minute_with, sealed,
    with_column_values,
};
use crate::minute::ids;
use crate::second::{NetworkBytes, NetworkRow};

const TRAFFIC: NetworkBytes = NetworkBytes {
    loopback_rx: 1,
    loopback_tx: 2,
    other_rx: 3,
    other_tx: 4,
    unknown_rx: 5,
    unknown_tx: u64::MAX,
    partial: true,
};

#[test]
fn network_bytes_follow_the_process_when_rows_change_order() {
    // Reverse the second tick's processes and check both measured zero and partial traffic
    // after the minute decoder restores process order.
    let open = open_minute_with(2, 3, |tick, second| {
        second.tick.elapsed_ns = Some(1_000_000_000);
        let bytes = if tick == 0 {
            NetworkBytes::default()
        } else {
            second.processes.reverse();
            TRAFFIC
        };
        second.network.push(NetworkRow { row: 2, bytes });
    });
    let bytes = sealed(&open);
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();
    let mut read = DecodedFile::new();

    minute.decode_whole(bytes.as_slice(), &mut read).unwrap();

    assert_eq!(
        read.network,
        [
            open.network[0],
            NetworkRow {
                row: 3,
                bytes: TRAFFIC
            }
        ]
    );
    assert_eq!(read.process_rows[3].process, open.process_rows[5].process);
    assert_eq!(sealed(&read), bytes);
}

#[test]
fn an_ordinary_minute_has_the_same_bytes_after_a_network_minute() {
    // Reuse a seal's buffers once with and once without traffic and compare the second
    // file against a fresh encoder's output.
    let ordinary = open_minute(2, 3);
    let expected = sealed(&ordinary);
    let mut trial = open_minute(2, 3);
    trial.network.push(NetworkRow {
        row: 3,
        ..NetworkRow::default()
    });
    let mut encoder = MinuteEncoder::new();
    let mut bytes = Vec::new();

    encoder.encode(&trial, 1234, &mut bytes).unwrap();
    bytes.clear();
    encoder.encode(&ordinary, 1234, &mut bytes).unwrap();

    assert_eq!(bytes, expected);
}

#[test]
fn a_seal_refuses_network_rows_in_reverse_order() {
    // Reversing two valid rows cannot become legal when the encoder sorts by process.
    let mut open = open_minute(1, 2);
    open.tables.ticks[0].elapsed_ns = Some(1_000_000_000);
    open.network.extend([1, 0].map(|row| NetworkRow {
        row,
        bytes: TRAFFIC,
    }));

    let encoded = MinuteEncoder::new().encode(&open, 0, &mut Vec::new());

    assert_eq!(encoded.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
}

fn refuses_network(edit: impl FnOnce(&mut Vec<u64>), count: impl FnOnce(u32) -> u32) {
    let mut open = open_minute(1, 2);
    open.tables.ticks[0].elapsed_ns = Some(1_000_000_000);
    open.tables.processes[1].identity.unique_id = 0;
    open.network.push(NetworkRow::default());
    let bytes = with_column_values(&sealed(&open), ids::PROCESS_NETWORK, edit, count);
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

    let result = minute.decode_processes(bytes.as_slice(), &mut DecodedFile::for_detail());

    assert_eq!(result, Err(crate::ReadError::Refused));
}

#[test]
fn network_data_requires_a_previous_tick() {
    // Supply a reading for a tick that had no baseline.
    let mut open = open_minute(1, 2);
    open.network.push(NetworkRow::default());

    let encoded = MinuteEncoder::new().encode(&open, 0, &mut Vec::new());

    assert_eq!(encoded.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
}

#[test]
fn network_data_requires_positive_elapsed_time() {
    // Make the first tick's elapsed time zero in a checksummed minute.
    let mut open = open_minute(1, 2);
    open.tables.ticks[0].elapsed_ns = Some(1);
    open.network.push(NetworkRow::default());
    let bytes = with_column_values(&sealed(&open), ids::SECONDS, |values| values[5] = 1, |n| n);
    let mut minute = MinuteFile::read(bytes.as_slice()).unwrap();

    let result = minute.decode_processes(bytes.as_slice(), &mut DecodedFile::for_detail());

    assert_eq!(result, Err(crate::ReadError::Refused));
}

#[test]
fn network_data_cannot_point_to_an_unidentified_process() {
    // Redirect the row to the process with no unique ID, which the file stores first, preserving
    // the CRCs.
    refuses_network(|values| values[0] = 0, |count| count);
}

#[test]
fn network_data_cannot_point_past_the_final_row() {
    // Put the first measurement just outside the file's two process rows.
    refuses_network(|values| values[0] = 2, |count| count);
}

#[test]
fn the_network_partial_flag_must_be_boolean() {
    // Give the flag the first code above true.
    refuses_network(|values| values[7] = 2, |count| count);
}

#[test]
fn a_network_column_cannot_report_a_fraction_of_a_row() {
    // Understate the directory count by one while preserving the column.
    refuses_network(|_| {}, |count| count - 1);
}

#[test]
fn network_data_cannot_trail_the_reported_rows() {
    // Append an uncounted field with a valid checksum.
    refuses_network(|values| values.push(0), |count| count - 1);
}
