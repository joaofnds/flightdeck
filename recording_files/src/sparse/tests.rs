use super::{sparse_read, sparse_write};
use crate::Refusal;
use crate::varint::{Cursor, Writer};

fn written(codes: &[u64]) -> Vec<u8> {
    let mut bytes = vec![0; 64 + codes.len() * 12];
    let mut values = Writer::new(&mut bytes);
    sparse_write(codes, &mut values).unwrap();
    let length = values.length();
    bytes.truncate(length);
    bytes
}

fn read(bytes: &[u8], count: usize) -> Result<Vec<u64>, Refusal> {
    let mut codes = vec![9; count];
    let mut cursor = Cursor::new(bytes);
    sparse_read(&mut cursor, &mut codes)?;
    assert!(cursor.is_empty());
    Ok(codes)
}

#[test]
fn a_row_reads_back_as_it_was_written() {
    // Goal: no code moves, whatever lies around it.
    // Method: write rows that are empty, all zero, full, and zero at either end, and read each.
    for codes in [
        vec![],
        vec![0; 60],
        vec![1, 2, 3],
        vec![0, 0, 7, 0, u64::MAX, 0],
        vec![5, 0, 0, 0, 300],
    ] {
        assert_eq!(read(&written(&codes), codes.len()), Ok(codes));
    }
}

#[test]
fn a_row_of_zeros_takes_one_byte() {
    // Goal: an App that did nothing costs next to nothing.
    // Method: write an hour's ten-second spans of zeros.
    assert_eq!(written(&[0; 360]), [0]);
}

#[test]
fn a_row_a_fault_made_is_refused() {
    // Goal: a damaged row never reads as another one.
    // Method: read a row that counts more codes than it has places, one whose code lies past the
    // last place, one with a zero among its codes, and one that ends early.
    for bytes in [&[3, 0, 0, 0, 1, 1, 1][..], &[1, 2, 5], &[1, 0, 0], &[1, 0]] {
        assert_eq!(read(bytes, 2), Err(Refusal));
    }
}
