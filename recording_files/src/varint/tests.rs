use super::{Cursor, VARINT_BYTES_MAX, Writer, zigzag, zigzag_decode};
use crate::Refusal;

macro_rules! unsigned_round_trip {
    ($name:ident, $value:expr, $length:expr) => {
        #[test]
        fn $name() {
            // Goal: a value written as a varint reads back the same, in the length LEB128 gives.
            // Method: write it into a buffer, read it back, and compare value and length.
            let mut buffer = [0_u8; 16];
            let mut writer = Writer::new(&mut buffer);

            writer.unsigned($value).unwrap();
            let length = writer.length();
            let mut cursor = Cursor::new(&buffer[..length]);

            assert_eq!(cursor.unsigned(), Ok($value));
            assert_eq!(length, $length);
            assert!(cursor.is_empty());
        }
    };
}

unsigned_round_trip!(zero_takes_one_byte, 0, 1);
unsigned_round_trip!(one_hundred_twenty_seven_takes_one_byte, 127, 1);
unsigned_round_trip!(one_hundred_twenty_eight_takes_two_bytes, 128, 2);
unsigned_round_trip!(the_largest_u64_takes_ten_bytes, u64::MAX, 10);

macro_rules! signed_round_trip {
    ($name:ident, $value:expr) => {
        #[test]
        fn $name() {
            // Goal: a signed value survives zigzag encoding.
            // Method: encode and decode it.
            assert_eq!(zigzag_decode(zigzag($value)), $value);
        }
    };
}

signed_round_trip!(minus_one_survives_zigzag, -1);
signed_round_trip!(the_smallest_i64_survives_zigzag, i64::MIN);
signed_round_trip!(the_largest_i64_survives_zigzag, i64::MAX);

#[test]
fn a_small_negative_value_takes_one_byte() {
    // Goal: a small change downward costs as little as a small change upward.
    // Method: write minus one zigzagged and count the bytes.
    let mut buffer = [0_u8; 16];
    let mut writer = Writer::new(&mut buffer);

    writer.signed(-1).unwrap();

    assert_eq!(writer.length(), 1);
}

mod when_the_bytes_are_damaged {
    use super::*;

    #[test]
    fn a_varint_cut_short_is_refused() {
        // Goal: a varint whose last byte is missing is refused, never read past the buffer.
        // Method: read a buffer that holds only a continued byte.
        assert_eq!(Cursor::new(&[0x80]).unsigned(), Err(Refusal));
    }

    #[test]
    fn an_eleventh_byte_is_refused() {
        // Goal: a varint longer than ten bytes is refused, so a crafted run of continued bytes
        // cannot make a reader loop.
        // Method: read ten continued bytes followed by a zero.
        let mut bytes = [0x80_u8; 11];
        bytes[10] = 0;

        assert_eq!(Cursor::new(&bytes).unsigned(), Err(Refusal));
    }

    #[test]
    fn a_tenth_byte_past_the_u64_range_is_refused() {
        // Goal: a ten-byte varint whose last byte carries bits past 64 is refused rather than
        // wrapped.
        // Method: read nine continued bytes and a tenth of 2, whose bit lands past bit 63.
        let mut bytes = [0xFF_u8; 10];
        bytes[9] = 2;

        assert_eq!(Cursor::new(&bytes).unsigned(), Err(Refusal));
    }

    #[test]
    fn a_value_past_its_type_is_refused() {
        // Goal: a field read as a u32 refuses a varint that holds more.
        // Method: write 2^32 and read it as a u32.
        let mut buffer = [0_u8; 16];
        let mut writer = Writer::new(&mut buffer);
        writer.unsigned(1 << 32).unwrap();
        let length = writer.length();

        assert_eq!(Cursor::new(&buffer[..length]).unsigned_u32(), Err(Refusal));
    }
}

#[test]
fn each_integer_writes_its_exact_bytes_or_leaves_the_buffer_untouched() {
    // Goal: the room left after a prefix never changes an integer's encoding.
    // Method: try every tail size at each LEB128 width and compare the entire buffer.
    for width in 1..=VARINT_BYTES_MAX {
        let value = 1_u64 << (7 * (width - 1));
        let mut bytes = [0x80; VARINT_BYTES_MAX];
        bytes[width - 1] = 1;
        check_tails(value, &bytes[..width]);
    }
    check_tails(0, &[0]);
    check_tails(127, &[127]);
    check_tails(624_485, &[0xE5, 0x8E, 0x26]);
    check_tails(
        u64::MAX,
        &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 1],
    );
}

fn check_tails(value: u64, bytes: &[u8]) {
    for room in 0..=VARINT_BYTES_MAX + 1 {
        let mut buffer = [0xAA; VARINT_BYTES_MAX + 2];
        let mut writer = Writer::new(&mut buffer[..=room]);
        writer.byte(0x55).unwrap();

        let result = writer.unsigned(value);

        let mut expected = [0xAA; VARINT_BYTES_MAX + 2];
        expected[0] = 0x55;
        if room < bytes.len() {
            assert_eq!(result, Err(Refusal), "value {value}, room {room}");
            assert_eq!(writer.length(), 1, "value {value}, room {room}");
        } else {
            assert_eq!(result, Ok(()), "value {value}, room {room}");
            assert_eq!(
                writer.length(),
                1 + bytes.len(),
                "value {value}, room {room}"
            );
            expected[1..=bytes.len()].copy_from_slice(bytes);
        }
        assert_eq!(buffer, expected, "value {value}, room {room}");
    }
}
