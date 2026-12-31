use gpui::px;

use super::{Order, columns, rows};

const KINDS: Order = Order::Down {
    kinds: 3,
    of_a_kind_max: 9,
};

#[test]
fn a_wide_module_keeps_each_kind_of_fact_in_a_column_of_its_own() {
    // Goal: a large window neither splits the kinds nor leaves a hole where a column would stand,
    // and a list of many small readings takes all the room there is.
    // Method: count the columns of both kinds of list in a narrow, a middling and a wide module.
    let counted = |order| [300.0, 700.0, 1_460.0].map(|width| columns(px(width), 205.0, order));

    assert_eq!(counted(KINDS), [1, 3, 3]);
    assert_eq!(counted(Order::Across), [1, 3, 6]);
}

#[test]
fn a_kind_with_fewer_facts_moves_none_of_the_others() {
    // Goal: a Mac without fans or a battery has its memory under its memory, as any Mac.
    // Method: count the rows of 25 facts and of 20 in a column for each kind, and in fewer.
    let counted = |columns| [25, 20].map(|facts| rows(facts, columns, KINDS));

    assert_eq!(counted(3), [9, 9]);
    assert_eq!(counted(2), [13, 10]);
    assert_eq!(counted(1), [25, 20]);
}
