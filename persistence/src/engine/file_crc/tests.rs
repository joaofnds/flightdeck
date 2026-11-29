use super::{crc32c, crc32c_append};

/// One test for each of RFC 3720's CRC32C examples, B.4, and the check value of "123456789".
macro_rules! crc32c_known_answer {
    ($name:ident, $bytes:expr, $crc:literal) => {
        #[test]
        fn $name() {
            // Goal: the CRC32C is the Castagnoli CRC the standard defines.
            // Method: compare it with a published answer.
            let bytes: Vec<u8> = $bytes;

            assert_eq!(crc32c(&bytes), $crc);
        }
    };
}

crc32c_known_answer!(
    thirty_two_zeros_give_the_standard_crc,
    vec![0; 32],
    0x8A91_36AA
);
crc32c_known_answer!(
    thirty_two_ones_give_the_standard_crc,
    vec![0xFF; 32],
    0x62A8_AB43
);
crc32c_known_answer!(
    thirty_two_rising_bytes_give_the_standard_crc,
    (0..32).collect(),
    0x46DD_794E
);
crc32c_known_answer!(
    thirty_two_falling_bytes_give_the_standard_crc,
    (0..32).rev().collect(),
    0x113F_DB5C
);
crc32c_known_answer!(
    the_nine_digits_give_the_check_value,
    b"123456789".to_vec(),
    0xE306_9283
);

#[test]
fn no_bytes_give_zero() {
    // Goal: an empty file has the CRC its seal records for no bytes.
    // Method: compare the CRC32C of nothing with zero.
    assert_eq!(crc32c(&[]), 0);
}

#[test]
fn bytes_read_in_pieces_give_the_crc_of_the_whole() {
    // Goal: a seal that reads a file in pieces records the CRC32C of the whole file.
    // Method: append every split of a buffer whose length is not a multiple of 8, and compare
    // with the CRC32C of the buffer at once.
    let bytes: Vec<u8> = (0_u8..=60).map(|byte| byte.wrapping_mul(37)).collect();
    let whole = crc32c(&bytes);

    for split in 0..=bytes.len() {
        let (first, second) = bytes.split_at(split);

        assert_eq!(
            crc32c_append(crc32c(first), second),
            whole,
            "split at {split}"
        );
    }
}
