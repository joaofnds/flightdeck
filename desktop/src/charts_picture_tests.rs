use gpui::{px, size};
use objc2_core_foundation::CFData;
use objc2_core_graphics::{CGDataProvider, kCGColorSpaceSRGB};

use super::*;
use crate::chart_axes::TimeWindow;

/// The pixels of a picture, each as blue, green, red and opacity.
struct Pixels4 {
    bytes: Vec<u8>,
    row: usize,
    scale: usize,
    lead: usize,
}

impl Pixels4 {
    /// The pixel at `x` and `y` points from the plot's top left corner.
    fn at(&self, x: usize, y: usize) -> [u8; 4] {
        let start = y * self.scale * self.row + (x + self.lead) * self.scale * 4;
        self.bytes[start..start + 4].try_into().unwrap()
    }
}

/// Draws a minute's chart 120 points wide and 100 tall, two points a second on a scale of 0 to
/// 100, where `values` are the readings from its first second on.
fn draw(values: &[Option<f32>], look: &serde_json::Value) -> Pixels4 {
    let window = TimeWindow {
        first: 1000,
        span: 60,
    };
    let mut line = serde_json::json!({"name": "Busy", "color": "#4080c0", "values": values});
    line.as_object_mut()
        .unwrap()
        .extend(look.as_object().unwrap().clone());
    let mut panel: Panel = serde_json::from_value(serde_json::json!({
        "id": "live-cpu", "kind": "line", "title": "CPU", "unit": "%",
        "minimum": 0.0, "maximum": 100.0, "lines": [line],
    }))
    .unwrap();
    panel.window = Some(window);
    panel.positions = Some(
        (0..values.len())
            .map(|second| (crate::charts::number(second) + 0.5) / 60.0)
            .collect(),
    );
    let inspection = Inspection {
        lower: 0,
        selected: values.len() - 1,
        upper: values.len() - 1,
    };
    let edge = LeftEdge::default();
    let scales = crate::charts::scales(&panel, inspection, &[], &edge, None);
    let canvas = Canvas {
        plot: size(px(120.0), px(100.0)),
        lead: px(4.0),
        scale: 2.0,
    };
    // SAFETY: Core Graphics exports the name for the life of the process.
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).unwrap();
    let spaces = Spaces {
        colors: space.clone(),
        pixels: space,
    };
    let subject = Subject {
        panel: &panel,
        inspection,
        hidden: &[],
        edge: &edge,
        scales: &scales,
        grid: &[],
    };

    let image = picture(&subject, canvas, &spaces).unwrap();

    assert_eq!(CGImage::width(Some(&image)), 248);
    assert_eq!(CGImage::height(Some(&image)), 200);
    read(&image, 4)
}

/// Copies out the pixels of a picture drawn at two a point with `lead` points before its plot.
fn read(image: &CGImage, lead: usize) -> Pixels4 {
    let provider = CGImage::data_provider(Some(image)).unwrap();
    let data: CFRetained<CFData> = CGDataProvider::data(Some(&provider)).unwrap();
    Pixels4 {
        bytes: data.to_vec(),
        row: CGImage::bytes_per_row(Some(image)),
        scale: 2,
        lead,
    }
}

const EMPTY: [u8; 4] = [0; 4];

#[test]
fn a_steady_line_stands_at_its_height_over_a_fading_area() {
    // Goal: the picture places a value where the window's drawing does. Method: draw a steady 50
    // on a scale of 0 to 100, then read above the line, on it and below it.
    let picture = draw(&[Some(50.0); 60], &serde_json::json!({"fill": 0.4}));

    assert_eq!(picture.at(60, 40), EMPTY);
    assert_eq!(picture.at(60, 50), [0xc0, 0x80, 0x40, 0xff]);
    let below = picture.at(60, 60)[3];
    let lower = picture.at(60, 90)[3];
    assert!(below > lower, "{below} fades to {lower}");
    assert!(lower > 0);
}

#[test]
fn a_missing_reading_leaves_a_gap_and_no_zero() {
    // Goal: seconds nobody read show neither a line nor an area, at any height. Method: leave
    // ten seconds out of a steady 50 and read down the middle of them.
    let mut values = [Some(50.0); 60];
    values[25..35].fill(None);

    let picture = draw(&values, &serde_json::json!({"fill": 0.4}));

    assert!((0..100).all(|y| picture.at(60, y) == EMPTY));
    assert_eq!(picture.at(30, 50), [0xc0, 0x80, 0x40, 0xff]);
}

#[test]
fn a_zero_draws_a_line_along_the_bottom() {
    // Goal: a measured zero looks unlike a missing reading. Method: draw zeros and read the
    // plot's last row.
    let picture = draw(&[Some(0.0); 60], &serde_json::json!({}));

    assert!(picture.at(60, 99)[3] > 0);
    assert_eq!(picture.at(60, 50), EMPTY);
}

#[test]
fn a_dashed_line_shows_its_gaps() {
    // Goal: a dashed line keeps its pattern of six points on and four off. Method: draw one
    // steady dashed line and count the points of ten in a row that it covers.
    let picture = draw(&[Some(50.0); 60], &serde_json::json!({"dashed": true}));

    let covered = (50..60).filter(|&x| picture.at(x, 50)[3] > 127).count();
    assert_eq!(covered, 6);
}

#[test]
fn a_time_label_stands_centered_on_its_second() {
    // Goal: a label reads under the grid line of its second. Method: draw one label halfway
    // along a plot 120 points wide with 4 points of lead, then find the columns with ink.
    let canvas = Canvas {
        plot: size(px(120.0), px(100.0)),
        lead: px(4.0),
        scale: 2.0,
    };
    // SAFETY: Core Graphics exports the name for the life of the process.
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).unwrap();
    let spaces = Spaces {
        colors: space.clone(),
        pixels: space,
    };

    let image = labels_picture(
        (&[(0.5, "16:40:30".into())], TimeLook::PAGE),
        canvas,
        &spaces,
    )
    .unwrap();

    let margin = f32::from(LABELS_MARGIN).to_usize().unwrap();
    let height = CGImage::height(Some(&image)) / 2;
    let width = CGImage::width(Some(&image)) / 2;
    let picture = read(&image, 0);
    let inked: Vec<usize> = (0..width)
        .filter(|x| (0..height).any(|y| picture.at(*x, y)[3] > 0))
        .collect();
    let [first, last] = [inked[0], inked[inked.len() - 1]];
    let center = margin + 4 + 60;
    assert!(first < center, "{first}");
    assert!(
        (first + last).abs_diff(center * 2) <= 2,
        "{first} to {last}"
    );
}
