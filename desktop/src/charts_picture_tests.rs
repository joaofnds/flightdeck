use objc2_core_foundation::CFData;
use objc2_core_graphics::{CGDataProvider, CGImage, kCGColorSpaceDisplayP3, kCGColorSpaceSRGB};

use super::super::content::tests::{minute, panel_of};
use super::super::content::{Strip, View};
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

    let image = image(plot_picture(&content, None, &spaces().drawing));

    assert_eq!(CGImage::width(Some(&image)), 248);
    assert_eq!(CGImage::height(Some(&image)), 200);
    read(&image, 2)
}

pub(crate) fn spaces() -> Spaces {
    // SAFETY: Core Graphics exports the name for the life of the process.
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).unwrap();
    Spaces::new(space.clone(), space).unwrap()
}

fn image(bitmap: Option<Bitmap>) -> LayerPicture {
    bitmap.unwrap().layer_picture().unwrap()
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

    let red_and_green = |y| red_and_green(&picture, 60, y);
    let plain = red_and_green(90);
    assert_eq!(red_and_green(65), plain);
    assert!((79..=80).any(|y| red_and_green(y) < plain - 0x20));
    assert_eq!(red_and_green(78), plain);
    assert_eq!(red_and_green(81), plain);
}

/// How much darker than the colors of two Apps the ink is where the lower one, which reads `lower`,
/// meets one of 30 above it, at each point of the plot from one side to the other.
fn stack_ink(lower: &[Option<f32>; 60]) -> Vec<u16> {
    let picture = draw_stack(&[(LOW.0, *lower), (MIDDLE.0, [Some(30.0); 60])]);
    // Both colors have as much red and green, so only a line has less.
    let darkest = |x| (75..100).map(|y| red_and_green(&picture, x, y)).min();
    (4..116)
        .map(|x| 0x100 - darkest(x).unwrap().min(0x100))
        .collect()
}

fn red_and_green(picture: &Pixels4, x: usize, y: usize) -> u16 {
    let [_, green, red, _] = picture.at(x, y);
    u16::from(green) + u16::from(red)
}

#[test]
fn the_line_over_an_app_never_breaks_into_dashes() {
    // Goal: an App that keeps close to one low reading has no line that comes and goes along it.
    // Method: stack 30 on an App that reads two and a half and three and a half for fifteen seconds
    // in turn, then on one of 20, and look for a line at every point, fainter along the first.
    let low = std::array::from_fn(|second| Some(if second / 15 % 2 == 0 { 2.5 } else { 3.5 }));

    let (low, tall) = (stack_ink(&low), stack_ink(&[Some(20.0); 60]));

    assert!(low.iter().all(|ink| *ink > 0), "{low:?}");
    assert!(low.iter().max() < tall.iter().min(), "{low:?} {tall:?}");
}

#[test]
fn an_app_too_thin_for_a_line_takes_none_from_the_one_below() {
    // Goal: the line over an App stays while Apps that do next to nothing stand on it. Method:
    // stack an App of a half and then one of 30 on one of 20, and look for the line of the lowest.
    let picture = draw_stack(&[
        (LOW.0, [Some(20.0); 60]),
        (MIDDLE.0, [Some(0.5); 60]),
        (LOW.0, [Some(30.0); 60]),
    ]);

    assert!((79..=80).any(|y| red_and_green(&picture, 60, y) < 0x100 - 0x20));
}

#[test]
fn no_line_stands_over_an_app_thinner_than_it_would_take() {
    // Goal: a stack of many small Apps shows their colors, not lines. Method: stack 30 on an App
    // that reads 20, then one and a half, then 20 again, and look for ink darker than both while
    // it is thin.
    let mut thins = [Some(20.0); 60];
    thins[20..40].fill(Some(1.5));

    let ink = stack_ink(&thins);

    // The first stands four points along and a second takes two.
    assert_eq!(ink[40..70], [0; 30]);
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
    // Goal: a label reads under the grid line of its second. Method: draw one, then find the
    // columns with ink from where it is placed for a second halfway along the minute.
    let panel = panel_of(&serde_json::json!({
        "id": "live-cpu", "title": "CPU", "unit": "%", "lines": [],
    }));
    let strip = minute(&panel, Look::Page).strip;

    let image = image(label_picture("16:40:30", strip.scale, &spaces().drawing));

    let [width, height] = [CGImage::width(Some(&image)), CGImage::height(Some(&image))];
    let picture = read(&image, 0);
    let inked: Vec<usize> = (0..width / 2)
        .filter(|x| (0..height / 2).any(|y| picture.at(*x, y)[3] > 0))
        .collect();
    let [first, last] = [inked[0], inked[inked.len() - 1]].map(|column| column.to_f64().unwrap());
    let middle = strip.centered(1030, width) + first + last + 1.0;
    assert!(first < last);
    assert!(
        (middle - 1030.0 * strip.pixels_per_second).abs() <= 3.0,
        "{middle}"
    );
}

