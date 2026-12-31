use super::*;

#[test]
fn lengths_and_truncations() {
    // Check both sides of each length boundary, then cut each value at every byte.
    for (value, size) in [
        (0, 1),
        (127, 1),
        (128, 2),
        (16_383, 2),
        (16_384, 3),
        (2_097_151, 3),
        (2_097_152, 4),
        (268_435_455, 4),
        (268_435_456, 5),
        (u64::from(u32::MAX), 5),
        (1 << 32, 5),
        ((1 << 35) - 1, 5),
        (1 << 35, 6),
        ((1 << 42) - 1, 6),
        (1 << 42, 7),
        ((1 << 49) - 1, 7),
        (1 << 49, 8),
        ((1 << 56) - 1, 8),
        (1 << 56, 9),
        (u64::MAX, 9),
    ] {
        let mut bytes = [0; ROOM_BYTES];
        let mut writer = Writer::new(&mut bytes);
        writer.numbers([value]);
        assert_eq!(writer.length(), size);
        writer.byte(77);

        let mut cursor = Cursor::new(&bytes);
        assert_eq!(cursor.unsigned().unwrap(), value);
        assert_eq!(cursor.byte().unwrap(), 77);
        for end in 0..size {
            assert!(
                Cursor::new(&bytes[..end]).unsigned().is_err(),
                "read {value} cut at {end}"
            );
        }
    }
}

#[test]
fn refuses_noncanonical_lengths() {
    // Goal: a number has one form, so a longer one that holds the same value is refused.
    // Method: give each longer form the largest value the form a byte shorter holds, and zero.
    for extra in 1..=8_u32 {
        let largest = (1_u64 << (7 * extra)) - 1;
        for value in [0, largest] {
            let bytes = longer_form(value, extra);
            assert!(
                Cursor::new(&bytes).unsigned().is_err(),
                "read {value} from {extra} bytes past the first"
            );
        }
    }
}

/// The bytes of `value` with `extra` bytes after the first, whether or not it needs them.
fn longer_form(value: u64, extra: u32) -> [u8; 9] {
    let mut bytes = [0; 9];
    if extra == 8 {
        bytes[0] = 255;
        bytes[1..].copy_from_slice(&value.to_be_bytes());
    } else {
        let ones = u64::from(!(255_u8 >> extra)) << 56;
        bytes[..8].copy_from_slice(&(value << (56 - 8 * extra) | ones).to_be_bytes());
    }
    bytes
}

#[test]
fn a_row_of_numbers_reads_back_as_it_was_written() {
    // Goal: a row reads the same whether every number takes one byte or one takes more.
    // Method: write a row of single bytes, then rows with one longer number at each place.
    let small = [0, 1, 64, 126, 127];
    assert_eq!(row_written_and_read(small), small);
    for place in 0..small.len() {
        for long in [128, u64::from(u32::MAX), u64::MAX] {
            let mut row = small;
            row[place] = long;
            assert_eq!(row_written_and_read(row), row);
        }
    }
}

fn row_written_and_read(row: [u64; 5]) -> [u64; 5] {
    let mut bytes = [0; ROOM_BYTES];
    let mut writer = Writer::new(&mut bytes);
    writer.numbers(row);
    writer.byte(77);

    let mut cursor = Cursor::new(&bytes);
    let read = cursor.numbers().unwrap();
    assert_eq!(cursor.byte().unwrap(), 77);
    read
}

#[test]
fn a_row_cut_short_is_refused() {
    // Goal: a row that ends early is refused, never read past its end.
    // Method: cut a row of single bytes and a row with a longer number at every byte.
    for row in [[1, 2, 3, 4, 5], [1, 2, 300, 4, 5]] {
        let mut bytes = [0; ROOM_BYTES];
        let mut writer = Writer::new(&mut bytes);
        writer.numbers(row);
        let length = writer.length();
        for end in 0..length {
            assert!(Cursor::new(&bytes[..end]).numbers::<5>().is_err());
        }
    }
}

#[test]
fn keeps_every_short_value_and_signed_extremes() {
    // Exercise every unsigned 16-bit value and signed narrowing.
    let mut bytes = [0; ROOM_BYTES];
    for value in 0..=u64::from(u16::MAX) {
        Writer::new(&mut bytes).numbers([value]);
        assert_eq!(Cursor::new(&bytes).unsigned().unwrap(), value);
    }
    for value in [i32::MIN, -1, 0, 1, i32::MAX] {
        Writer::new(&mut bytes).numbers([signed(value)]);
        assert_eq!(Cursor::new(&bytes).signed_i32().unwrap(), value);
    }
    Writer::new(&mut bytes).numbers([1 << 32]);
    assert!(Cursor::new(&bytes).unsigned_u32().is_err());
    assert!(Cursor::new(&bytes).signed_i32().is_err());
}

#[test]
fn lengths_never_exceed_the_previous_format() {
    // All lengths change at powers of two. Check each range on both sides.
    for bit in 0..64 {
        for value in [(1_u64 << bit) - 1, 1_u64 << bit] {
            let mut original = [0; 10];
            let mut previous = recording_files::varint::Writer::new(&mut original);
            previous.unsigned(value).unwrap();
            let mut bytes = [0; ROOM_BYTES];
            let mut writer = Writer::new(&mut bytes);
            writer.numbers([value]);
            let size = writer.length();
            assert!(size <= previous.length());
            let mut cursor = Cursor::new(&bytes[..size]);
            assert_eq!(cursor.unsigned().unwrap(), value);
            assert_eq!(cursor.remaining(), 0);
        }
    }
}
