use gpui::px;

use super::{Order, columns};

#[test]
fn a_wide_module_keeps_each_kind_of_fact_in_a_column_of_its_own() {
    // Goal: a large window neither splits the kinds nor leaves a hole where a column would stand,
    // and a list of many small readings takes all the room there is.
    // Method: count the columns of both kinds of list in a narrow, a middling and a wide module.
    let counted = |order| [300.0, 700.0, 1_460.0].map(|width| columns(px(width), 205.0, order));

    assert_eq!(counted(Order::Down(3)), [1, 3, 3]);
    assert_eq!(counted(Order::Across), [1, 3, 6]);
}
