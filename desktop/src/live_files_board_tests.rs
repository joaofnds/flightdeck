use std::fmt::Write;

use recording_files::level::Level;
use recording_files::lines::Line;
use recording_files::read::{By, Points, Question, Reader, Stretch};

use super::{
    AppKeyed, BoardColors, COLORS, KeyKind, Layer, QUIET_COLORS, RangeRead, SizesKept,
    board_ranked, points_drawn,
};
use crate::charts;
use crate::contrast_tests::{GRAPHIC_RATIO, contrast};
use crate::live_board::ink;
use crate::live_board_ids as id;
use crate::live_graphs::shipped;
use crate::live_projection::files_projection::tests::recording_path;

fn app(name: &str) -> AppKeyed {
    (KeyKind::Bundle, name.as_bytes().to_vec())
}

/// As many Apps as there are full colors.
fn apps() -> Vec<AppKeyed> {
    (0..COLORS.len())
        .map(|index| app(&index.to_string()))
        .collect()
}

/// A stack of `apps`, each as large as the next.
fn stack(apps: &[AppKeyed]) -> Vec<Layer> {
    let layers = apps.iter().map(|app| Layer {
        share: 0.01,
        ..Layer::alone(app)
    });
    layers.collect()
}

fn colors_of(colors: &BoardColors, apps: &[AppKeyed]) -> Vec<Option<&'static str>> {
    let apps = apps.iter();
    apps.map(|(kind, key)| colors.color((*kind, key))).collect()
}

/// How far apart two colors look, as the distance between them in Oklab, where the darkest and the
/// lightest are 1 apart.
fn distance(first: u32, second: u32) -> f64 {
    let place = |color: u32| {
        let [_, red, green, blue] = color.to_be_bytes().map(|channel| {
            let level = f64::from(channel) / 255.0;
            if level <= 0.040_45 {
                level / 12.92
            } else {
                ((level + 0.055) / 1.055).powf(2.4)
            }
        });
        let long = (0.4122 * red + 0.5363 * green + 0.0514 * blue).cbrt();
        let middle = (0.2119 * red + 0.6807 * green + 0.1074 * blue).cbrt();
        let short = (0.0883 * red + 0.2817 * green + 0.6300 * blue).cbrt();
        [
            0.2105 * long + 0.7936 * middle - 0.0041 * short,
            1.9780 * long - 2.4286 * middle + 0.4506 * short,
            0.0259 * long + 0.7828 * middle - 0.8087 * short,
        ]
    };
    let squares = place(first).into_iter().zip(place(second));
    let squares = squares.map(|(first, second)| (first - second).powi(2));
    squares.sum::<f64>().sqrt()
}

/// How far apart the two that look most alike are, one of `first` and another of `second`.
fn closest(first: &[u32], second: &[u32]) -> f64 {
    let pairs = first.iter().enumerate().flat_map(|(place, one)| {
        let others = second.iter().enumerate();
        let others = others.filter(move |(other, _)| first != second || place != *other);
        others.map(|(_, other)| distance(*one, *other))
    });
    pairs.fold(f64::INFINITY, f64::min)
}

#[test]
fn every_app_s_color_is_found_on_a_board() {
    // Goal: a reader finds an App in a graph and in its key, whichever color it was given.
    // Method: compare each color, the quiet ones too, with the module it is drawn on.
    for color in COLORS.iter().chain(&QUIET_COLORS) {
        let ratio = contrast(charts::color(color), ink::MODULE);
        assert!(ratio >= GRAPHIC_RATIO, "{color}: {ratio}");
    }
}

#[test]
fn a_full_color_is_told_from_every_other() {
    // Goal: a reader knows an App by its full color. Method: compare each with the others and with
    // the quiet ones. Two of an earlier set were 0.072 apart.
    let full = COLORS.map(charts::color);

    let apart = closest(&full, &full);
    let from_quiet = closest(&full, &QUIET_COLORS.map(charts::color));

    assert!(apart >= 0.085, "{apart}");
    assert!(from_quiet >= 0.085, "{from_quiet}");
}

#[test]
fn a_quiet_color_is_told_from_the_next_and_from_the_gray_of_the_other_apps() {
    // Goal: two small tools that touch look like two, and neither like the Apps drawn as one.
    // Method: compare the quiet colors with each other and with that gray.
    let quiet = QUIET_COLORS.map(charts::color);

    let apart = closest(&quiet, &quiet);
    let from_gray = closest(&quiet, &[ink::OTHER_APPS]);

    assert!(apart >= 0.04, "{apart}");
    assert!(from_gray >= 0.04, "{from_gray}");
}

