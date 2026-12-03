use super::{PIECE_BYTES, crc32c, crc32c_append, crc32c_of_file, crc32c_of_file_pieces};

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

#[test]
fn a_file_longer_than_one_piece_gives_the_crc_of_its_bytes() {
    // Goal: the read-back of a file in pieces carries the CRC across them, so a seal records the
    // CRC32C of the whole file.
    // Method: write a file two and a half pieces long and compare the read-back's CRC with the
    // CRC of its bytes at once.
    let bytes: Vec<u8> = (0..PIECE_BYTES * 5 / 2)
        .map(|index| u8::try_from(index % 251).unwrap())
        .collect();
    let path = scratch::directory().join(format!("file-crc-pieces-{}", std::process::id()));
    std::fs::write(&path, &bytes).unwrap();
    let budget = std::sync::Arc::new(crate::resources::ByteBudget::new(1 << 20));

    let crc = crc32c_of_file(&std::fs::File::open(&path).unwrap(), &budget).unwrap();

    std::fs::remove_file(&path).unwrap();
    assert_eq!(crc, crc32c(&bytes));
}

#[test]
fn a_file_that_grows_while_its_crc_is_read_is_refused() {
    // Goal: the read-back refuses a file that grew past the length it had when the read began,
    // since its CRC would cover bytes the seal did not write.
    // Method: read a file of ten bytes through a reader that fills every piece it is given, as
    // one that grew does.
    let mut piece = [0; 16];

    let crc = crc32c_of_file_pieces(10, &mut piece, |piece, _offset| Ok(piece.len()));

    assert_eq!(crc.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
}
