use super::{HEADLINE_SIZES, headline_size};

#[test]
fn a_headline_shrinks_only_as_far_as_its_line_needs() {
    // Goal: a narrow window still shows the end of a headline that names its day.
    // Method: size a headline for the line of the narrowest window and for wider and shorter ones.
    let headline = "flightdeck used the processor most at 23:50:00 on 30 Dec";
    let [large, middle, small] = HEADLINE_SIZES;

    let sizes = [660.0, 540.0, 450.0, 400.0].map(|room| headline_size(headline, room));

    assert_eq!(sizes, [Some(large), Some(middle), Some(small), None]);
}
