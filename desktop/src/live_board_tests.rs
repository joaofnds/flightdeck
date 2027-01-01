use gpui::{Pixels, px, size};
use recording_files::apps::KeyKind;

use super::{Column, Grid, Key, Keyed, Module, Sort, binary_bytes, frame, modules};
use crate::chart_axes::{TimeWindow, clock, interval_text};
use crate::live_board_format::{Format, reads_little};
use crate::live_graphs::shipped;
use crate::live_projection::BoardApp;

fn app(name: &str, processor_percent: Option<f64>) -> BoardApp {
    BoardApp {
        key: (KeyKind::Bundle, name.as_bytes().to_vec()),
        name: name.into(),
        color: None,
        processor_percent,
        memory_bytes: None,
        disk_bytes: None,
        network_bytes: None,
        watts: None,
        processes: None,
        pid: None,
    }
}

fn assert_fits(width: Pixels) {
    let placed = modules(&shipped().modules, width);
    let bounds: Vec<_> = placed
        .iter()
        .map(|(_, place)| Grid::of(width).bounds(*place))
        .collect();

    for (index, module) in bounds.iter().enumerate() {
        assert!(module.left() >= px(11.99));
        assert!(module.right() <= width - px(11.99));
        assert!(module.bottom() <= Grid::of(width).height(&placed));
        for other in &bounds[index + 1..] {
            assert!(!module.intersects(other), "{module:?} covers {other:?}");
        }
    }
}

#[test]
fn a_wide_board_keeps_every_module_apart_and_inside_the_window() {
    // Goal: no module covers another or leaves the window.
    // Method: place the board in a window at the width where it stops flowing.
    assert_fits(px(1000.0));
}

#[test]
fn a_board_shorter_than_the_window_reaches_its_foot() {
    // Goal: a window with room to spare gives it to the graphs instead of leaving it empty, and
    // never makes a page scroll that need not.
    // Method: lay the board out in windows a point apart, from its own height to where its rows
    // have grown the most they may.
    let placed = modules(&shipped().modules, px(1320.0));
    let own = f32::from(Grid::of(px(1320.0)).height(&placed));

    let mut room = own;
    while room < own * 1.95 {
        let grid = Grid::filling(size(px(1320.0), px(room)), &placed);
        let height = f32::from(grid.height(&placed));
        assert!(height <= room, "{height} in {room}");
        assert!(height >= room - 1.0, "{height} in {room}");
        room += 1.0;
    }
}

#[test]
fn a_board_grows_its_rows_no_further_than_they_read_well() {
    // Goal: one small graph never fills a large window, and a tall board keeps its rows.
    // Method: lay out in a window far taller than the board and in one far shorter.
    let placed = modules(&shipped().modules, px(1320.0));
    let own = Grid::of(px(1320.0));
    let row = |height: f32| {
        let grid = Grid::filling(size(px(1320.0), px(height)), &placed);
        grid.cell().height
    };

    assert_eq!(row(9_000.0), own.cell().height * 2.0);
    assert_eq!(row(100.0), own.cell().height);
}

#[test]
fn a_narrow_board_keeps_every_module_apart_and_inside_the_window() {
    // Goal: a small window reflows the modules instead of squeezing them.
    // Method: place the board in a window just under that width.
    assert_fits(px(999.0));
    let placed = modules(&shipped().modules, px(999.0));

    assert_eq!(placed.len(), 22);
    assert!(placed.iter().all(|(_, place)| place.columns >= 6));
}

#[test]
fn a_chart_of_few_lines_names_them_where_its_neighbors_do() {
    // Goal: the reader finds the names of the lines in one place whichever chart they look at.
    // Method: lay out charts of two lines and of three in a narrow module and in a wide one.
    for lines in [2, 3] {
        for width in [250.0, 700.0] {
            let module = size(px(width), px(142.0));
            let key = frame(module, Keyed::Crossing(lines), false).key;
            assert_eq!(key, Key::Row, "{lines} lines, {width} points wide");
        }
    }
}

