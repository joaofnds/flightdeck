//! Goal: a graph of the menu bar says of the Mac what the window does, or says nothing.
//! Method: each test writes a recording, reads the graphs of a choice from it and compares what the
//! plots then have to draw.
use recording_files::lifecycle::Recording;

use super::*;
use crate::live_projection::files_projection::tests::{
    append_every_reading_of_apps, append_run, recording_path,
};
use crate::menu_bar_choice::reading::Figure;

const FIRST: u64 = 1_796_119_200;

/// Reads the graphs of `choice` from a recording that `append` wrote.
fn read_choice(
    label: &str,
    choice: &Choice,
    append: impl Fn(&Recording),
    end: u64,
) -> Option<GraphRead> {
    let path = recording_path(label);
    append(&Recording::open(&path).unwrap());
    let mut reader = GraphReader::new(path, AppColors::default(), Wanted::of(choice).unwrap());
    reader.read(end, &[]).unwrap()
}

/// Reads the graph a new user has, the processor's by App.
fn read(label: &str, append: impl Fn(&Recording), end: u64) -> Option<GraphRead> {
    read_choice(label, &Choice::default(), append, end)
}

/// The one graph of `read`.
fn panel(read: &GraphRead) -> &Panel {
    let [(_, panel)] = &read.panels[..] else {
        panic!("one graph was read");
    };
    panel.as_ref().unwrap()
}

/// A choice that shows `reading` as a graph in `paint`, and nothing else.
fn graph(reading: Reading, paint: Paint) -> Choice {
    let mut choice = Choice::of_kept(&serde_json::json!({"readings": []}));
    let one = choice.of_mut(reading);
    one.toggle(Form::Graph);
    one.paint = paint;
    choice
}

/// A recording of twelve seconds in which both cores of a Mac worked half of the time, and each of
/// `apps` read so much of `usage` a second.
fn stated(label: &str, usage: &str, apps: &[(&str, u32)]) -> PathBuf {
    let cores = (0..2).map(|core| {
        format!(
            "reading cpu_user_ticks.{core} 50\nreading cpu_system_ticks.{core} 0\n\
             reading cpu_nice_ticks.{core} 0\nreading cpu_idle_ticks.{core} 50\n"
        )
    });
    let apps = (1..).zip(apps).map(|(process, (name, value))| {
        format!("process {process} {name} /Applications/{name}.app\nusage {usage} {value}\n")
    });
    let read: String = cores.chain(apps).collect();
    let seconds = (0..12).map(|second| format!("second {}\n{read}", FIRST + second));
    let text: String = std::iter::once("cpus 1 1\n".to_owned())
        .chain(seconds)
        .collect();
    let path = recording_path(label);
    recording_files::stated::write(&text, &path).unwrap();
    path
}

/// The graphs of `choice` from what `stated` wrote at `path`.
fn read_stated(path: PathBuf, choice: &Choice) -> GraphRead {
    let mut reader = GraphReader::new(path, AppColors::default(), Wanted::of(choice).unwrap());
    reader.read(FIRST + 12, &[]).unwrap().unwrap()
}

/// The Apps that have a layer of their own in the one graph of `read`.
fn layered(read: &GraphRead) -> Vec<&str> {
    let lines = panel(read).lines.iter();
    let apps = lines.filter(|line| line.legend_id.is_some());
    apps.map(|line| &*line.name).collect()
}

/// What the graph of `choice` draws of a Mac with one App, which did a little of everything.
fn drawn(label: &str, choice: &Choice) -> GraphRead {
    let append = |recording: &Recording| append_every_reading_of_apps(recording, [1; 16], FIRST, 1);
    read_choice(label, choice, append, FIRST + 3).unwrap()
}

#[test]
fn it_stacks_the_apps_in_the_colors_they_have_in_the_window() {
    let apps = [("Alpha", 800_000_000), ("Every", 400_000_000)];
    let path = stated("menu-bar-colors", "user_ns", &apps);
    let window = AppColors::default();
    let wanted = Wanted::of(&Choice::default()).unwrap();
    let mut reader = GraphReader::new(path, window.elsewhere(), wanted);

    let read = reader.read(FIRST + 12, &[]).unwrap().unwrap();

    let lines = panel(&read).lines.iter();
    let apps = lines.filter(|line| line.legend_id.is_some());
    let drawn: Vec<_> = apps.map(|line| (&*line.name, line.color.clone())).collect();
    let kept = window.board_kept();
    assert_eq!(
        drawn,
        [
            ("Alpha", kept["bundle:/Applications/Alpha.app"].clone()),
            ("Every", kept["bundle:/Applications/Every.app"].clone()),
        ]
    );
}

#[test]
fn its_top_is_every_core_of_the_mac_however_little_they_do() {
    // The graph has no room for a scale, so a resting Mac must not look busy.
    let read = read(
        "menu-bar-scale",
        |recording| append_every_reading_of_apps(recording, [1; 16], FIRST, 1),
        FIRST + 3,
    )
    .unwrap();

    let ends = |panel: &Panel| panel.board.scale(0.0, 0.1).maximum;
    let panel = panel(&read);
    let cores = panel.board.all.unwrap().top;
    assert!(cores > 1.0);
    assert_eq!(ends(panel).to_bits(), cores.to_bits());
    assert_eq!(ends(panel.reached()).to_bits(), cores.to_bits());
}

