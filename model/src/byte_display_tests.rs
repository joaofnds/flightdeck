use super::append;

#[test]
fn shows_valid_text_as_itself() {
    // Goal: an App's key or a process's name that is valid text shows as written, letters
    // outside ASCII included. Method: append a name with an umlaut to empty text.
    let mut text = String::new();

    append(&mut text, "Brave Browser ü".as_bytes());

    assert_eq!(text, "Brave Browser ü");
}

#[test]
fn escapes_a_backslash_a_control_character_and_a_byte_that_is_not_utf_8() {
    // Goal: a name shows no character that would move the text or hide what the bytes hold, and
    // an escape stays apart from a backslash the name holds. Method: append a backslash, a tab
    // and a byte that is not UTF-8 between letters.
    let mut text = String::new();

    append(&mut text, b"a\\b\tc\xff");

    assert_eq!(text, "a\\\\b\\x09c\\xff");
}

#[test]
fn escapes_every_byte_of_a_control_character_of_two_bytes() {
    // Goal: a control character past ASCII, which a process may name itself with, shows each of
    // its bytes escaped, not only the first. Method: append U+0085, which UTF-8 writes in two
    // bytes, between letters.
    let mut text = String::new();

    append(&mut text, "a\u{85}b".as_bytes());

    assert_eq!(text, "a\\xc2\\x85b");
}
