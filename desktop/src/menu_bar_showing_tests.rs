//! Goal: the menu bar gives a reading as the window does, asks for attention only when it is due,
//! and never gives a missing one as a zero.
//! Method: each test tells of a second and compares what is said of one reading of it.
use collector::files::told::Cores;

use super::*;
use crate::menu_bar_choice::Choice;
use crate::menu_bar_recent::tests::recent;

const GIBIBYTE: f64 = 1_073_741_824.0;

/// What is said of `reading` where the last seconds read `values`.
fn showing(reading: Reading, values: &[(Line, f64)]) -> Showing {
    let choice = Choice::default();
    Showing::of(choice.of(reading), true, &recent(values))
}

/// The number of `reading` given as `figure`.
fn numbers(reading: Reading, figure: Figure, values: &[(Line, f64)]) -> Vec<String> {
    let mut choice = Choice::default();
    choice.of_mut(reading).figure = figure;
    Showing::of(choice.of(reading), true, &recent(values)).number
}

mod the_processor {
    use super::*;

    const BUSY: [(Line, f64); 2] = [(Line::CpuBusySum, 450.0), (Line::LogicalCpus, 18.0)];

    #[test]
    fn fills_the_share_of_its_cores_that_work() {
        assert_eq!(showing(Reading::Processor, &BUSY).share, Some(0.25));
    }

    #[test]
    fn has_a_bar_for_each_core_where_the_user_wants_one() {
        let mut choice = Choice::default();
        choice.of_mut(Reading::Processor).toggle(Form::Cores);
        let mut recent = recent(&BUSY);
        recent.take_cores(&Cores::parse("cores 1 1 50 -").unwrap());

        let showing = Showing::of(choice.of(Reading::Processor), true, &recent);

        assert_eq!(showing.cores, [Some(0.5), None]);
    }

    #[test]
    fn counts_the_cores_that_work() {
        assert_eq!(numbers(Reading::Processor, Figure::Cores, &BUSY), ["4.5"]);
    }

    #[test]
    fn says_what_it_counts_where_no_name_stands_beside_it() {
        let choice = Choice::default();

        let showing = Showing::of(choice.of(Reading::Processor), false, &recent(&BUSY));

        assert_eq!(showing.number, ["4.5 cores"]);
    }

    #[test]
    fn that_hardly_works_has_room_to_say_so() {
        let mac = Mac {
            cores: 8,
            memory_gigabytes: 48,
        };
        let mut choice = Choice::default();
        let choice = choice.of_mut(Reading::Processor);
        choice.figure = Figure::Cores;

        assert!(widest(choice, true, mac).contains(&"<0.1".to_owned()));
    }

    #[test]
    fn gives_its_share_in_percent() {
        assert_eq!(numbers(Reading::Processor, Figure::Percent, &BUSY), ["25%"]);
    }

    #[test]
    fn says_of_how_many_cores_in_words() {
        assert_eq!(
            showing(Reading::Processor, &BUSY).words(),
            "Processor 4.5 of 18 cores"
        );
    }
}

mod memory {
    use super::*;

    const USED: [(Line, f64); 2] = [
        (Line::MemoryUsed, 36.0 * GIBIBYTE),
        (Line::MemoryTotal, 48.0 * GIBIBYTE),
    ];

    fn at_pressure(pressure: f64) -> Level {
        let [used, total] = USED;
        showing(
            Reading::Memory,
            &[used, total, (Line::MemoryPressure, pressure)],
        )
        .level
    }

    #[test]
    fn gives_what_is_used() {
        assert_eq!(numbers(Reading::Memory, Figure::Used, &USED), ["36 GB"]);
    }

    #[test]
    fn gives_what_is_free() {
        assert_eq!(numbers(Reading::Memory, Figure::Free, &USED), ["12 GB"]);
    }

    #[test]
    fn is_at_ease_as_long_as_macos_is() {
        assert_eq!(at_pressure(0.0), Level::Usual);
    }

    #[test]
    fn is_high_once_macos_warns() {
        assert_eq!(at_pressure(1.0), Level::High);
    }

    #[test]
    fn is_critical_once_macos_says_so() {
        assert_eq!(at_pressure(2.0), Level::Critical);
    }
}

