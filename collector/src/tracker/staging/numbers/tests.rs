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
        let mut bytes = [0; 10];
        let mut writer = Writer::new(&mut bytes);
        writer.unsigned(value).unwrap();
        assert_eq!(writer.length(), size);
        writer.byte(77).unwrap();

        let mut cursor = Cursor::new(&bytes);
        assert_eq!(cursor.unsigned().unwrap(), value);
        assert_eq!(cursor.byte().unwrap(), 77);
        for end in 0..size {
            assert!(
                Cursor::new(&bytes[..end]).unsigned().is_err(),
                "read {value} cut at {end}"
            );
            assert!(
                Writer::new(&mut bytes[..end]).unsigned(value).is_err(),
                "write {value} cut at {end}"
            );
        }
    }
}

#[test]
fn refuses_noncanonical_lengths() {
    // Zero after a longer prefix always uses more space than necessary.
    for first in [128, 192, 224, 240, 248, 252, 254, 255] {
        let mut bytes = [0; 9];
        bytes[0] = first;
        assert!(Cursor::new(&bytes).unsigned().is_err());
    }
}

#[test]
fn keeps_every_short_value_and_signed_extremes() {
    // Exercise every unsigned 16-bit value and signed narrowing.
    let mut bytes = [0; 9];
    for value in 0..=u64::from(u16::MAX) {
        Writer::new(&mut bytes).unsigned(value).unwrap();
        assert_eq!(Cursor::new(&bytes).unsigned().unwrap(), value);
    }
    for value in [i32::MIN, -1, 0, 1, i32::MAX] {
        Writer::new(&mut bytes).signed(i64::from(value)).unwrap();
        assert_eq!(Cursor::new(&bytes).signed_i32().unwrap(), value);
    }
    Writer::new(&mut bytes).unsigned(1 << 32).unwrap();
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
            let mut bytes = [0; 9];
            let mut writer = Writer::new(&mut bytes);
            writer.unsigned(value).unwrap();
            let size = writer.length();
            assert!(size <= previous.length());
            let mut cursor = Cursor::new(&bytes[..size]);
            assert_eq!(cursor.unsigned().unwrap(), value);
            assert_eq!(cursor.remaining(), 0);
        }
    }
}
