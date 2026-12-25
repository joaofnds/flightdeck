use objc2_core_foundation::CFData;
use objc2_core_graphics::{CGDataProvider, CGImage, kCGColorSpaceSRGB};

use super::super::content::tests::{minute, panel_of};
use super::super::content::{Strip, Times, View};
use super::*;
use crate::live_plot::Look;
use crate::live_plot::time::seconds_f64;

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
    let mut line = serde_json::json!({"name": "Busy", "color": "#4080c0", "values": values});
    line.as_object_mut()
        .unwrap()
        .extend(look.as_object().unwrap().clone());
    draw_panel(&serde_json::json!({
        "id": "live-cpu", "title": "CPU", "unit": "%",
        "lines": [line],
    }))
}

/// Draws a stack of Apps on the chart of `draw`, the lowest first, each in its own color.
fn draw_stack(apps: &[(&str, [Option<f32>; 60])]) -> Pixels4 {
    let lines: Vec<_> = apps
        .iter()
        .map(|(color, values)| {
            serde_json::json!({"name": color, "color": color, "values": values.as_slice()})
        })
        .collect();
    draw_panel(&serde_json::json!({
        "id": "live-cpu", "title": "CPU", "unit": "%", "stack": true,
        "lines": lines,
    }))
}

/// Draws a panel of 60 readings a line.
fn draw_panel(panel: &serde_json::Value) -> Pixels4 {
    let content = minute(&panel_of(panel), Look::Mini);

    let image = image(plot_picture(&content, None, &spaces()));

    assert_eq!(CGImage::width(Some(&image)), 248);
    assert_eq!(CGImage::height(Some(&image)), 200);
    read(&image, 2)
}

fn spaces() -> Spaces {
    // SAFETY: Core Graphics exports the name for the life of the process.
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).unwrap();
    Spaces {
        colors: space.clone(),
        pixels: space,
    }
}