#[test]
fn no_line_covers_its_layers() {
    // The line over the window's stack is as thick as all that a resting Mac does here.
    let read = read(
        "menu-bar-layers",
        |recording| append_every_reading_of_apps(recording, [1; 16], FIRST, 1),
        FIRST + 3,
    )
    .unwrap();

    let highest = |panel: &Panel| {
        let whole = panel.lines.iter().find(|line| is_whole(line));
        let read = whole.unwrap().values.iter().flatten().copied();
        read.reduce(f32::max)
    };
    let panel = panel(&read);
    assert_eq!(highest(panel), Some(0.0));
    assert_eq!(highest(panel.reached()), Some(0.0));
}

#[test]
fn a_stack_has_a_foot_only_where_a_second_was_read() {
    // Two runs of three seconds each left out the ones between.
    let read = read(
        "menu-bar-foot",
        |recording| {
            append_every_reading_of_apps(recording, [1; 16], FIRST, 1);
            append_every_reading_of_apps(recording, [2; 16], FIRST + 20, 1);
        },
        FIRST + 23,
    )
    .unwrap();

    let panel = panel(&read);
    let whole = panel.lines.iter().position(is_whole).unwrap();
    let read = |line: &Line| line.values.iter().map(Option::is_some).collect::<Vec<_>>();
    let foot = read(&panel.lines[whole]);
    assert_eq!(foot, read(&panel.lines[0]));
    assert!(foot.contains(&true));
    assert!(foot.contains(&false));
}

#[test]
fn an_app_too_thin_to_see_has_no_layer() {
    // The thin one would take a tenth of a point here, and more than a point in the window.
    let apps = [("Large", 100_000_000), ("Thin", 500_000)];
    let path = stated("menu-bar-thin", "disk_read_bytes", &apps);

    let read = read_stated(path, &graph(Reading::Disk, Paint::Apps));

    assert_eq!(layered(&read), ["Large"]);
}

#[test]
fn an_app_too_thin_beside_all_the_cores_has_no_layer() {
    // The graph ends at both cores, of which the thin one took a hundredth, though it did half as
    // much as the other.
    let apps = [("Large", 40_000_000), ("Thin", 20_000_000)];
    let path = stated("menu-bar-thin-cores", "user_ns", &apps);

    let read = read_stated(path, &graph(Reading::Processor, Paint::Apps));

    assert_eq!(layered(&read), ["Large"]);
}

#[test]
fn it_holds_the_minute_that_ends_with_the_newest_second_read() {
    let read = read(
        "menu-bar-minute",
        |recording| append_run(recording, [1; 16], FIRST),
        FIRST + 4,
    )
    .unwrap();

    assert_eq!(
        read.window,
        TimeWindow {
            first: FIRST + 3 - 60,
            span: 60
        }
    );
    assert_eq!(read.seconds.end, FIRST + 3);
}

#[test]
fn it_has_nothing_to_draw_where_the_last_minute_has_no_reading() {
    let hour_later = FIRST + 3600;

    let read = read(
        "menu-bar-silent",
        |recording| append_run(recording, [1; 16], FIRST),
        hour_later,
    );

    assert!(read.is_none());
}

#[test]
fn a_graph_of_one_color_ends_at_all_of_the_processor() {
    let read = drawn("menu-bar-plain", &graph(Reading::Processor, Paint::Ink));

    let panel = panel(&read);
    assert_eq!(panel.lines.len(), 1);
    assert_eq!(
        panel.board.scale(0.0, 0.1).maximum.to_bits(),
        100_f32.to_bits()
    );
}

#[test]
fn both_ways_of_the_network_together_are_one_line() {
    let mut choice = graph(Reading::Network, Paint::Ink);
    choice.of_mut(Reading::Network).figure = Figure::Total;

    let read = drawn("menu-bar-together", &choice);

    assert_eq!(panel(&read).lines.len(), 1);
}

#[test]
fn each_way_of_the_network_stands_on_its_own_side() {
    let read = drawn("menu-bar-ways", &graph(Reading::Network, Paint::Ink));

    let panel = panel(&read);
    assert_eq!(panel.lines.len(), 2);
    assert!(panel.board.mirrored);
}

#[test]
fn a_network_in_bits_draws_as_one_in_bytes() {
    let mut choice = graph(Reading::Network, Paint::Ink);
    let bytes = Wanted::of(&choice);

    choice.of_mut(Reading::Network).figure = Figure::SplitBits;

    assert_eq!(Wanted::of(&choice), bytes);
}