#[test]
fn the_apps_have_their_colors_again_once_the_one_singled_out_is_let_go() {
    // Goal: singling out an App no chart drew leaves every App with the color it had.
    // Method: fill every color, single out one more App, and let it go.
    let mut colors = BoardColors::default();
    let names = apps();
    colors.apps.give(&[stack(&names)]);
    let late = app("late");

    colors.single_out(Some(late.clone()));
    colors.apps.give(&[stack(std::slice::from_ref(&late))]);

    assert!(colors.color((late.0, &late.1)).is_some());
    assert!(colors_of(&colors, &names).iter().all(Option::is_none));

    colors.single_out(None);

    assert_eq!(colors_of(&colors, &names), COLORS.map(Some));
}

#[test]
fn an_app_has_its_color_again_in_the_next_run() {
    // Goal: no App changes color because the user quit Flightdeck, whichever leads then.
    // Method: fill every color, keep them, and have the next run draw the Apps in reverse.
    let colors = BoardColors::default();
    let names = apps();
    colors.apps.give(&[stack(&names)]);

    let next = BoardColors::of_kept(&colors.kept(), &colors.kept_sizes());
    let reversed: Vec<_> = names.iter().rev().cloned().collect();
    next.apps.give(&[stack(&reversed)]);

    assert_eq!(colors_of(&next, &names), COLORS.map(Some));
}

#[test]
fn the_file_has_the_colors_until_an_app_joins() {
    // Goal: the window tells that nothing changed since it wrote the file, that a newcomer did and
    // that a color did.
    // Method: keep the colors of bundles and programs, one with a colon in its name, compare them
    // with a file that has another color for one, then draw one that sorts among them.
    let colors = BoardColors::default();
    let programs = ["node", "a:b"].map(|name| (KeyKind::Executable, name.into()));
    let mut apps = [app("Safari"), app("Mail")].to_vec();
    apps.extend(programs);
    colors.apps.give(&[stack(&apps)]);
    let kept = colors.kept();
    let unchanged = colors.kept_is(&kept);
    let mut recolored = kept.clone();
    recolored.insert("bundle:Safari".into(), kept["bundle:Mail"].clone());
    let recolored = colors.kept_is(&recolored);

    colors.apps.give(&[stack(&[app("Notes")])]);

    assert_eq!(kept.len(), 4);
    assert!(unchanged);
    assert!(!recolored);
    assert!(!colors.kept_is(&kept));
}

#[test]
fn a_color_only_a_later_flightdeck_has_is_given_anew() {
    // Goal: going back to an older Flightdeck draws every App, each in one of its own colors.
    // Method: read a file with a kind of App, a color and a name this build does not know.
    let kept = [
        ("site:example.com", COLORS[1]),
        ("executable:node", "#123456"),
        ("rustc", COLORS[2]),
        ("bundle:Safari", COLORS[3]),
    ];
    let kept = kept.map(|(name, color)| (name.to_owned(), color.to_owned()));

    let colors = BoardColors::of_kept(&kept.into(), &SizesKept::new());
    colors.apps.give(&[stack(&[app("Mail"), app("Safari")])]);

    assert_eq!(colors.color((KeyKind::Bundle, b"Safari")), Some(COLORS[3]));
    assert_eq!(colors.color((KeyKind::Bundle, b"Mail")), Some(COLORS[0]));
    assert_eq!(colors.kept().len(), 2);
}

#[test]
fn a_large_app_of_an_earlier_set_of_colors_has_a_full_color_at_once() {
    // Goal: an update that brings new colors draws the tools the user knows as large in full ones,
    // the largest in the first, although each is small as a run first sees it.
    // Method: keep three tools in colors this build lacks, two of them large, and draw all low.
    let tools = ["node", "rustc", "cc"].map(|name| (KeyKind::Executable, name.into()));
    let names = ["executable:node", "executable:rustc", "executable:cc"].map(str::to_owned);
    let colors = ["#5b9bff", "#ff8b61", "#e6d56a"].map(str::to_owned);
    let kept = names.iter().cloned().zip(colors).collect();
    let sizes = names.iter().cloned().zip([50, 90, 2]).collect();

    let colors = BoardColors::of_kept(&kept, &sizes);
    colors.apps.give(&[stack(&tools)]);

    let given = colors_of(&colors, &tools);
    let expected = [COLORS[1], COLORS[0], QUIET_COLORS[0]];
    assert_eq!(given, expected.map(Some));
}

