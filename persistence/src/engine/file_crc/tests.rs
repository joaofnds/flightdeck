use super::{PIECE_BYTES, crc32c, crc32c_of_file, crc32c_of_file_pieces};

#[test]
fn a_file_longer_than_one_piece_gives_the_crc_of_its_bytes() {
    // Goal: the read-back of a file in pieces carries the CRC across them, so a seal records the
    // CRC32C of the whole file.
    // Method: write a file two and a half pieces long and compare the read-back's CRC with the
    // CRC of its bytes at once.
    let bytes: Vec<u8> = (0..PIECE_BYTES * 5 / 2)
        .map(|index| u8::try_from(index % 251).unwrap())
        .collect();
    let path = std::env::temp_dir().join(format!("file-crc-pieces-{}", std::process::id()));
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
