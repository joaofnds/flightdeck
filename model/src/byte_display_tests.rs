use super::append;

#[test]
fn shows_valid_text_as_itself() {
    let mut text = String::new();

    append(&mut text, "Brave Browser ü".as_bytes());

    assert_eq!(text, "Brave Browser ü");
}

#[test]
fn escapes_a_backslash_a_control_character_and_a_byte_that_is_not_utf_8() {
    let mut text = String::new();

    append(&mut text, b"a\\b\tc\xff");

    assert_eq!(text, "a\\\\b\\x09c\\xff");
}
