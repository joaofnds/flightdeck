//! Goal: the menu bar's graph says of the processor what the window does, or says nothing.
//! Method: each test writes a recording, reads the graph's minute of it and compares what the plot
//! then has to draw.
use recording_files::lifecycle::Recording;

use super::*;
use crate::live_projection::files_projection::tests::{
    append_every_reading_of_apps, append_run, recording_path,
};

const FIRST: u64 = 1_796_119_200;

fn read(label: &str, append: impl Fn(&Recording), end: u64) -> Option<GraphRead> {
    let path = recording_path(label);
    append(&Recording::open(&path).unwrap());
    let mut reader = GraphReader::new(path, AppColors::default());
    reader.read(end).unwrap()
}

#[test]
fn it_stacks_the_apps_in_the_colors_they_have_in_the_window() {
    // Two Apps ran, and Alpha did twice the work of Every.
    let path = recording_path("menu-bar-colors");
    append_every_reading_of_apps(&Recording::open(&path).unwrap(), [1; 16], FIRST, 2);
    let window = AppColors::default();
    let mut reader = GraphReader::new(path, window.elsewhere());

    let read = reader.read(FIRST + 3).unwrap().unwrap();

    let apps = read
        .panel
        .lines
        .iter()
        .filter(|line| line.legend_id.is_some());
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
    let cores = read.panel.board.all.unwrap().top;
    assert!(cores > 1.0);
    assert_eq!(ends(&read.panel).to_bits(), cores.to_bits());
    assert_eq!(ends(read.panel.reached()).to_bits(), cores.to_bits());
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

    let names = |panel: &Panel| {
        let lines = panel.lines.iter();
        lines.map(|line| line.name.clone()).collect::<Vec<_>>()
    };
    let layers = ["Every", "Other apps", "Rest of the Mac"];
    assert_eq!(names(&read.panel), layers);
    assert_eq!(names(read.panel.reached()), layers);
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