fn image(bitmap: Option<Bitmap>) -> CFRetained<CGImage> {
    match bitmap.unwrap().layer_picture() {
        Some(Image::Layer(image)) => image,
        _ => panic!("a bitmap gives its picture to a layer"),
    }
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
fn a_steady_line_stands_at_its_height_over_an_even_area() {
    // Goal: the picture places a value where the window's drawing does. Method: draw a steady 50
    // on a scale of 0 to 100, then read above the line, on it and below it.
    let picture = draw(&[Some(50.0); 60], &serde_json::json!({"fill": 0.4}));

    assert_eq!(picture.at(60, 40), EMPTY);
    assert_eq!(picture.at(60, 50), [0xc0, 0x80, 0x40, 0xff]);
    let below = picture.at(60, 60)[3];
    let lower = picture.at(60, 90)[3];
    assert_eq!(below, lower);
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
fn a_reading_alone_draws_wide_enough_to_be_found() {
    // Goal: a process that ran for a second in a long range is no speck. Method: read one second,
    // which ends 62 points along and is two wide, and look for its area four points back and no
    // further.
    let mut values = [None; 60];
    values[30] = Some(50.0);

    let picture = draw(&values, &serde_json::json!({"fill": 0.4}));

    let filled: Vec<_> = (0..120).filter(|x| picture.at(*x, 75) != EMPTY).collect();
    assert_eq!(filled, [58, 59, 60, 61]);
}

#[test]
fn a_line_starts_where_its_first_second_does() {
    // Goal: the second after a gap doesn't look missing too. Method: read from the thirtieth second
    // on, which begins 60 points along.
    let mut values = [Some(50.0); 60];
    values[..30].fill(None);

    let picture = draw(&values, &serde_json::json!({"fill": 0.4}));

    assert_eq!(picture.at(59, 75), EMPTY);
    assert_ne!(picture.at(60, 75), EMPTY);
}

#[test]
fn a_zero_draws_a_line_along_the_bottom() {
    // Goal: a measured zero looks unlike a missing reading. Method: draw zeros and read the
    // plot's last row.
    let picture = draw(&[Some(0.0); 60], &serde_json::json!({}));

    assert!(picture.at(60, 99)[3] > 0);
    assert_eq!(picture.at(60, 50), EMPTY);
}

const LOW: (&str, [u8; 4]) = ("#c04040", [0x40, 0x40, 0xc0, 0xff]);
const MIDDLE: (&str, [u8; 4]) = ("#40c040", [0x40, 0xc0, 0x40, 0xff]);
const HIGH: (&str, [u8; 4]) = ("#4040c0", [0xc0, 0x40, 0x40, 0xff]);

#[test]
fn a_stack_shows_each_app_between_the_one_below_and_its_own_top() {
    // Goal: every App's color fills its own reading's height and no more. Method: stack 20, 30
    // and 10 on a scale of 0 to 100, then read the middle of each layer and above them all.
    let picture = draw_stack(&[
        (LOW.0, [Some(20.0); 60]),
        (MIDDLE.0, [Some(30.0); 60]),
        (HIGH.0, [Some(10.0); 60]),
    ]);

    assert_eq!(picture.at(60, 90), LOW.1);
    assert_eq!(picture.at(60, 65), MIDDLE.1);
    assert_eq!(picture.at(60, 45), HIGH.1);
    assert_eq!(picture.at(60, 30), EMPTY);
}

#[test]
fn a_thin_line_parts_each_app_from_the_next() {
    // Goal: two Apps of like colors stay apart. Method: stack 20 and 30, and look for ink darker
    // than both colors where they meet and none a point away from there.
    let picture = draw_stack(&[(LOW.0, [Some(20.0); 60]), (MIDDLE.0, [Some(30.0); 60])]);

    let red_and_green = |y| {
        let [_, green, red, _] = picture.at(60, y);
        u16::from(green) + u16::from(red)
    };
    let plain = red_and_green(90);
    assert_eq!(red_and_green(65), plain);
    assert!((79..=80).any(|y| red_and_green(y) < plain - 0x20));
    assert_eq!(red_and_green(78), plain);
    assert_eq!(red_and_green(81), plain);
}

#[test]
fn the_app_above_one_that_ended_does_not_take_its_place() {
    // Goal: where an App ends, the one above settles onto the floor by its next point and never
    // draws the room it settles through as its own. Method: end the lower App after half a
    // minute, 60 points along, and read below the upper one before the end, halfway to that
    // point and after it.
    let mut ended = [Some(40.0); 60];
    ended[30..].fill(None);

    let picture = draw_stack(&[(LOW.0, ended), (HIGH.0, [Some(20.0); 60])]);

    assert_eq!(picture.at(30, 90), LOW.1);
    assert_eq!(picture.at(62, 75), HIGH.1);
    assert_eq!(picture.at(62, 90), EMPTY);
    assert_eq!(picture.at(90, 90), HIGH.1);
}

#[test]
fn every_app_of_a_whole_stack_reaches_down_to_its_floor() {
    // Goal: a stack's picture follows each edge between two Apps once, which halves its cost.
    // Method: stack three Apps of uneven readings, none missing, and ask whose base each reaches.
    let uneven = |app: u8| {
        let readings = (0..60_u8).map(|second| Some(f32::from(second) / (f32::from(app) + 1.3)));
        readings.collect::<Vec<_>>()
    };
    let lines: Vec<_> = (0..3)
        .map(|app| serde_json::json!({"name": "App", "color": LOW.0, "values": uneven(app)}))
        .collect();

    let content = minute(
        &panel_of(&serde_json::json!({
            "id": "live-cpu", "title": "CPU", "unit": "%", "stack": true, "lines": lines,
        })),
        Look::Mini,
    );
    let layers: Vec<Drawn> = content
        .traces
        .iter()
        .map(|trace| (trace.look, trace.points(&content)))
        .collect();
    let bases = stack_bases(&layers.iter().collect::<Vec<_>>());

    assert_eq!(bases, [0, 0, 0]);
}

#[test]
fn a_time_label_stands_centered_on_its_second() {
    // Goal: a label reads under the grid line of its second. Method: draw one label halfway along
    // the minute, then find the columns with ink.
    let panel = panel_of(&serde_json::json!({
        "id": "live-cpu", "title": "CPU", "unit": "%", "lines": [],
    }));
    let mut content = minute(&panel, Look::Page);
    content.labels = vec![(1030, "16:40:30".into())];

    let image = image(labels_picture(&content, &spaces()));

    let height = CGImage::height(Some(&image)) / 2;
    let width = CGImage::width(Some(&image)) / 2;
    let picture = read(&image, 0);
    let inked: Vec<usize> = (0..width)
        .filter(|x| (0..height).any(|y| picture.at(*x, y)[3] > 0))
        .collect();
    let [first, last] = [inked[0], inked[inked.len() - 1]];
    let center = f32::from(content.strip.for_labels().x(1030));
    let center = center.round().to_usize().unwrap();
    assert!(first < center, "{first}");
    assert!(
        (first + last).abs_diff(center * 2) <= 2,
        "{first} to {last}"
    );
}

#[test]
fn the_window_draws_a_picture_in_the_colors_a_layer_does() {
    // Goal: a chart looks the same when the window takes it over from its layer. Method: read one
    // pixel of an area that shows half of what lies under it, as each of the two gets it.
    let panel = panel_of(&serde_json::json!({
        "id": "live-cpu", "title": "CPU", "unit": "%",
        "lines": [{"name": "Busy", "color": "#4080c0", "values": vec![50.0; 60], "fill": 0.5}],
    }));
    let bitmap = plot_picture(&minute(&panel, Look::Mini), None, &spaces()).unwrap();

    let layer = read(&image(Some(bitmap)), 2).at(60, 75);
    let bitmap = plot_picture(&minute(&panel, Look::Mini), None, &spaces()).unwrap();
    let Some(Image::Window(window)) = bitmap.window_picture() else {
        panic!("a bitmap gives its picture to the window");
    };
    let start = (75 * 2 * bitmap.width + 62 * 2) * 4;
    let window = &window.as_bytes(0).unwrap()[start..start + 4];

    // The layer's colors are multiplied by the opacity, and the window's are not.
    assert_eq!(layer[3], window[3]);
    for channel in 0..3 {
        let shown = u16::from(window[channel]) * u16::from(window[3]) / 255;
        assert!(shown.abs_diff(u16::from(layer[channel])) <= 1);
    }
    assert!(window[0].abs_diff(0xc0) <= 1);
}

/// The color of an App in the pictures below, its first second and the one it ends before.
type Ran = (&'static str, usize, usize);

/// A chart that moves on, two pixels a point.
struct Moving<'a> {
    ran: &'a [Ran],
    /// Whether the Apps stand on each other, the lowest first, or have a line each.
    stacked: bool,
    /// The seconds of its minute without a reading.
    missed: &'a [usize],
    pixels_per_second: f64,
}

/// What `chart` draws of the twenty seconds up to the second `read` of its minute.
fn moving(chart: &Moving, read: u64) -> Content {
    let values = |place: u16, start: usize, end: usize| {
        let reading = |second: u16| f32::from(second * (place * 6 + 7) % 23) + 1.0;
        let readings = (0..60_u16).map(|second| Some(reading(second)));
        let mut readings: Vec<Option<f32>> = readings.collect();
        readings[..start].fill(None);
        readings[end..].fill(None);
        for second in chart.missed {
            readings[*second] = None;
        }
        readings
    };
    let apps = (0..).zip(chart.ran).map(|(place, (color, start, end))| {
        serde_json::json!({
            "name": color, "color": color, "values": values(place, *start, *end),
        })
    });
    let panel = panel_of(&serde_json::json!({
        "id": "live-cpu", "title": "CPU", "unit": "%", "stack": chart.stacked, "fill": 0.4,
        "lines": apps.collect::<Vec<_>>(),
    }));

    let read = 1000 + read;
    let seconds = seconds_f64(read) - 20.0..seconds_f64(read);
    let strip = Strip::around(&seconds, (chart.pixels_per_second, px(100.0), 2.0));
    let view = View { seconds, read };
    let times = Times {
        every_seconds: 10,
        stand: false,
    };
    Content::of((&panel, Look::Page), (strip, &view), times)
}

/// Moves a `chart` of `moving` on for thirty readings, each picture keeping what it can of the
/// last, and gives how many colors of its pixels in view part by more than `least` from those of a
/// whole drawing, at the reading with the most.
fn moving_parted(chart: &Moving, least: u8) -> usize {
    let spaces = spaces();
    let mut print: Option<Print> = None;
    let mut most = 0;
    for read in 25..55 {
        let content = Rc::new(moving(chart, read));
        let kept = print
            .as_ref()
            .and_then(|print| plot_picture_kept(&content, print));
        assert_eq!(kept.is_some(), print.is_some());

        let bitmap = plot_picture(&content, print.as_ref(), &spaces);
        let whole = plot_picture(&content, None, &spaces);
        let [shown, whole] = [&bitmap, &whole].map(|bitmap| {
            let Some(Image::Layer(picture)) = bitmap.as_ref().unwrap().layer_picture() else {
                panic!("a bitmap gives its picture to a layer");
            };
            self::read(&picture, 0)
        });
        assert_eq!(shown.row, whole.row);
        // The first pixels lie left of what the plot shows.
        let rows = shown
            .bytes
            .chunks(shown.row)
            .zip(whole.bytes.chunks(shown.row));
        let colors = rows.flat_map(|(shown, whole)| shown[16..].iter().zip(&whole[16..]));
        let parted = colors.filter(|(shown, whole)| shown.abs_diff(**whole) > least);
        most = most.max(parted.count());
        print = bitmap.map(|bitmap| Print { content, bitmap });
    }
    most
}

/// Three Apps that ran all of the minute.
const RAN: [Ran; 3] = [("#c04040", 0, 60), ("#40c040", 0, 60), ("#4040c0", 0, 60)];

#[test]
fn a_picture_that_keeps_the_last_one_shows_what_one_drawn_whole_does() {
    // Goal: a chart that moved on for a while looks as it would drawn afresh, whether its points
    // stand far apart or close, with a reading alone between two missed ones. Core Graphics rounds
    // a pixel or two by where a curve's path starts, so two steps of 255 count as the same.
    let far: [usize; 0] = [];
    let close = [28, 30, 31, 33, 40, 42, 44];
    for stacked in [true, false] {
        for (missed, pixels_per_second) in [(&far[..], 11.3), (&close[..], 1.7)] {
            let chart = Moving {
                ran: &RAN,
                stacked,
                missed,
                pixels_per_second,
            };

            let parted = moving_parted(&chart, 2);

            assert_eq!(parted, 0, "{stacked} {pixels_per_second}");
        }
    }
}

#[test]
fn a_picture_keeps_the_last_one_while_apps_start_and_end() {
    // Goal: the same as Apps start, end and leave the view. A whole drawing then blends the edges
    // of the layers around them another way over all of their length, and lets the grid through
    // between two, a pixel tall. The picture that keeps the last one leaves the seconds in view as
    // they were, so a few hundred of 200,000 colors part.
    let ran = [
        ("#c04040", 0, 60),
        ("#40c040", 22, 31),
        ("#4040c0", 0, 27),
        ("#c0c040", 33, 60),
        ("#40c0c0", 0, 60),
    ];
    let chart = Moving {
        ran: &ran,
        stacked: true,
        missed: &[],
        pixels_per_second: 11.3,
    };

    let parted = moving_parted(&chart, 40);

    assert!(parted < 400, "{parted}");
}
