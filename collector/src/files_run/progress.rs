//! One current report on either side of each append. The seal thread only copies its
//! last result under the lock. Neither a pipe write nor a disk operation holds the lock.
use std::io;
use std::sync::{Arc, Mutex};

use collector::clock::Timebase;
use collector::diagnostics;
use collector::files::told::{self, Apps, Cores, Progress, Readings, Reason};
use recording_files::lifecycle::{ChildBuild, Cleanup, Outcome, Sealer};
use recording_files::open_file::Programs;
use recording_files::second::Second;
use recording_files::work::WorkSum;

use super::{TICK_PERIOD_NS, checkpoint::Position, tell};

#[derive(Default)]
pub(super) struct Seals {
    tick: u64,
    deferred: bool,
    backlog: Option<(u64, u64)>,
    cleanup: Option<Cleanup>,
}

impl Seals {
    pub(super) fn observe(&mut self, sealer: &Sealer<ChildBuild>, continuous_ns: u64) {
        self.tick = sealer.sealed_tick();
        self.cleanup = sealer.cleanup();
        self.deferred = sealer.has_deferred_seals();
        self.backlog = sealer
            .backlog_age_seconds()
            .map(|age| (continuous_ns, age.saturating_mul(TICK_PERIOD_NS)));
    }

    fn age_ns(&self, now_ns: u64) -> u64 {
        self.backlog
            .map_or(0, |(at, age)| age.saturating_add(now_ns.saturating_sub(at)))
    }
}

pub(super) struct Reporter {
    pub(super) seals: Arc<Mutex<Seals>>,
    pub(super) current: Progress,
    pub(super) checkpoint: Position,
    requested: bool,
    previous: Option<Reason>,
    work: WorkSum,
}

impl Reporter {
    pub(super) fn new() -> Self {
        Self {
            seals: Arc::default(),
            current: Progress::default(),
            checkpoint: Position::default(),
            requested: std::env::var_os(told::PROGRESS_ENV).is_some_and(|value| value == "1"),
            previous: None,
            work: WorkSum::new(),
        }
    }

    pub(super) fn writing(
        &mut self,
        tick: u64,
        lost_values: u64,
        interfaces_failed: bool,
        checkpoint: io::Result<Position>,
    ) -> io::Result<()> {
        let skipped = tick.strict_sub(self.current.sampled).strict_sub(1);
        self.current.sampled = tick;
        self.current.lost_ticks = self.current.lost_ticks.strict_add(skipped);
        self.current.lost_values = self.current.lost_values.saturating_add(lost_values);
        self.current.interfaces_failed = interfaces_failed;
        self.checkpoint = checkpoint.inspect_err(|_| {
            self.current.lost_ticks = self.current.lost_ticks.strict_add(1);
            self.checkpoint_failed();
        })?;
        self.current.reason = Reason::Writing;
        self.publish();
        Ok(())
    }

    pub(super) fn outcome(
        &mut self,
        outcome: Outcome,
        checkpoint: io::Result<Position>,
    ) -> io::Result<()> {
        let tick = self.current.sampled;
        let (reason, pause) = match outcome {
            Outcome::Written => (Reason::Recording, None),
            Outcome::Paused => (Reason::DiskFull, Some("the disk is full")),
            Outcome::ReserveUnavailable => (
                Reason::Reserve,
                Some("the recording's disk reserve is unavailable"),
            ),
            Outcome::Backlog => (
                Reason::Backlog,
                Some("waiting for room in the open directory"),
            ),
            Outcome::Gap { .. } => (Reason::Gap, Some("writing a sample failed")),
        };
        if outcome == Outcome::Written {
            self.current.appended = tick;
        } else {
            self.current.lost_ticks = self.current.lost_ticks.strict_add(1);
        }
        self.checkpoint = checkpoint.inspect_err(|_| self.checkpoint_failed())?;
        if self.previous != Some(reason) {
            transition(tick, outcome, pause);
            self.previous = Some(reason);
        }
        self.current.reason = reason;
        self.publish();
        Ok(())
    }

    /// Tells what `second` read, once it is written, so what the app shows of it is recorded.
    /// Leaves its values sorted by series, as a line reads them, since a tick fills them in the
    /// order it reads the Mac.
    pub(super) fn readings(&mut self, second: &mut Second, programs: &impl Programs) {
        self.readings_to(second, programs, tell);
    }

