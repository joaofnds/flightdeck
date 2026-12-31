use super::{HEADLINE_SIZES, headline_size, sentences_whole};

#[test]
fn a_headline_shrinks_only_as_far_as_its_line_needs() {
    // Goal: a narrow window still shows the end of a headline that names its day.
    // Method: size a headline 30 times as wide as its letters are tall for four lines.
    let wide = |size: f32| 30.0 * size;
    let [large, middle, small] = HEADLINE_SIZES;

    let sizes = [660.0, 540.0, 450.0, 400.0].map(|room| headline_size(room, wide));

    assert_eq!(sizes, [Some(large), Some(middle), Some(small), None]);
}

#[test]
fn a_sentence_too_long_for_its_line_gives_way_to_the_next() {
    // Goal: no sentence of Simple ends in the middle of a word while the next would stand whole.
    // Method: put a long sentence before a short one in a wide line, a narrow one, and one too
    // narrow for either.
    let long = "It is the part of macOS that runs the hardware and shares it among programs.";
    let sentences = [long, "It moved 28% of the data."].map(String::from);
    let [first, second] = &sentences;
    let wide = |text: &str| if text == long { 500.0 } else { 160.0 };

    let shown = [500.0, 499.0, 159.0].map(|room| sentences_whole(&sentences, room, wide));

    assert_eq!(shown, [vec![first, second], vec![second], vec![first]]);
}