#[test]
fn the_first_screen_shows_the_processor_the_apps_memory_and_power() {
    // Goal: at the window's first size nothing has to be scrolled to for the main readings.
    // Method: list the modules whose bottom lies within the 854 pixels under the bar.
    let first: Vec<_> = modules(&shipped().modules, px(1320.0))
        .into_iter()
        .filter(|(_, place)| Grid::of(px(1320.0)).bounds(*place).bottom() <= px(854.0))
        .map(|(module, _)| module)
        .collect();

    for id in [
        "board-cpu",
        "board-memory",
        "board-power",
        "board-disk",
        "board-network",
        "board-graphics",
        "board-temperature",
    ] {
        assert!(first.contains(&Module::Chart(id.into())), "{id}");
    }
    assert!(first.contains(&Module::Apps));
}

#[test]
fn every_chart_keeps_room_for_its_plot() {
    // Goal: a key and facts never take a plot's last room.
    // Method: frame a stacked chart of seven lines in the smallest module that shows facts.
    let place = modules(&shipped().modules, px(1000.0))[2].1;
    let module = Grid::of(px(1000.0)).bounds(place);

    let frame = frame(module.size, Keyed::Stacked(7), true);

    assert!(frame.plot.size.height >= px(60.0));
    assert!(frame.plot.size.width >= px(200.0));
}

#[test]
fn a_plot_beside_one_with_a_key_row_starts_on_its_line_and_ends_on_its_own() {
    // Goal: the plots of one row of the page start on one line, whether or not their modules name
    // lines, and no plot runs into its time labels.
    // Method: frame a graph of one line and one whose key takes a row in modules of one size, and
    // level the first with the second.
    let module = size(px(338.0), px(142.0));
    let plain = frame(module, Keyed::Alone, false);
    let keyed = frame(module, Keyed::Mirrored, false);

    let level = plain.level_with_key_row();

    assert!(plain.plot.top() < keyed.plot.top());
    assert_eq!(level.plot, keyed.plot);
    assert_eq!(keyed.level_with_key_row(), keyed);
}

#[test]
fn a_key_with_readings_stands_beside_a_wide_plot_and_under_a_narrower_one() {
    // Goal: a tall chart by App names each layer with its reading at any width.
    // Method: frame the same chart on either side of the width that gives the key a column.
    let stacked = Keyed::Stacked(7);

    let wide = frame(size(px(945.0), px(352.0)), stacked, true);
    let narrow = frame(size(px(944.0), px(352.0)), stacked, true);

    assert_eq!(wide.key, Key::Beside);
    assert_eq!(narrow.key, Key::Below { columns: 4 });
    assert!(narrow.plot.size.height < wide.plot.size.height);
}

#[test]
fn a_key_under_a_plot_leaves_no_name_alone_where_another_split_would_not() {
    // Goal: the names under a plot stand in even rows, and no row is added to make them so.
    // Method: frame a wide and a narrower chart with each number of names, and read the columns.
    let columns = |width, lines| {
        let framed = frame(size(px(width), px(352.0)), Keyed::Stacked(lines), true);
        let Key::Below { columns } = framed.key else {
            panic!("a tall chart by App names its lines under its plot");
        };
        columns
    };

    assert_eq!(
        [3, 4, 5, 6, 7, 8, 9].map(|lines| columns(800.0, lines)),
        [3, 4, 3, 3, 4, 4, 3]
    );
    assert_eq!(
        [3, 4, 5, 6, 7].map(|lines| columns(600.0, lines)),
        [3, 2, 3, 3, 3]
    );
    assert_eq!(columns(800.0, 0), 1);
}

