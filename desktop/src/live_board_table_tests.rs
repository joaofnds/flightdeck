use gpui::px;

use super::{NAME_WIDTH_MIN, Widths};
use crate::live_board::Column;
use crate::live_projection::TableList;

fn columns(table: f32, sorted: Column) -> Vec<Column> {
    Widths::of(px(table), TableList::Apps, sorted)
        .columns()
        .collect()
}

#[test]
fn a_table_with_room_shows_every_reading() {
    // Goal: the first window shows all the table has.
    // Method: lay out the table as wide as that window gives it.
    let columns = columns(535.0, Column::Processor);

    assert_eq!(columns.last(), Some(&Column::Processes));
    assert_eq!(columns.len(), 5);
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
