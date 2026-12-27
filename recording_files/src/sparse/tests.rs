use super::{BLOCK_CODES, Codes, codes_bytes_max, sparse_read, sparse_write};
use crate::Refusal;
use crate::test_files::codes_written;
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

fn column_read(bytes: &[u8], count: usize) -> Result<Vec<u64>, Refusal> {
    let mut codes = Codes::new(bytes, count);
    let read = (0..count).map(|_| codes.next()).collect::<Result<_, _>>()?;
    codes.end()?;
    Ok(read)
}

#[test]
fn a_column_reads_back_as_it_was_written() {
    // Goal: no code of a column moves, wherever a block of it ends.
    // Method: write columns under, at and past a block, some codes in each a zero, and read each.
    for count in [0, 1, BLOCK_CODES - 1, BLOCK_CODES, 2 * BLOCK_CODES + 3] {
        for every in [1, 2, 5_000] {
            let codes: Vec<u64> = (0..count)
                .map(|place| {
                    let held = place % every == every - 1;
                    u64::from(held) * (u64::MAX - u64::try_from(place).unwrap())
                })
                .collect();

            let column = codes_written(&codes);

            assert_eq!(column.values, count);
            assert!(column.bytes.len() <= codes_bytes_max(count).unwrap());
            assert_eq!(column_read(&column.bytes, count), Ok(codes));
        }
    }
}

#[test]
fn a_column_a_fault_made_is_refused() {
    // Goal: a damaged column never reads as another one.
    // Method: read a column of two codes that says it holds three, one whose gap leaves no room for
    // its codes, one with a zero among its codes, one that ends early, one with a byte after its
    // last code, and one read for fewer codes and for more than it holds.
    for bytes in [
        &[3, 0, 0, 0, 1, 1, 1][..],
        &[1, 2, 5],
        &[2, 0, 1, 5, 5],
        &[1, 0, 0],
        &[1, 0],
        &[0, 0],
    ] {
        assert_eq!(column_read(bytes, 2), Err(Refusal), "{bytes:?}");
    }
    let column = codes_written(&[5, 6]);
    assert_eq!(column_read(&column.bytes, 1), Err(Refusal));
    assert_eq!(column_read(&column.bytes, BLOCK_CODES + 1), Err(Refusal));
}

#[test]
fn codes_stepped_past_are_those_read_one_by_one() {
    // Goal: a reader that steps past zeros or past a stretch of codes goes on at the right one,
    // wherever a block of the column ends.
    // Method: from several places of a column of two blocks, step past every count of codes both
    // ways, and compare the code after with the column's own.
    let codes: Vec<u64> = (0..BLOCK_CODES + 40)
        .map(|place| u64::from(place % 7 == 3 || place > BLOCK_CODES + 30) * 5)
        .collect();
    let column = codes_written(&codes);
    for start in [0, 3, BLOCK_CODES - 20, BLOCK_CODES] {
        for count in 0..40 {
            let mut skipped = Codes::new(&column.bytes, codes.len());
            skipped.skip(start).unwrap();
            let mut stepped = skipped.clone();

            skipped.skip(count).unwrap();
            let zeros = stepped.zeros(count).unwrap();

            assert!(codes[start..start + zeros].iter().all(|&code| code == 0));
            assert_eq!(skipped.next().unwrap(), codes[start + count]);
            assert_eq!(stepped.next().unwrap(), codes[start + zeros]);
        }
    }
}

#[test]
fn a_reader_steps_past_a_whole_stretch_of_zeros_at_once() {
    // Goal: a column at rest costs a reader next to nothing.
    // Method: step past the zeros of a column of two blocks that holds one code, in the second.
    let mut codes = vec![0; BLOCK_CODES + 10];
    codes[BLOCK_CODES + 4] = 7;
    let column = codes_written(&codes);
    let mut read = Codes::new(&column.bytes, codes.len());

    let zeros = [codes.len(); 3].map(|most| read.zeros(most).unwrap());

    assert_eq!(zeros, [BLOCK_CODES, 4, 0]);
    assert_eq!(read.next(), Ok(7));
}