mod graphics {
    use super::*;

    fn at(percent: f64) -> Showing {
        showing(Reading::Graphics, &[(Line::GpuActive, percent)])
    }

    #[test]
    fn is_at_ease_below_four_fifths() {
        assert_eq!(at(79.0).level, Level::Usual);
    }

    #[test]
    fn is_high_from_four_fifths_on() {
        assert_eq!(at(80.0).level, Level::High);
    }

    #[test]
    fn is_critical_with_nothing_left() {
        assert_eq!(at(95.0).level, Level::Critical);
    }

    #[test]
    fn that_worked_a_little_did_not_rest() {
        assert_eq!(at(0.3).number, ["<1%"]);
    }

    #[test]
    fn that_rested_reads_zero() {
        assert_eq!(at(0.0).number, ["0%"]);
    }
}

mod a_battery {
    use super::*;

    fn at(percent: f64) -> Level {
        showing(Reading::Battery, &[(Line::BatteryCharge, percent)]).level
    }

    #[test]
    fn is_at_ease_above_a_fifth() {
        assert_eq!(at(21.0), Level::Usual);
    }

    #[test]
    fn is_low_from_a_fifth_down() {
        assert_eq!(at(20.0), Level::High);
    }

    #[test]
    fn is_about_to_end_from_a_tenth_down() {
        assert_eq!(at(10.0), Level::Critical);
    }
}

mod a_reading_nobody_read {
    use super::*;

    #[test]
    fn has_no_share_and_says_so() {
        let memory = showing(Reading::Memory, &[]);

        assert_eq!(memory.share, None);
        assert_eq!(memory.number, ["–"]);
        assert_eq!(memory.words(), "Memory no reading");
    }

    #[test]
    fn leaves_what_two_ways_come_to_unknown() {
        let read = [(Line::DiskRead, 1e6)];

        assert_eq!(numbers(Reading::Disk, Figure::Total, &read), ["–"]);
    }

    #[test]
    fn leaves_the_other_way_as_it_was_read() {
        let received = [(Line::NetworkReceived, 1.2e6)];

        assert_eq!(
            numbers(Reading::Network, Figure::Split, &received),
            ["↓ 1.2 MB/s", "↑ –"]
        );
    }
}

mod a_network_in_bits {
    use super::*;

    const MOVED: [(Line, f64); 2] = [
        (Line::NetworkReceived, 12_500_000.0),
        (Line::NetworkSent, 4_000.0),
    ];

    #[test]
    fn gives_eight_for_each_byte() {
        assert_eq!(
            numbers(Reading::Network, Figure::SplitBits, &MOVED),
            ["↓ 100 Mbps", "↑ 32 kbps"]
        );
    }

    #[test]
    fn gives_both_ways_together() {
        assert_eq!(
            numbers(Reading::Network, Figure::TotalBits, &MOVED),
            ["100 Mbps"]
        );
    }

    #[test]
    fn says_so_in_words() {
        let mut choice = Choice::default();
        choice.of_mut(Reading::Network).figure = Figure::SplitBits;

        let showing = Showing::of(choice.of(Reading::Network), true, &recent(&MOVED));

        assert_eq!(showing.words(), "Network 100 Mbps in, 32 kbps out");
    }
}

#[test]
fn a_disk_gives_both_ways_together() {
    let moved = [(Line::DiskRead, 1e6), (Line::DiskWritten, 2e6)];

    assert_eq!(numbers(Reading::Disk, Figure::Total, &moved), ["3.0 MB/s"]);
}

#[test]
fn a_temperature_reads_in_fahrenheit_where_the_user_wants_it() {
    let heat = [(Line::CpuCelsius, 60.0)];

    assert_eq!(
        numbers(Reading::Temperature, Figure::Fahrenheit, &heat),
        ["140°"]
    );
}

#[test]
fn fans_at_rest_are_off() {
    assert_eq!(
        showing(Reading::Fans, &[(Line::FanMean, 0.0)]).words(),
        "Fans off"
    );
}

#[test]
fn power_reads_in_watts() {
    assert_eq!(
        numbers(Reading::Power, Figure::Watts, &[(Line::Power, 18.4)]),
        ["18 W"]
    );
}
