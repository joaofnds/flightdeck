use super::{ChartFormat, Format, limit_label};
use crate::charts::Scale;
use crate::data::Panel;

/// What every limit says from the top of a chart that reaches as far down as up and draws `lines`.
fn limits_said(format: Format, lines: &serde_json::Value) -> Vec<String> {
    let panel = serde_json::json!({"id": "way", "title": "Way", "unit": "", "lines": lines});
    let mut panel: Panel = serde_json::from_value(panel).unwrap();
    panel.board.mirrored = true;
    let scale = Scale {
        minimum: -100.0,
        maximum: 100.0,
        step: 50.0,
    };
    let limits = scale.ticks();
    let mut said: Vec<_> = limits
        .map(|value| limit_label(&panel, format, scale, value))
        .collect();
    said.reverse();
    said
}

#[test]
fn a_limit_below_zero_has_a_sign_where_the_readings_have_one() {
    // Goal: the axis of the battery's power says of its lower half what the heading says, that the
    // battery gives, and that of the network never says that a Mac sent less than nothing.
    // Method: word the limits of a line that goes below zero and those of two lines that part from
    // each other at zero.
    let battery = serde_json::json!([{"name": "Power", "color": "#5794f2", "values": [-11]}]);
    let network = serde_json::json!([
        {"name": "In", "color": "#5794f2", "values": [3]},
        {"name": "Out", "color": "#73bf69", "negative": true, "values": [8]}
    ]);

    let battery = limits_said(Format::Watts, &battery);
    let network = limits_said(Format::Rate, &network);

    assert_eq!(battery, ["100 W", "50", "0", "−50", "−100 W"]);
    assert_eq!(network, ["100 MB/s", "50", "0", "50", "100 MB/s"]);
}

#[test]
fn a_count_in_the_millions_or_billions_stays_short() {
    // Goal: what a processor counts, such as instructions, reads in as few characters as disk
    // operations do.
    // Method: read a value on either side of each step from one suffix to the next.
    let count = |value| Format::Events.reading(Some(value));

    assert_eq!(count(999_400.0), "999k/s");
    assert_eq!(count(999_600.0), "1M/s");
    assert_eq!(count(3_240_000.0), "3.2M/s");
    assert_eq!(count(999.6e6), "1G/s");
    assert_eq!(count(12.3e9), "12.3G/s");
}

#[test]
fn instructions_under_the_million_the_recording_keeps_say_so() {
    // Goal: a process that ran some instructions, but under the million the recording counts them
    // in, reads as neither none nor one.
    // Method: read what the recording keeps for such a second, a mean over a few of them, none
    // and one million.
    let instructions = |value| Format::Instructions.reading(Some(value));

    assert_eq!(instructions(1.0), "<1M/s");
    assert_eq!(instructions(250_000.0), "<1M/s");
    assert_eq!(instructions(0.0), "0/s");
    assert_eq!(instructions(1e6), "1M/s");
}

#[test]
fn a_reading_that_rounds_to_a_thousand_moves_to_the_next_unit() {
    // Goal: no size reads as 1,000 of a unit, which nobody says.
    // Method: read a size a hair under the next unit, counted in either way.
    assert_eq!(super::decimal_bytes(999.6), "1.0 GB");
    assert_eq!(super::decimal_bytes(999.4), "999 MB");
    let mebibytes = |count: f64| crate::live_board::binary_bytes(count * 1_048_576.0);
    assert_eq!(mebibytes(999.6), "1.0 GB");
    assert_eq!(mebibytes(999.4), "999 MB");
}

#[test]
fn a_column_says_a_shared_unit_once_and_lines_its_decimals_up() {
    // Goal: a column of readings in one unit says it over them, and each keeps its tenth so the
    // decimals stand in line, while a unit that goes with the size of the reading stays beside it.
    // Method: read small and large values of a format of either kind, and a missing one.
    let watts = |value| Format::Watts.in_column(value);

    assert_eq!(Format::Watts.column_unit(), Some("W"));
    assert_eq!([watts(Some(8.27)), watts(Some(11.0))], ["8.3", "11.0"]);
    assert_eq!([watts(Some(0.0)), watts(Some(0.01))], ["0", "<0.1"]);
    assert_eq!(watts(None), "No reading");
    assert_eq!(Format::Rate.column_unit(), None);
    assert_eq!(Format::Rate.in_column(Some(0.5)), "500 KB/s");
}