#[test]
fn the_window_shows_a_picture_drawn_for_a_wide_color_screen_in_the_apps_own_colors() {
    // Goal: a chart looks the same when the window takes it over from its layer. Method: draw an
    // area that shows half of what lies under it in Display P3, whose blue the app's own is a paler
    // one of, and read a pixel of it and a clear one as the window gets them.
    let panel = panel_of(&serde_json::json!({
        "id": "live-cpu", "title": "CPU", "unit": "%",
        "lines": [{"name": "Busy", "color": "#4080c0", "values": vec![50.0; 60], "fill": 0.5}],
    }));
    // SAFETY: Core Graphics exports both names for the life of the process.
    let names = unsafe { [kCGColorSpaceSRGB, kCGColorSpaceDisplayP3] };
    let [own, screen] = names.map(|name| CGColorSpace::with_name(Some(name)).unwrap());
    let spaces = Spaces::new(own, screen).unwrap();
    let bitmap = plot_picture(&minute(&panel, Look::Mini), None, &spaces.drawing).unwrap();

    let window = bitmap.window_picture(&spaces).unwrap();

    let window = Pixels4 {
        bytes: window.as_bytes(0).unwrap().to_vec(),
        row: bitmap.width * 4,
        scale: 2,
        lead: 2,
    };
    let [blue, green, red, opacity] = window.at(60, 75);
    assert_eq!(opacity, 128);
    for (shown, own) in [(blue, 0xc0), (green, 0x80), (red, 0x40_u8)] {
        assert!(shown.abs_diff(own) <= 2, "{shown} for {own}");
    }
    assert_eq!(window.at(60, 25), EMPTY);
    let layer = read(&bitmap.layer_picture().unwrap(), 2).at(60, 75);
    assert_eq!(layer[3], opacity);
    // Half of red, which Display P3 needs more of for the same color.
    assert!(layer[2] > 0x40 / 2 + 4, "{layer:?}");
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
    Content::of((&panel, Look::Page), (strip, &view), 10)
}

/// Moves a `chart` of `moving` on for thirty readings, each picture keeping what it can of the
/// last, and gives how many colors of its pixels in view part by more than `least` from those of a
/// whole drawing, at the reading with the most.
fn moving_parted(chart: &Moving, least: u8) -> usize {
    let spaces = spaces();
    let mut before: Option<(Content, Bitmap)> = None;
    let mut most = 0;
    for read in 25..55 {
        let content = moving(chart, read);
        let last_print = before.as_ref().map(|(content, bitmap)| (content, bitmap));
        let kept = last_print.and_then(|last| plot_picture_kept(&content, last));
        assert_eq!(kept.is_some(), last_print.is_some());

        let bitmap = plot_picture(&content, last_print, &spaces.drawing);
        let whole = plot_picture(&content, None, &spaces.drawing);
        let [shown, whole] = [&bitmap, &whole].map(|bitmap| {
            let picture = bitmap.as_ref().unwrap().layer_picture().unwrap();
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
        before = bitmap.map(|bitmap| (content, bitmap));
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

/// Five Apps of a stack that start and end while `moving` shows it.
const RAN_IN_PART: [Ran; 5] = [
    ("#c04040", 0, 60),
    ("#40c040", 22, 31),
    ("#4040c0", 0, 27),
    ("#c0c040", 33, 60),
    ("#40c0c0", 0, 60),
];

#[test]
fn a_picture_drawn_in_bands_shows_what_one_drawn_in_one_does() {
    // Goal: no seam shows where two threads drew side by side, whether Apps start and end beside
    // it, as layers or as lines. Core Graphics rounds as in the test above. Method: draw the same
    // chart in one band and in several, the last of more columns than the first.
    for (stacked, missed) in [(true, &[][..]), (false, &[]), (true, &[30, 31, 40])] {
        let chart = Moving {
            ran: &RAN_IN_PART,
            stacked,
            missed,
            pixels_per_second: 11.3,
        };
        let content = moving(&chart, 40);

        let [one, bands] = [1, 7].map(|bands| {
            let bitmap = plot_picture_banded(&content, bands, &spaces().drawing);
            read(&image(bitmap), 0).bytes
        });

        assert_eq!(one.len(), bands.len());
        let parted = one.iter().zip(&bands);
        let parted = parted.filter(|(one, bands)| one.abs_diff(**bands) > 2);
        assert_eq!(parted.count(), 0, "{stacked} {missed:?}");
    }
}

#[test]
fn a_picture_keeps_the_last_one_while_apps_start_and_end() {
    // Goal: the same as Apps start, end and leave the view. A whole drawing then blends the edges
    // of the layers around them another way over all of their length, and lets the grid through
    // between two, a pixel tall. The picture that keeps the last one leaves the seconds in view as
    // they were, so a few hundred of 200,000 colors part.
    let chart = Moving {
        ran: &RAN_IN_PART,
        stacked: true,
        missed: &[],
        pixels_per_second: 11.3,
    };

    let parted = moving_parted(&chart, 40);

    assert!(parted < 400, "{parted}");
}
