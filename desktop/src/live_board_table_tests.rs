use gpui::px;

use super::{NAME_WIDTH_MIN, Widths, note_fits, row_color};
use crate::live_board::{Column, ink};
use crate::live_projection::{BoardApp, TableList};

fn columns(table: f32, sorted: Column) -> Vec<Column> {
    Widths::of(px(table), TableList::Apps, sorted)
        .columns()
        .collect()
}

#[test]
fn a_table_with_room_shows_every_reading() {
    // Goal: the first window shows what each App used of every part, and a wider one all the table
    // has. Method: lay out the table as wide as that window gives it, and with room for one more
    // reading.
    let first = columns(535.0, Column::Processor);
    let wider = columns(568.0, Column::Processor);

    assert_eq!(
        first,
        [
            Column::Processor,
            Column::Memory,
            Column::Disk,
            Column::Network,
            Column::Power
        ]
    );
    assert_eq!(wider[..5], first);
    assert_eq!(wider[5..], [Column::Processes]);
}

#[test]
fn a_narrow_table_leaves_out_its_last_readings_before_its_names() {
    // Goal: the user can tell which App a row is of in a table of any width.
    // Method: lay out the narrowest table a dashboard being edited can have.
    let widths = Widths::of(px(275.0), TableList::Apps, Column::Processor);

    assert!(widths.name(px(275.0)) >= px(NAME_WIDTH_MIN));
    assert_eq!(widths.columns().next(), Some(Column::Processor));
}

#[test]
fn a_narrow_table_keeps_the_reading_it_is_sorted_by() {
    // Goal: the order of the rows is never one the table doesn't explain.
    // Method: sort the narrowest table by its last reading.
    let columns = columns(275.0, Column::Processes);

    assert_eq!(columns, [Column::Processes]);
}

#[test]
fn a_narrow_table_gives_the_room_of_its_bars_to_its_names() {
    // Goal: names are not cut short beside bars that only say again what the readings do.
    // Method: lay out the table of the first window, and that of one 1,000 pixels wide.
    let widths = |table| Widths::of(px(table), TableList::Apps, Column::Processor);

    assert!(widths(535.0).meter > 0.0);
    assert!(widths(400.0).meter < f32::EPSILON);
    assert_eq!(columns(400.0, Column::Processor).len(), 3);
}

#[test]
fn a_note_without_the_room_leaves_out_whole_words() {
    // Goal: what the readings are of is never cut in the middle of a word. Method: narrow the room.
    let fits = |note: &str, room| note_fits(note.to_owned(), room);

    let range = "range averages";
    assert_eq!(fits(range, 200.0).as_deref(), Some(range));
    assert_eq!(fits(range, 70.0).as_deref(), Some("averages"));
    assert_eq!(fits(range, 30.0), None);
    let span = "10 s averages, 05:10 – 05:20";
    assert_eq!(fits(span, 120.0).as_deref(), Some("10 s averages"));
    assert_eq!(fits(span, 70.0).as_deref(), Some("averages"));
    assert_eq!(fits("at 05:01:40", 30.0), None);
}

#[test]
fn a_list_keeps_no_room_for_what_its_rows_never_have() {
    // Goal: no list stands indented past an empty column. Method: lay out each at one width.
    let table = px(535.0);
    let laid = |list| Widths::of(table, list, Column::Processor);

    let [apps, programs, processes] =
        [TableList::Apps, TableList::Programs, TableList::Processes].map(laid);

    assert!(programs.name_left() < apps.name_left());
    assert!(processes.name_left() < f32::EPSILON);
    assert!(processes.name(table) > apps.name(table));
}

#[test]
fn no_process_has_a_color_the_charts_never_draw() {
    // Goal: the kernel's time is no louder among the processes than the processes are.
    // Method: read a colored row as an App and as the one of the processes it stands for.
    let kernel = BoardApp {
        color: Some("#5b9bff"),
        ..BoardApp::together("kernel_task".to_owned(), &[])
    };

    assert_eq!(row_color(TableList::Apps, &kernel), 0x5b_9bff);
    assert_eq!(row_color(TableList::Processes, &kernel), ink::OTHER_APPS);
}