#[test]
fn a_missing_reading_never_reads_as_a_zero() {
    // Goal: no format turns a missing reading into a number.
    // Method: read a missing reading and a zero in each place that shows one.
    assert_eq!(Format::Watts.reading(None), "No reading");
    assert_eq!(Format::Watts.short(None), "–");
    assert_eq!(Format::Watts.short(Some(8.0)), "8.0");
    assert_eq!(Column::Processor.reading(&app("a", None)), "–");
    assert_eq!(Format::Watts.reading(Some(0.0)), "0 W");
    assert_eq!(Column::Processor.reading(&app("a", Some(0.0))), "0");
}

#[test]
fn only_what_runs_as_several_processes_counts_them() {
    // Goal: no single process says it was less than one.
    // Method: read the count of an App and of a process that each ran through half a range.
    let half = |pid| BoardApp {
        processes: Some(0.5),
        pid,
        ..app("a", None)
    };
    assert_eq!(Column::Processes.reading(&half(None)), "<1");
    assert_eq!(Column::Processes.reading(&half(Some(101))), "");
}

#[test]
fn a_small_reading_never_reads_as_a_zero() {
    // Goal: work too small for the decimals shown still shows as work.
    // Method: read the smallest readings of each kind of number.
    assert_eq!(Format::Percent.short(Some(0.004)), "<0.01%");
    assert_eq!(Format::Watts.short(Some(0.004)), "<0.01");
    assert_eq!(Format::Rate.reading(Some(0.000_2)), "<1 KB/s");
    assert_eq!(Format::Rate.reading(Some(0.000_6)), "1 KB/s");
    assert_eq!(binary_bytes(500.0), "<1 KB");
    assert_eq!(binary_bytes(600.0), "1 KB");
    assert_eq!(Format::Events.reading(Some(0.2)), "<1/s");
    assert_eq!(Column::Processor.reading(&app("a", Some(0.004))), "<0.01%");
}

#[test]
fn a_table_tells_apart_rows_that_did_little() {
    // Goal: most processes use less than a hundredth of the processor, and the column still ranks
    // them by eye. Method: read rows on both sides of each place the decimals change.
    let read = |percent| Column::Processor.reading(&app("a", Some(percent)));
    let rows = [0.004, 0.006, 0.12, 0.99, 0.996, 9.94, 9.96, 44.4].map(read);

    assert_eq!(
        rows,
        [
            "<0.01%", "0.01%", "0.12%", "0.99%", "1.0%", "9.9%", "10%", "44%"
        ]
    );
}

#[test]
fn a_key_quiets_the_readings_that_say_least() {
    // Goal: the Apps at work stand out among those that rest.
    // Method: read a zero, a missing reading, a trace and work, with a unit and without.
    let little = ["0", "–", "<0.1", "0 W", "0%", "<1/s"];
    let more = ["0.1", "10%", "0.5 W", "none"];

    assert!(little.into_iter().all(reads_little));
    assert!(!more.into_iter().any(reads_little));
}

#[test]
fn readings_drop_the_digits_nobody_compares() {
    // Goal: a reading stays short at every size.
    // Method: read one of each size the Mac gives.
    assert_eq!(Format::Percent.reading(Some(14.83)), "15%");
    assert_eq!(Format::Percent.short(Some(100.0)), "100%");
    assert_eq!(Format::Gigabytes.reading(Some(26.4)), "26 GB");
    assert_eq!(Format::Rate.reading(Some(33.2)), "33 MB/s");
    assert_eq!(Format::Rate.reading(Some(1240.0)), "1.2 GB/s");
    assert_eq!(Format::Fans.reading(Some(3381.6)), "3,382 rpm");
    assert_eq!(Format::Events.reading(Some(71_200.0)), "71k/s");
}

#[test]
fn an_axis_names_its_unit_once() {
    // Goal: the outermost limit has the unit, and the ones between are bare.
    // Method: label limits of a processor chart and of one that draws below zero too.
    assert_eq!(Format::Percent.limit(100.0), "100%");
    assert_eq!(Format::Percent.limit_within(50.0, 100.0), "50");
    assert_eq!(Format::Clock.limit_within(2.5, 5.0), "2.5");
    assert_eq!(Format::Rate.limit(-0.4), "400 KB/s");
    assert_eq!(Format::Rate.limit(0.0), "0");
}

