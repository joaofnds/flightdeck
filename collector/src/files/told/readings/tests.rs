use recording_files::lines::Line;
use recording_files::machine::code;
use recording_files::second::{MachineValue, Second, Series, Tick};

use super::{LINES, Readings};
use crate::files::told::LINE_BYTES_MAX;

const GIB: f64 = 1_073_741_824.0;

/// The value of reading `name`, the whole Mac's or its first instance's.
fn value(name: &str, value: i64) -> MachineValue {
    MachineValue {
        series: Series {
            reading: code(name),
            instance: 0,
        },
        value,
    }
}

/// Second 1,800,000,000 as tick 7 read it, holding `machine`.
fn second(mut machine: Vec<MachineValue>) -> Second {
    machine.sort_by_key(|value| value.series);
    let mut second = Second::new();
    second.tick = Tick {
        tick: 7,
        wall_ns: 1_800_000_000_250_000_000,
        continuous_ns: 7_000_000_000,
        awake_ns: 7_000_000_000,
        elapsed_ns: Some(1_000_000_000),
        sources: 0,
    };
    second.machine = machine;
    second
}

#[test]
fn a_recorded_second_travels_in_one_line() {
    // Goal: the app can show the newest second without reading it from the files.
    // Method: read a second with a half-busy CPU and 8 GiB of memory, and parse its line.
    let recorded = second(vec![
        value("cpu_user_ticks", 50),
        value("cpu_system_ticks", 0),
        value("cpu_nice_ticks", 0),
        value("cpu_idle_ticks", 50),
        value("memory_total_bytes", 8 * 1_073_741_824),
    ]);

    let readings = Readings::of(&recorded);
    let told = Readings::parse(readings.encode(&mut [0; LINE_BYTES_MAX])).unwrap();

    assert_eq!(told, readings);
    assert_eq!(told.tick, 7);
    assert_eq!(told.wall_second, 1_800_000_000);
    assert_eq!(told.value(Line::CpuBusySum), Some(50.0));
    assert_eq!(told.value(Line::LogicalCpus), Some(1.0));
    assert_eq!(told.value(Line::MemoryTotal), Some(8.0 * GIB));
}

#[test]
fn a_reading_the_second_lacks_stays_missing() {
    // Goal: a missing reading never reaches the app as a zero.
    // Method: tell a second that holds no reading of the whole Mac.
    let recorded = second(Vec::new());

    let readings = Readings::of(&recorded);
    let mut buffer = [0; LINE_BYTES_MAX];
    let line = readings.encode(&mut buffer);

    assert_eq!(
        line,
        "readings 1 7 1800000000 - - - - - - - - - - - - - - - -"
    );
    assert_eq!(Readings::parse(line).unwrap().values, [None; LINES.len()]);
}

#[test]
fn the_widest_readings_fit_one_pipe_write_without_allocating() {
    // Goal: every value can travel in a single pipe write without allocating.
    // Method: round trip the longest number in every field with allocator counting.
    let readings = Readings {
        tick: u64::MAX,
        wall_second: u64::MAX,
        values: [Some(-f64::MIN_POSITIVE); LINES.len()],
    };
    let mut buffer = [0; LINE_BYTES_MAX];

    let calls = crate::allocator_count::allocator_calls_in(|| {
        let line = readings.encode(&mut buffer);
        assert!(line.len() < LINE_BYTES_MAX);
        assert_eq!(Readings::parse(line), Some(readings));
    });

    assert_eq!(calls, 0);
}

/// Asserts that `line` gives no readings.
fn refuses(line: &str) {
    assert_eq!(Readings::parse(line), None, "{line}");
}

mod when_the_line_is_not_whole {
    use super::refuses;

    #[test]
    fn refuses_another_version() {
        // Goal: a line of another build's shape never reads as this one's.
        // Method: change the version alone.
        refuses("readings 2 7 8 - - - - - - - - - - - - - -");
    }

    #[test]
    fn refuses_a_value_too_few() {
        // Goal: a cut line never moves a value to another reading.
        // Method: leave the last value out.
        refuses("readings 1 7 8 - - - - - - - - - - - - - - -");
    }

    #[test]
    fn refuses_a_value_too_many() {
        // Goal: a longer line never reads as this one's.
        // Method: add a value after the last.
        refuses("readings 1 7 8 - - - - - - - - - - - - - - - - -");
    }

    #[test]
    fn refuses_a_word() {
        // Goal: only a number or the mark of a missing one is a value.
        // Method: put a word in the first value's place.
        refuses("readings 1 7 8 busy - - - - - - - - - - - - - - -");
    }

    #[test]
    fn refuses_what_no_reading_can_be() {
        // Goal: no value without a size reaches a bar.
        // Method: put infinity, which parses as a float, in the first value's place.
        refuses("readings 1 7 8 inf - - - - - - - - - - - - - - -");
    }

    #[test]
    fn refuses_a_signed_tick() {
        // Goal: a tick is a plain count.
        // Method: write the tick with a sign Rust's own parser takes.
        refuses("readings 1 +7 8 - - - - - - - - - - - - - - - -");
    }
}
