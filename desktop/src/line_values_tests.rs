use super::LineValues;

fn five() -> LineValues {
    (0_u8..5).map(|value| Some(f32::from(value))).collect()
}

#[test]
fn a_cut_of_a_cut_draws_its_own_places() {
    // Goal: a line cut twice draws the values at the places of its second cut, counted from its
    // first.
    // Method: cut five values to the middle three, and those to their last two.
    let middle = five().cut(&(1..4));

    let last = middle.cut(&(1..3));

    assert_eq!(middle, [Some(1.0), Some(2.0), Some(3.0)]);
    assert_eq!(last, [Some(2.0), Some(3.0)]);
}

#[test]
fn a_change_to_a_cut_leaves_the_line_it_was_cut_from() {
    // Goal: lines that share their values change apart.
    // Method: cut five values to two of them and change the first of the cut.
    let whole = five();
    let mut cut = whole.cut(&(2..4));

    cut[0] = None;

    assert_eq!(cut, [None, Some(3.0)]);
    assert_eq!(whole, five());
}

#[test]
fn a_cut_holds_no_values_of_its_own() {
    // Goal: a chart cut to its range takes no memory for the values of its lines again.
    // Method: cut five values and find both at one place in memory.
    let whole = five();

    let cut = whole.cut(&(2..4));

    assert_eq!(whole[2..].as_ptr(), cut.as_ptr());
}
