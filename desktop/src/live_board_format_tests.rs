use super::{ChartFormat, Format};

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
    let cores = |value| Format::Cores.in_column(value);

    assert_eq!(Format::Cores.column_unit(), Some("cores"));
    assert_eq!([cores(Some(8.27)), cores(Some(11.0))], ["8.3", "11.0"]);
    assert_eq!([cores(Some(0.0)), cores(Some(0.01))], ["0", "<0.1"]);
    assert_eq!(cores(None), "No reading");
    assert_eq!(Format::Rate.column_unit(), None);
    assert_eq!(Format::Rate.in_column(Some(0.5)), "500 KB/s");
}

#[test]
fn an_axis_in_the_billions_ends_at_a_short_limit() {
    // Goal: a graph of a large count labels its axis as short as its readings.
    // Method: label a round limit of each size, with and without a decimal.
    assert_eq!(Format::Events.limit(15e9, true), "15G/s");
    assert_eq!(Format::Events.limit(1.5e6, true), "1.5M/s");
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

    assert_eq!(said(Format::Cores, false, small), "<0.1 cores");
    assert_eq!(said(Format::Cores, true, small), "0.03 cores");
    assert_eq!(said(Format::Watts, true, small), "0.03 W");
    assert_eq!(said(Format::Gigabytes, true, Some(0.32)), "0.32 GB");
    assert_eq!(said(Format::Rate, true, small), "34 KB/s");
    assert_eq!(said(Format::Cores, true, None), "No reading");
}