    fn readings_to(
        &mut self,
        second: &mut Second,
        programs: &impl Programs,
        mut send: impl FnMut(&[&str]),
    ) {
        assert_eq!(second.tick.tick, self.current.appended);
        if !self.requested {
            return;
        }

        second.machine.sort_unstable_by_key(|value| value.series);
        let mut buffer = [0; told::LINE_BYTES_MAX];
        send(&[Readings::of(second).encode(&mut buffer)]);
        send(&[Cores::of(second).encode(&mut buffer)]);
        // The app reads the Apps of a second that tells of none from the files.
        for apps in Apps::of(second, programs, &mut self.work) {
            send(&[apps.encode(&mut buffer)]);
        }
    }

    pub(super) fn checkpoint_failed(&mut self) {
        self.current.reason = Reason::Checkpoint;
        self.publish();
    }

    pub(super) fn publish(&mut self) {
        self.publish_to(tell);
    }

    fn publish_to(&mut self, mut send: impl FnMut(&[&str])) {
        let seals = self
            .seals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.current.sealed = seals.tick;
        self.current.deferred = seals.deferred;
        self.current.durable = self.checkpoint.durable;
        self.current.backlog_ns = self
            .checkpoint
            .age_ns
            .max(seals.age_ns(self.checkpoint.continuous_ns));
        let cleanup = seals.cleanup;
        drop(seals);

        if self.requested {
            let mut buffer = [0; told::LINE_BYTES_MAX];
            if self.current.sampled != 0 {
                send(&[self.current.encode(&mut buffer)]);
            }
            // Repeat after each result, so even a dropped all-clear repairs itself.
            if self.current.reason != Reason::Writing
                && let Some(cleanup) = cleanup
            {
                send(&[told::cleanup_encode(&cleanup, &mut buffer)]);
            }
        }
    }
}

/// Report each change of state even when per-tick progress was not requested. A run of
/// failed writes costs one diagnostic even if the status pipe stays full.
fn transition(tick: u64, outcome: Outcome, pause: Option<&str>) {
    let Some(reason) = pause else {
        tell(&[told::RECORDING]);
        diagnostics::error(format_args!("collector: tick {tick} records"));
        return;
    };
    tell(&[told::PAUSED, reason]);
    if let Outcome::Gap { error, cleanup } = outcome {
        diagnostics::error(format_args!(
            "collector: tick {tick} is a gap, write failed with {error:?}, cleanup {cleanup:?}"
        ));
    } else {
        diagnostics::error(format_args!(
            "collector: tick {tick} paused the recording, {reason}"
        ));
    }
}

#[derive(Default)]
pub(super) struct AppendTimes {
    attempts: u64,
    longest: u64,
    crossed: u64,
    already_late: u64,
}

impl AppendTimes {
    pub(super) fn observe(&mut self, start: u64, end: u64, deadline: u64) {
        self.attempts = self.attempts.strict_add(1);
        self.longest = self.longest.max(end.strict_sub(start));
        if start >= deadline {
            self.already_late = self.already_late.strict_add(1);
        } else if end >= deadline {
            self.crossed = self.crossed.strict_add(1);
        }
    }

