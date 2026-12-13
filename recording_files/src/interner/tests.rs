use super::{Interned, Interner, InternerRoom};

#[test]
fn numbers_keys_in_the_order_it_meets_them() {
    // Goal: a file's table numbers each process once, in the order the file first names it.
    // Method: intern three keys, one twice.
    let mut interner = Interner::<u64>::new(InternerRoom {
        count_max: 8,
        marked_max: 8,
    });

    let numbers = [7, 9, 7, 3].map(|key| interner.intern(key));

    assert_eq!(
        numbers,
        [
            Interned::New(0),
            Interned::New(1),
            Interned::Known(0),
            Interned::New(2)
        ]
    );
}

#[test]
fn refuses_a_key_past_its_bound() {
    // Goal: a table never holds more keys than its bound, so the writer opens a new part.
    // Method: intern one key past a bound of two.
    let mut interner = Interner::<u64>::new(InternerRoom {
        count_max: 2,
        marked_max: 8,
    });
    interner.intern(1);
    interner.intern(2);

    assert_eq!(interner.intern(3), Interned::Full);
    assert_eq!(interner.intern(3), Interned::Full);
}

#[test]
fn refuses_a_key_past_a_second_s_bound() {
    // Goal: a second that names more new keys than a second may refuses the next, rather than
    // grow the list undo keeps, which would allocate in the collector (review T5).
    // Method: mark a table of room for eight keys, two a second, and intern three new keys.
    let mut interner = Interner::<u64>::new(InternerRoom {
        count_max: 8,
        marked_max: 2,
    });
    interner.mark();
    interner.intern(1);
    interner.intern(2);

    let third = interner.intern(3);

    assert_eq!(third, Interned::Full);
}

#[test]
fn undo_forgets_the_keys_since_the_mark_and_keeps_the_rest() {
    // Goal: after a second whose write failed, the table is as it was before that second, so
    // the next second's numbers follow the file's.
    // Method: intern keys that collide in a small table, mark, intern more, undo, and compare
    // every lookup and the next number with a table that never saw the undone keys.
    let mut interner = Interner::<u64>::new(InternerRoom {
        count_max: 4,
        marked_max: 4,
    });
    let [first, second, third, fourth, fifth] = [1, 2, 3, 4, 5].map(|key| key << 40);
    interner.intern(first);
    interner.intern(second);

    interner.mark();
    interner.intern(third);
    interner.intern(fourth);
    interner.undo();

    assert_eq!(interner.intern(first), Interned::Known(0));
    assert_eq!(interner.intern(second), Interned::Known(1));
    assert_eq!(interner.intern(fifth), Interned::New(2));
    assert_eq!(interner.intern(third), Interned::New(3));
}

#[test]
fn clear_forgets_every_key_and_numbers_from_zero() {
    // Goal: a new file's table numbers its processes from zero, whatever the last file named.
    // Method: intern keys that collide, clear, and intern one of them and a new one.
    let mut interner = Interner::<u64>::new(InternerRoom {
        count_max: 4,
        marked_max: 4,
    });
    for key in [1, 9, 17] {
        interner.intern(key);
    }

    interner.clear();

    assert_eq!(interner.count(), 0);
    assert_eq!(interner.intern(17), Interned::New(0));
    assert_eq!(interner.intern(1), Interned::New(1));
}
