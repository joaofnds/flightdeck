use recording_files::machine::code;
use recording_files::second::{MachineValue, Second, Series, Tick};

use super::{CORES_MAX, Cores};
use crate::files::told::LINE_BYTES_MAX;

/// A second whose cores were busy for each of `percents`, none for one it does not hold.
fn second(percents: &[Option<i64>]) -> Second {
    let mut second = Second::new();
    second.tick = Tick {
        tick: 7,
        wall_ns: 1_800_000_000_250_000_000,
        continuous_ns: 7_000_000_000,
        awake_ns: 7_000_000_000,
        elapsed_ns: Some(1_000_000_000),
        sources: 0,
    };
    for (core, percent) in (0..).zip(percents) {
        let Some(percent) = percent else { continue };
        let ticks = [
            ("cpu_user_ticks", *percent),
            ("cpu_system_ticks", 0),
            ("cpu_nice_ticks", 0),
            ("cpu_idle_ticks", 100 - percent),
        ];
        second
            .machine
            .extend(ticks.map(|(name, value)| MachineValue {
                series: Series {
                    reading: code(name),
                    instance: core,
                },
                value,
            }));
    }
    second.machine.sort_by_key(|value| value.series);
    second
}

#[test]
fn each_core_travels_in_one_line() {
    // Goal: the app can show what each core does without reading the files.
    // Method: encode a second of three cores and parse the line.
    let cores = Cores::of(&second(&[Some(0), Some(37), Some(100)]));

    let mut buffer = [0; LINE_BYTES_MAX];
    let line = cores.encode(&mut buffer);

    assert_eq!(line, "cores 1 7 0 37 100");
    assert_eq!(Cores::parse(line), Some(cores));
}

#[test]
fn a_second_without_cores_tells_none() {
    // Goal: a missing reading never reaches the app as cores at rest.
    // Method: encode a second that read no core and parse the line.
    let cores = Cores::of(&second(&[]));

    let mut buffer = [0; LINE_BYTES_MAX];
    let line = cores.encode(&mut buffer);

    assert_eq!(line, "cores 1 7");
    assert_eq!(Cores::parse(line).unwrap().busy_percents(), []);
}

#[test]
fn a_core_the_second_lacks_stays_missing() {
    // Goal: a core macOS left out is not one at rest.
    // Method: encode a second that names cores 0 and 2 of what it counts as two.
    let cores = Cores::of(&second(&[Some(50), None, Some(50)]));

    let mut buffer = [0; LINE_BYTES_MAX];

    assert_eq!(cores.encode(&mut buffer), "cores 1 7 50 -");
}

#[test]
fn the_most_cores_fit_one_line() {
    // Goal: no Mac has more cores than a line has room for.
    // Method: encode more busy cores than are told, and parse the line.
    let cores = Cores::of(&second(&[Some(100); CORES_MAX + 1]));

    let told = Cores::parse(cores.encode(&mut [0; LINE_BYTES_MAX])).unwrap();

    assert_eq!(told.busy_percents(), [Some(100); CORES_MAX]);
}

mod a_line {
    use super::*;

    fn refuses(line: &str) {
        assert_eq!(Cores::parse(line), None);
    }

    #[test]
    fn refuses_another_version() {
        // Goal: a line of another build's shape never reads as this one's.
        // Method: change the version alone.
        refuses("cores 2 7 50");
    }

    #[test]
    fn refuses_more_than_all_of_a_core() {
        // Goal: only a share is a core's reading.
        // Method: go one percent past it.
        refuses("cores 1 7 101");
    }

    #[test]
    fn refuses_a_core_too_many() {
        // Goal: a line longer than any this build writes is not one of its own.
        // Method: name one core more than are told.
        refuses(&format!("cores 1 7{}", " 1".repeat(CORES_MAX + 1)));
    }
}