    pub(super) fn report(&self, timebase: Timebase) {
        let longest = match timebase.nanoseconds(self.longest) {
            Ok(ns) => ns,
            Err(error) => {
                diagnostics::error(format_args!("collector: timing appends failed: {error}"));
                return;
            }
        };
        diagnostics::error(format_args!(
            "append: {} attempts, longest {longest} ns, {} crossed next deadline, {} started late",
            self.attempts, self.crossed, self.already_late
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::{AppendTimes, Apps, Position, Reason, Reporter};
    use collector::files::told::LINE_APPS_MAX;
    use model::programs::Program;
    use recording_files::apps::KeyKind;
    use recording_files::lifecycle::Outcome;
    use recording_files::machine::code;
    use recording_files::second::{
        Attribution, MachineValue, PROCESS_READINGS, ProcessIdentity, SecondProcess, Series,
        USER_NS, Usage,
    };
    use recording_files::work::AppHash;

    #[test]
    fn cleanup_repeats_even_if_the_first_sample_never_arrives() {
        // Goal: a completed pass is independent of the first tick and of missed reports.
        // Method: publish before sampling, then ignore a result and read the next one.
        let mut reporter = Reporter::new();
        reporter.requested = true;
        reporter.seals.lock().unwrap().cleanup = Some(super::Cleanup {
            remaining: 1,
            ..super::Cleanup::default()
        });
        let mut lines = Vec::new();

        reporter.publish_to(|parts| lines.push(parts.concat()));
        assert_eq!(lines, ["cleanup 1 0 1 0 0"]);
        reporter.current.sampled = 1;
        reporter.current.appended = 1;
        reporter.publish_to(|_| {});
        lines.clear();
        reporter.publish_to(|parts| lines.push(parts.concat()));

        assert_eq!(lines.len(), 2);
        assert_eq!(super::Progress::parse(&lines[0]), Some(reporter.current));
        assert_eq!(lines[1], "cleanup 1 0 1 0 0");
    }

    #[test]
    fn a_written_second_tells_its_readings_to_an_app_that_asked() {
        // Goal: the app hears the newest second's readings without reading the files.
        // Method: write a second whose values stand in the order they were read, not sorted, and
        // read what the reporter sends of it once it was asked to.
        let mut reporter = Reporter::new();
        reporter.requested = true;
        let mut second = super::Second::new();
        second.tick.tick = 1;
        second.tick.wall_ns = 5_000_000_000;
        for (name, value) in [("cpu_user_ticks", 0), ("memory_total_bytes", 8)] {
            second.machine.push(MachineValue {
                series: Series {
                    reading: code(name),
                    instance: 0,
                },
                value,
            });
        }
        assert!(!second.machine.is_sorted_by_key(|value| value.series));
        reporter.current.sampled = 1;
        reporter
            .outcome(Outcome::Written, Ok(Position::default()))
            .unwrap();
        let mut lines = Vec::new();

        reporter.readings_to(&mut second, &program, |parts| lines.push(parts.concat()));

        assert_eq!(
            lines,
            [
                "readings 1 1 5 - - - - 8e0 - - - - - - - - - - -",
                "cores 1 1"
            ]
        );
    }

    #[test]
    fn a_written_second_tells_what_each_of_its_apps_did() {
        // Goal: the app hears which Apps kept the Mac busy without reading the files.
        // Method: write a second a second after the last, in which one App more worked than a line
        // tells of, and read the lines the reporter sends of it after its readings and its cores.
        let mut reporter = Reporter::new();
        reporter.requested = true;
        let mut second = super::Second::new();
        second.tick.tick = 1;
        second.tick.elapsed_ns = Some(1_000_000_000);
        let workers = 0..WORKERS.len();
        for number in workers.clone() {
            let number = u32::try_from(number).unwrap();
            second.processes.push(working(number));
        }
        reporter.current.appended = 1;
        let mut lines = Vec::new();

        reporter.readings_to(&mut second, &worker, |parts| lines.push(parts.concat()));

        let told = lines[2..].iter().map(|line| Apps::parse(line).unwrap());
        let told: Vec<_> = told.collect();
        assert_eq!(told.len(), 2);
        assert_eq!((told[0].tick, told[0].elapsed_ns), (1, 1_000_000_000));
        let mut apps: Vec<_> = told.iter().flat_map(|line| line.apps().to_vec()).collect();
        apps.sort();
        let named = |name: &[u8]| (AppHash::of(KeyKind::Executable, name), 30_000_000);
        let mut worked = workers
            .map(|number| named(WORKERS[number]))
            .collect::<Vec<_>>();
        worked.sort();
        assert_eq!(apps, worked);
    }

    /// The names of one App more than a line tells of.
    const WORKERS: [&[u8]; LINE_APPS_MAX + 1] = [
        b"a", b"b", b"c", b"d", b"e", b"f", b"g", b"h", b"i", b"j", b"k", b"l",
    ];

    fn worker(number: u32) -> Program<'static> {
        Program {
            executable_name: WORKERS[usize::try_from(number).unwrap()],
            app_path: None,
        }
    }

    /// A process of `program` that worked for 30 ms.
    fn working(program: u32) -> SecondProcess {
        let mut values = [0; PROCESS_READINGS];
        values[USER_NS] = 30_000_000;
        SecondProcess {
            identity: ProcessIdentity {
                pid: 100,
                unique_id: 100,
                pid_version: 0,
                start_awake_ns: 0,
            },
            program,
            usage: Usage::read(values),
            attribution: Attribution::App,
        }
    }

    fn program(_: u32) -> Program<'static> {
        Program {
            executable_name: b"worker",
            app_path: None,
        }
    }

    #[test]
    fn a_run_no_app_asked_keeps_its_readings_to_itself() {
        // Goal: a run on the command line prints its state alone.
        // Method: write a second and read what a reporter that was not asked sends of it.
        let mut reporter = Reporter::new();
        reporter.requested = false;
        let mut second = super::Second::new();
        second.tick.tick = 1;
        reporter.current.appended = 1;
        let mut lines = Vec::new();

        reporter.readings_to(&mut second, &program, |parts| lines.push(parts.concat()));

        assert_eq!(lines, Vec::<String>::new());
    }

    #[test]
    fn only_an_outstanding_seal_ages_between_passes() {
        // Goal: a blocked pass cannot freeze backlog age, even for a newly closed part.
        // Method: advance continuous time from a zero-age backlog, then from an empty one.
        let mut seals = super::Seals {
            backlog: Some((20, 0)),
            ..super::Seals::default()
        };

        assert_eq!(seals.age_ns(18), 0);
        assert_eq!(seals.age_ns(50), 30);
        seals.backlog = Some((50, 30));
        assert_eq!(seals.age_ns(80), 60);
        seals.backlog = None;
        assert_eq!(seals.age_ns(100), 0);
    }

    #[test]
    fn only_a_deadline_reached_during_the_append_counts_against_the_writer() {
        // Goal: a late source read cannot by itself justify a writer queue.
        // Method: bracket the deadline, including an append starting exactly on it.
        let mut times = AppendTimes::default();

        times.observe(1, 9, 10);
        times.observe(19, 20, 20);
        times.observe(29, 34, 30);
        times.observe(40, 50, 40);

        assert_eq!(times.attempts, 4);
        assert_eq!(times.longest, 10);
        assert_eq!(times.crossed, 2);
        assert_eq!(times.already_late, 1);
    }

    #[test]
    fn a_failed_checkpoint_before_the_next_append_still_counts_the_sample() {
        // Goal: a checkpoint failure loses a sampled tick even if it prevents the append.
        // Method: fail between acquisition and writing. Report the late sync at shutdown.
        let mut reporter = Reporter::new();
        let pending = Position {
            durable: 0,
            age_ns: 10,
            continuous_ns: 0,
        };
        reporter.writing(1, 0, false, Ok(pending)).unwrap();
        reporter.outcome(Outcome::Written, Ok(pending)).unwrap();

        let failed = reporter.writing(3, 5, true, Err(std::io::ErrorKind::TimedOut.into()));

        assert!(failed.is_err());
        assert_eq!(reporter.current.sampled, 3);
        assert_eq!(reporter.current.appended, 1);
        assert_eq!(reporter.current.lost_ticks, 2);
        assert_eq!(reporter.current.lost_values, 5);
        assert_eq!(reporter.current.durable, 0);
        reporter.checkpoint = Position {
            durable: 1,
            age_ns: 0,
            continuous_ns: 0,
        };
        reporter.seals.lock().unwrap().tick = 1;
        reporter.publish();
        assert_eq!(reporter.current.durable, 1);
        assert_eq!(reporter.current.sealed, 1);
        assert_eq!(reporter.current.reason, Reason::Checkpoint);
    }

    #[test]
    fn a_stalled_append_leaves_the_previous_position_visible_until_confirmation() {
        // Goal: a failed checkpoint can never make a pending tick look durable.
        // Method: withhold the second result after a good write. Then fail its checkpoint.
        let mut reporter = Reporter::new();
        let pending = Position {
            durable: 0,
            age_ns: 7,
            continuous_ns: 0,
        };
        reporter.writing(1, 2, false, Ok(pending)).unwrap();
        reporter.outcome(Outcome::Written, Ok(pending)).unwrap();

        reporter
            .writing(
                2,
                1,
                true,
                Ok(Position {
                    durable: 1,
                    age_ns: 0,
                    continuous_ns: 0,
                }),
            )
            .unwrap();

        assert_eq!(reporter.current.reason, Reason::Writing);
        assert_eq!(reporter.current.sampled, 2);
        assert_eq!(reporter.current.appended, 1);
        assert_eq!(reporter.current.durable, 1);
        assert_eq!(reporter.current.lost_values, 3);
        assert!(reporter.current.interfaces_failed);
        let failed = reporter.outcome(Outcome::Written, Err(std::io::ErrorKind::TimedOut.into()));
        assert!(failed.is_err());
        assert_eq!(reporter.current.reason, Reason::Checkpoint);
        assert_eq!(reporter.current.appended, 2);
        assert_eq!(reporter.current.durable, 1);
    }
}