#[test]
fn an_app_without_a_reading_sorts_last_in_both_directions() {
    // Goal: an App macOS gives no reading of never looks like the smallest or the biggest.
    // Method: sort three Apps by a reading one of them lacks, then press the heading again.
    let apps = [app("b", None), app("a", Some(1.0)), app("c", Some(2.0))];
    let biggest_first = Sort::default();

    let smallest_first = biggest_first.pressed(Column::Processor);

    assert_eq!(biggest_first.order(&apps), [2, 1, 0]);
    assert_eq!(smallest_first.order(&apps), [1, 2, 0]);
}

#[test]
fn a_press_on_another_heading_sorts_by_it_from_the_top() {
    // Goal: a new column starts from its biggest reading, or its first name.
    // Method: press the name's heading after the processor's was reversed.
    let apps = [app("beta", Some(2.0)), app("Alpha", Some(1.0))];
    let reversed = Sort::default().pressed(Column::Processor);

    let by_name = reversed.pressed(Column::Name);

    assert!(by_name.ascending());
    assert_eq!(by_name.order(&apps), [1, 0]);
}

#[test]
fn a_long_name_gives_way_before_a_short_one() {
    // Goal: a row too narrow for its names keeps the short ones whole and shares what they leave.
    // Method: fit names of 20, 50 and 90 in rows with room for all, for none cut but the longest,
    // and for the shortest alone.
    let names = [90.0, 20.0, 50.0];

    assert!((super::name_width_max(&names, 200.0) - 200.0).abs() < 0.01);
    assert!((super::name_width_max(&names, 140.0) - 70.0).abs() < 0.01);
    assert!((super::name_width_max(&names, 80.0) - 30.0).abs() < 0.01);
}

#[test]
fn a_row_of_names_drops_the_last_before_it_cuts_one_to_nothing() {
    // Goal: a narrow key neither cuts "1 min" and "15 min" to the same letter nor ends in a name
    // cut in half.
    // Method: fit three short names in a row with room for all and for two, two long ones in a
    // row that cuts them to twelve characters, and in one that cannot.
    let beside = [10.0; 3];
    let minutes = [31.0, 31.0, 37.0];
    let fit = |widths: &[f32], room| super::names_fit(widths, &beside[..widths.len()], room, 74.0);

    assert_eq!(fit(&minutes, 129.0).0, 3);
    assert_eq!(fit(&minutes, 128.0).0, 2);

    let (named, width_max) = fit(&[120.0, 120.0], 168.0);
    assert_eq!(named, 2);
    assert!((width_max - 74.0).abs() < 0.01);
    assert_eq!(fit(&[120.0, 120.0], 160.0).0, 1);

    assert_eq!(fit(&[], 160.0).0, 0);
    assert_eq!(fit(&[120.0], 40.0).0, 1);
}

#[test]
fn a_range_ends_when_its_last_second_does() {
    // Goal: the ends of a range lie as far apart as it is long, and seconds stand only where one
    // of them needs them. Method: name fifteen whole minutes, one, and one that starts later.
    let morning = 1_798_000_020;
    let ends = |first, span| {
        let text = interval_text(&TimeWindow { first, span }.seconds());
        let (start, end) = text.split_once(" to ").unwrap();
        assert_eq!(start, clock(first, start.len() > 5));
        assert_eq!(end, clock(first + span, end.len() > 5));
        (start.len(), end.len())
    };

    assert_eq!(ends(morning, 900), (5, 5));
    assert_eq!(ends(morning, 60), (5, 5));
    assert_eq!(ends(morning + 31, 60), (8, 8));
    assert_eq!(ends(morning + 31, 3_600), (5, 5));
}