#[test]
fn an_app_first_drawn_in_one_place_has_that_color_in_the_other() {
    // Goal: the menu bar and the window never show one App in two colors, whichever draws it first.
    // Method: have the board beside the window's draw an App, then have the window draw another
    // before it, which would have taken the first color.
    let window = BoardColors::default();
    let beside = window.elsewhere();
    let (node, rustc) = (app("node"), app("rustc"));

    beside.apps.give(&[stack(std::slice::from_ref(&node))]);
    window.apps.give(&[stack(&[rustc.clone(), node.clone()])]);

    let both = [node, rustc];
    assert_eq!(
        colors_of(&window, &both),
        [Some(COLORS[0]), Some(COLORS[1])]
    );
    assert_eq!(colors_of(&beside, &both), colors_of(&window, &both));
}

#[test]
fn an_app_s_highest_point_is_one_the_graph_draws() {
    // Goal: work in the first second after a point ended, as every read of a long range finds,
    // makes no App as tall as if it had gone on for the whole point.
    // Method: state two minutes of one App at a tenth of a core and one more second in which
    // another takes a whole one, rank them for a graph whose points stand for a minute, and look
    // at the highest point of each.
    let first = 6_000;
    let mut text = String::new();
    for second in first..=first + 120 {
        writeln!(text, "second {second}").unwrap();
        text += "process 1 even /Applications/Even.app\nusage user_ns 100000000\n";
        if second == first + 120 {
            text += "process 2 burst /Applications/Burst.app\nusage user_ns 1000000000\n";
        }
    }
    let path = recording_path("board-highest-point");
    assert_eq!(recording_files::stated::write(&text, &path), Ok(121));
    let graphs = &shipped().graphs;
    let measure = graphs.split(id::CPU).unwrap().measure;
    let mut points = Points::new(&[]).asking(Question::new(By::App, &[measure]));
    let shown = first..first + 121;
    Reader::new()
        .read_at(&path, shown.clone(), Level::TenSeconds, &mut points)
        .unwrap();

    let read = RangeRead {
        points: &points,
        shown: &shown,
        ends: &[],
    };
    let ranks = board_ranked(read, first, (graphs, 60)).unwrap().unwrap();

    let highest = ranks.highest[&measure].iter();
    let highest: Vec<_> = highest.map(|((_, key), mean)| (key, mean)).collect();
    let [(app, mean)] = highest[..] else {
        panic!("{highest:?}");
    };
    assert_eq!(app, b"/Applications/Even.app");
    assert!((mean - 1e8).abs() < 1.0, "{mean}");
}

#[test]
fn a_range_reaches_the_highest_of_the_seconds_it_cuts_too() {
    // Goal: a warning in the last seconds of a range is what its row of states says it reached.
    // Method: state a warning in the second minute alone, and read what a range reached that ends
    // within that minute, read by the minute with its end by the second.
    let first = 6_000;
    let mut text = String::new();
    for second in first..first + 120 {
        let pressure = u64::from(second >= first + 70);
        writeln!(text, "second {second}\nreading memory_pressure {pressure}").unwrap();
    }
    let path = recording_path("board-highest-cut");
    assert_eq!(recording_files::stated::write(&text, &path), Ok(120));
    let line = Line::MemoryPressure;
    let read = |seconds: std::ops::Range<u64>, level: Level| {
        let mut points = Points::new(&[line]);
        Reader::new()
            .read_at(&path, seconds, level, &mut points)
            .unwrap();
        points
    };
    let shown = first..first + 80;
    let [minutes, seconds] = [Level::Minute, Level::Second].map(|level| read(shown.clone(), level));
    let cut = Stretch {
        points: &seconds,
        seconds: first + 60..shown.end,
    };

    let reached = [&[][..], &[cut]].map(|ends| {
        let range = RangeRead {
            points: &minutes,
            shown: &shown,
            ends,
        };
        let whole = range.whole();
        (whole.lines[&line].highest, whole.seconds_cut)
    });

    assert_eq!(reached, [(0.0, 20), (1.0, 0)]);
}

#[test]
fn a_range_too_short_for_a_whole_point_is_drawn_whole() {
    // Goal: a graph whose range holds no whole point still tells its Apps' heights apart.
    // Method: ask for the seconds drawn of ranges cut at one end, at both and within a point.
    assert_eq!(points_drawn(0..121, 60), 0..120);
    assert_eq!(points_drawn(59..181, 60), 60..180);
    assert_eq!(points_drawn(61..119, 60), 61..119);
    assert_eq!(points_drawn(61..179, 60), 61..179);
}
