use super::{Interned, Interner};

#[test]
fn numbers_keys_in_the_order_it_meets_them() {
    // Goal: a file's table numbers each process once, in the order the file first names it.
    // Method: intern three keys, one twice.
    let mut interner = Interner::new(8, 8, 0_u64);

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
    let mut interner = Interner::new(2, 8, 0_u64);
    interner.intern(1);
    interner.intern(2);

    assert_eq!(interner.intern(3), Interned::Full);
    assert_eq!(interner.intern(3), Interned::Full);
}

#[test]
fn undo_forgets_the_keys_since_the_mark_and_keeps_the_rest() {
    // Goal: after a second whose write failed, the table is as it was before that second, so
    // the next second's numbers follow the file's.
    // Method: intern keys that collide in a small table, mark, intern more, undo, and compare
    // every lookup and the next number with a table that never saw the undone keys.
    let mut interner = Interner::new(4, 4, (0_u64, 0_i32));
    for key in [(1, 0), (9, 0)] {
        interner.intern(key);
    }

    interner.mark();
    interner.intern((17, 0));
    interner.intern((1, 1));
    interner.undo();

    assert_eq!(interner.intern((1, 0)), Interned::Known(0));
    assert_eq!(interner.intern((9, 0)), Interned::Known(1));
    assert_eq!(interner.intern((25, 0)), Interned::New(2));
    assert_eq!(interner.intern((17, 0)), Interned::New(3));
}