#[test]
fn an_axis_in_the_billions_ends_at_a_short_limit() {
    // Goal: a graph of a large count labels its axis as short as its readings.
    // Method: label a round limit of each size, with and without a decimal.
    assert_eq!(Format::Events.limit(15e9), "15G/s");
    assert_eq!(Format::Events.limit(1.5e6), "1.5M/s");
}

#[test]
fn a_label_inside_an_axis_counts_in_the_unit_its_end_names() {
    // Goal: no axis reads 0.4 under 800 KB/s, or 5,000 under 10k/s.
    // Method: label the middle of an axis that ends in each unit.
    let middle =
        |format: Format, end: f32| (format.limit_within(end / 2.0, end), format.limit(end));
    let said = |middle: &str, end: &str| (middle.to_owned(), end.to_owned());

    assert_eq!(middle(Format::Rate, 0.8), said("400", "800 KB/s"));
    assert_eq!(middle(Format::Rate, 3.0), said("1.5", "3 MB/s"));
    assert_eq!(middle(Format::Rate, 2000.0), said("1", "2 GB/s"));
    assert_eq!(middle(Format::Events, 600.0), said("300", "600/s"));
    assert_eq!(middle(Format::Events, 10_000.0), said("5k", "10k/s"));
    assert_eq!(middle(Format::Count, 15_000.0), said("7.5k", "15k"));
}

#[test]
fn a_fact_names_a_state_as_macos_does() {
    // Goal: the row under a graph says a state in macOS's words, never as its number.
    // Method: read each state's lowest level and one above it.
    assert_eq!(Format::MemoryPressure.fact(Some(0.0)), "normal");
    assert_eq!(Format::MemoryPressure.fact(Some(1.0)), "warning");
    assert_eq!(Format::ThermalPressure.fact(Some(0.0)), "nominal");
    assert_eq!(Format::ThermalPressure.fact(Some(2.0)), "heavy");
    assert_eq!(Format::Charging.fact(Some(1.0)), "yes");
}

#[test]
fn a_fact_tells_memory_not_used_from_memory_not_read() {
    // Goal: no swap in use never reads as a swap nobody read.
    // Method: read a zero and a missing reading.
    assert_eq!(Format::Swap.fact(Some(0.0)), "none");
    assert_eq!(Format::Swap.fact(None), "–");
}

#[test]
fn a_chart_of_one_app_keeps_the_hundredths_of_what_it_did() {
    // Goal: the graph of an App reads as its row of the table does, where most Apps would all read
    // less than a tenth.
    // Method: read what a small App used in each format whose readings the table gives hundredths.
    let said = |format, alone, value| ChartFormat { format, alone }.reading(value);
    let small = Some(0.034);

    assert_eq!(said(Format::Watts, false, small), "<0.1 W");
    assert_eq!(said(Format::Watts, true, small), "0.03 W");
    assert_eq!(said(Format::Percent, true, small), "0.03%");
    assert_eq!(said(Format::Gigabytes, true, Some(0.32)), "0.32 GB");
    assert_eq!(said(Format::Rate, true, small), "34 KB/s");
    assert_eq!(said(Format::Percent, true, None), "No reading");
}

#[test]
fn a_count_has_a_comma_between_its_thousands() {
    // Goal: the readings of an hour are counted in the form of every other number of the app.
    // Method: counts on either side of a thousand and of a million.
    assert_eq!(super::grouped(0), "0");
    assert_eq!(super::grouped(999), "999");
    assert_eq!(super::grouped(3600), "3,600");
    assert_eq!(super::grouped(1_234_567), "1,234,567");
}
