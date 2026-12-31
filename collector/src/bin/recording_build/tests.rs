/// The tests whose subject is the cycles this Mac counts. CI's virtual Mac counts none, so its
/// check skips this module.
mod this_mac {
    use std::time::Instant;

    use collector::clock::Timebase;
    use collector::cost::full_speed::FULL_SPEED_HZ;
    use collector::processes::{own_pid, read_usage};
    use recording_files::build_process::Clock;

    use super::super::RecorderClock;

    #[test]
    fn a_build_rests_by_the_cycles_it_used() {
        // Goal: a build on a slow core does as much between two rests as one on a fast core, so
        // its file is as prompt in the app, whose cores macOS runs slowly.
        // Method: read the clock between two readings of this process's cycles, and give the
        // clock's time as cycles at full speed.
        let timebase = Timebase::read().unwrap();
        let cycles = || {
            let usage = read_usage(timebase, own_pid().unwrap()).unwrap().unwrap();
            u128::from(usage.cycles)
        };
        let clock = RecorderClock {
            started: Instant::now(),
            timebase,
        };

        let before = cycles();
        let cpu_ns = clock.cpu_ns().unwrap();
        let after = cycles();

        let read = u128::from(cpu_ns) * u128::from(FULL_SPEED_HZ) / 1_000_000_000;
        assert!(before <= read, "{read} cycles read after {before}");
        assert!(read <= after, "{read} cycles read before {after}");
    }
}
