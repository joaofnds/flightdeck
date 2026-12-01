use super::{KeyUnion, UnionRoom};
use crate::apps::KeyKind;
use crate::period::{UNION_KEYS_MAX, UNION_TEXT_BYTES_MAX};

fn name(index: usize) -> Vec<u8> {
    format!("tool-{index:06}").into_bytes()
}

#[test]
fn the_union_holds_at_most_its_keys_and_counts_the_rest() {
    // Goal: a build's union of Apps never passes 32,768 keys, and counts each it leaves out.
    // Method: insert one key more than the union holds.
    let mut union = KeyUnion::new(UnionRoom {
        keys_max: UNION_KEYS_MAX,
        text_max: UNION_TEXT_BYTES_MAX,
    });

    for index in 0..=UNION_KEYS_MAX {
        union.insert((KeyKind::Executable, &name(index), b""));
    }

    assert_eq!(union.len(), UNION_KEYS_MAX);
    assert_eq!(union.left_out, 1);
}

#[test]
fn the_union_holds_at_most_its_names_bytes_and_counts_the_rest() {
    // Goal: a build's union never passes 4 MiB of names, so a few long names cannot take the
    // room of many short ones unseen.
    // Method: insert names of 4,000 bytes until they pass the union's text.
    let mut union = KeyUnion::new(UnionRoom {
        keys_max: UNION_KEYS_MAX,
        text_max: UNION_TEXT_BYTES_MAX,
    });
    let fitting = UNION_TEXT_BYTES_MAX / 4_000;

    for index in 0..=fitting {
        let mut long = name(index);
        long.resize(4_000, b'x');
        union.insert((KeyKind::Bundle, &long, b""));
    }

    assert_eq!(union.len(), fitting);
    assert_eq!(union.left_out, 1);
}

#[test]
fn a_key_the_union_holds_is_neither_added_again_nor_counted() {
    // Goal: an App every minute names counts once, and is never left out for being named again.
    // Method: insert the same key twice into a union with room for one.
    let mut union = KeyUnion::new(UnionRoom {
        keys_max: 1,
        text_max: 64,
    });

    union.insert((KeyKind::Executable, b"zsh", b""));
    union.insert((KeyKind::Executable, b"zsh", b""));

    assert_eq!(union.len(), 1);
    assert_eq!(union.left_out, 0);
}

#[test]
fn the_union_keeps_its_keys_in_order() {
    // Goal: an hour's tables are sorted by key, as every reader checks.
    // Method: insert keys out of order, of two kinds, and read them back.
    let mut union = KeyUnion::new(UnionRoom {
        keys_max: 8,
        text_max: 256,
    });

    for (kind, key) in [
        (KeyKind::Executable, b"b".as_slice()),
        (KeyKind::Bundle, b"z".as_slice()),
        (KeyKind::Executable, b"a".as_slice()),
    ] {
        union.insert((kind, key, b""));
    }

    let keys: Vec<(KeyKind, &[u8])> = union
        .keys()
        .iter()
        .map(|key| (key.kind, union.text(&key.app)))
        .collect();
    assert_eq!(
        keys,
        [
            (KeyKind::Bundle, b"z".as_slice()),
            (KeyKind::Executable, b"a".as_slice()),
            (KeyKind::Executable, b"b".as_slice()),
        ]
    );
}