#[test]
fn a_color_of_the_users_own_draws_every_line() {
    let choice = graph(Reading::Network, Paint::Fixed(0x0012_abef));
    let mut read = drawn("menu-bar-own-color", &choice);
    let panel = read.panels[0].1.as_mut().unwrap();

    let look = (choice.of(Reading::Network), GraphStyle::Area);
    paint(panel, look, (Ink::Light, Level::Usual));

    let colors = |panel: &Panel| -> Vec<String> {
        panel.lines.iter().map(|line| line.color.clone()).collect()
    };
    assert_eq!(colors(panel), ["#12abef", "#12abef"]);
    assert_eq!(colors(panel.reached()), ["#12abef", "#12abef"]);
}

#[test]
fn a_bar_by_app_gives_each_app_what_it_had() {
    let apps = [("Alpha", 800_000_000), ("Every", 400_000_000)];
    let path = stated("menu-bar-shares", "user_ns", &apps);
    let mut choice = graph(Reading::Processor, Paint::Apps);
    choice.of_mut(Reading::Processor).toggle(Form::Graph);
    choice.of_mut(Reading::Processor).toggle(Form::Bar);

    let read = read_stated(path, &choice);

    let shares = &read.app_shares(&choice)[&Reading::Processor];
    let [alpha, every] = &shares[..] else {
        panic!("two Apps ran: {shares:?}");
    };
    assert!((alpha.share / every.share - 2.0).abs() < 1e-3, "{shares:?}");
}

mod a_choice {
    use super::*;
    use crate::menu_bar_choice::{GraphWidth, Names, Pick};

    #[test]
    fn of_numbers_alone_reads_no_files() {
        let mut choice = graph(Reading::Power, Paint::Apps);
        choice.of_mut(Reading::Power).toggle(Form::Graph);
        choice.of_mut(Reading::Power).toggle(Form::Number);

        assert_eq!(Wanted::of(&choice), None);
    }

    #[test]
    fn of_a_bar_in_one_color_reads_no_files() {
        let mut choice = graph(Reading::Memory, Paint::Ink);
        choice.of_mut(Reading::Memory).toggle(Form::Graph);
        choice.of_mut(Reading::Memory).toggle(Form::Bar);

        assert_eq!(Wanted::of(&choice), None);
    }

    #[test]
    fn that_changes_only_its_names_needs_the_same_files() {
        let mut names = Choice::default();
        names.names = Names::Symbols;

        assert_eq!(Wanted::of(&names), Wanted::of(&Choice::default()));
    }

    /// Whether every point of a graph `time` long and `width` wide is whole when it is read.
    fn reads_whole_points(time: GraphTime, width: GraphWidth) -> bool {
        let mut choice = Choice::default();
        choice.graph_time = time;
        choice.graph_width = width;
        let wanted = Wanted::of(&choice).unwrap();
        wanted
            .every_seconds()
            .is_multiple_of(wanted.point_seconds())
    }

    /// How often the graphs of a choice that has `readings` by App are read, beside one that has
    /// none.
    fn every_seconds(readings: &[Reading]) -> u64 {
        Wanted::of(&by_app(readings)).unwrap().every_seconds()
    }

    /// A choice with a graph of each of `readings` by App beside one of the graphics.
    fn by_app(readings: &[Reading]) -> Choice {
        let mut choice = graph(Reading::Graphics, Paint::Ink);
        for reading in readings {
            let one = choice.of_mut(*reading);
            one.toggle(Form::Graph);
            one.paint = Paint::Apps;
        }
        choice
    }

    #[test]
    fn of_what_the_recorder_tells_is_drawn_as_each_point_ends() {
        assert_eq!(every_seconds(&[]), 5);
        assert_eq!(every_seconds(&[Reading::Processor]), 5);
    }

    #[test]
    fn of_what_the_files_alone_hold_is_read_less_often_the_more_there_is() {
        let all = [Reading::Memory, Reading::Power, Reading::Disk];

        assert_eq!(every_seconds(&all[..1]), 10);
        assert_eq!(every_seconds(&all[..2]), 20);
        assert_eq!(every_seconds(&all), 30);
    }

    #[test]
    fn of_the_processor_is_read_as_often_as_one_beside_it_that_the_files_alone_hold() {
        assert_eq!(every_seconds(&[Reading::Processor, Reading::Memory]), 20);
    }

    #[test]
    fn of_any_width_and_time_is_read_at_the_end_of_a_point() {
        assert!(every_size().all(|(time, width)| reads_whole_points(time, width)));
    }

    #[test]
    fn of_any_width_and_time_draws_from_no_more_than_the_seconds_held() {
        // The most graphs by App, which are read least often, reach furthest back.
        let reaches = every_size().map(|(time, width)| {
            let mut choice = by_app(&[Reading::Memory, Reading::Power, Reading::Disk]);
            choice.graph_time = time;
            choice.graph_width = width;
            let wanted = Wanted::of(&choice).unwrap();
            let reader = GraphReader::new(PathBuf::new(), AppColors::default(), wanted);
            reader.minutes.reach_seconds()
        });

        assert!(reaches.max().unwrap() <= HELD_SECONDS);
    }

    fn every_size() -> impl Iterator<Item = (GraphTime, GraphWidth)> {
        let times = GraphTime::ALL.iter();
        times.flat_map(|time| GraphWidth::ALL.iter().map(|width| (*time, *width)))
    }
}
