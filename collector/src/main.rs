#[cfg(debug_assertions)]
mod files_run;
mod owner;
mod stop;

#[cfg(test)]
mod identity_report;
#[cfg(test)]
use collector as identity_report_source;

#[cfg(test)]
mod owner_run_tests;

use std::ffi::c_int;
use std::io::{self, Write};
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::time::Duration;

use collector::clock::{self, Timebase};
use collector::collector::{Capacities, Collector};
use collector::cost::{Meter, Source};
use collector::diagnostics::{self, Group, Role};
use collector::recording::{self, Registration};
use collector::ring::{DEFAULT_RING, DictionaryCapacity, ObservationTimes, Place, Shape, Writer};
use collector::run_report::{self, Mark, Markers, Span};
use collector::schedule::Schedule;
use collector::tracker::EVENTS_PER_TICK_MAX;
use collector::u64_from_usize;

use collector::publication::Publication;

const QOS_CLASS_DEFAULT: u32 = 0x15;
const TICK_PERIOD_NS: u64 = 1_000_000_000;
const TICKS_PER_WINDOW: u64 = 10;
const TICKS_PER_MINUTE: u64 = 60;
const DEFAULT_LOOK_INTERVAL: Duration = Duration::ZERO;
/// The ticks the ring holds, two minutes of them, so a reader that stops for less loses none.
const RING_SLOTS: u64 = 120;
/// The most events 121 ticks in a row held across the user's recording, measured on 2026-10-30
/// over 34,462,946 events in 152 runs.
const EVENTS_IN_121_TICKS_MAX: usize = 584_210;
/// The process events the ring's log holds. The log holds the events of the ticks in the ring
/// while the writer logs the next tick's. A burst past the log's room drops its events at
/// admission and counts them by kind.
const RING_EVENTS: usize = 655_360;
// The log holds the events of the 120 ticks in the ring and the tick the writer logs, as many
// as any 121 ticks in a row held.
const _: () = assert!(RING_EVENTS >= EVENTS_IN_121_TICKS_MAX);
// A new ring has room for the most events one tick admits.
const _: () = assert!(RING_EVENTS >= EVENTS_PER_TICK_MAX);
// A persister of 0.2.6 refuses a ring whose log holds more than 1,966,080 events.
const _: () = assert!(RING_EVENTS <= 1_966_080);

unsafe extern "C" {
    fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: c_int) -> c_int;
}

fn main() {
    // A test build records into the recording's files when asked to; a release build has no
    // such mode until the switch.
    #[cfg(debug_assertions)]
    if let Ok(arguments) = collector::arguments("collector")
        && let Some(files) = files_run::options(&arguments)
    {
        diagnostics::install(Role::Collector);
        if let Err(error) = files_run::told_output_prepare() {
            diagnostics::error(format_args!(
                "collector: preparing the app's lines: {error}"
            ));
        }
        files_run::tell(&[collector::files::told::PROTOCOL]);
        let status = match files {
            Err(usage) => {
                diagnostics::error(format_args!("{usage}"));
                files_run::tell(&[&files_run::stopped_text(&usage)]);
                2
            }
            Ok(options) => match files_run::run(&options) {
                Ok(()) => 0,
                Err(error) => {
                    diagnostics::error(format_args!("collector: {error}"));
                    files_run::tell(&[&files_run::stopped_line(&error)]);
                    1
                }
            },
        };
        diagnostics::exit(status);
    }
    // Public startup becomes the recording controller before any diagnostics thread exists.
    // Only a worker bearing the current cohort authority enters acquisition directly.
    let parsed = collector::arguments("collector")
        .and_then(|arguments| options_from(&arguments).map(|options| (arguments, options)));
    let (arguments, options) = match parsed {
        Ok(parsed) => parsed,
        Err(usage) => {
            diagnostics::install(Role::Collector);
            diagnostics::error(format_args!("{usage}"));
            diagnostics::exit(2);
        }
    };
    if options.recorder_authority.is_none() {
        use std::os::unix::process::CommandExt;
        let error = match collector::helpers::helper("recorder") {
            Ok(recorder) => std::process::Command::new(recorder).args(arguments).exec(),
            Err(error) => error,
        };
        diagnostics::install(Role::Collector);
        diagnostics::error(format_args!("cannot start recorder: {error}"));
        diagnostics::exit(1);
    }

    diagnostics::install(Role::Collector);
    let status = match run(&options) {
        Ok(()) => 0,
        Err(error) => {
            diagnostics::error(format_args!("collector: {error}"));
            exit_status(&error)
        }
    };
    diagnostics::exit(status);
}

/// The status a run that failed with `error` exits with: the one that tells the recorder not to
/// start the collector again where the recording's control file is of another build, and 1,
/// which the recorder retries, otherwise.
fn exit_status(error: &io::Error) -> i32 {
    if recording::control::is_other_build(error) {
        i32::from(recording::child::OTHER_BUILD_EXIT_STATUS)
    } else {
        1
    }
}

#[derive(Debug, PartialEq)]
struct Options {
    seconds: Option<NonZeroU64>,
    look_interval: Duration,
    ring_name: String,
    /// The directory of the ring's lock file, which a ring other than the user's own names.
    ring_directory: Option<PathBuf>,
    recording: Option<PathBuf>,
    parent_pid: Option<i32>,
    recorder_authority: Option<collector::ring::Identity>,
}

fn options_from(arguments: &[String]) -> Result<Options, String> {
    let usage = || {
        "usage: collector [--seconds N] [--rescan-ms N] [--ring NAME] \
        [--ring-directory PATH] [--recording PATH] [--parent-pid PID]"
            .to_owned()
    };
    let mut options = Options {
        seconds: None,
        look_interval: DEFAULT_LOOK_INTERVAL,
        ring_name: DEFAULT_RING.to_owned(),
        ring_directory: None,
        recording: None,
        parent_pid: None,
        recorder_authority: None,
    };

    for pair in arguments.chunks(2) {
        match pair {
            [flag, seconds] if flag == "--seconds" => {
                options.seconds = Some(seconds.parse().map_err(|_| usage())?);
            }
            [flag, milliseconds] if flag == "--rescan-ms" => {
                options.look_interval =
                    Duration::from_millis(milliseconds.parse().map_err(|_| usage())?);
            }
            [flag, ring] if flag == "--ring" => options.ring_name.clone_from(ring),
            [flag, path] if flag == "--ring-directory" => {
                options.ring_directory = Some(PathBuf::from(path));
            }
            [flag, path] if flag == "--recording" => options.recording = Some(PathBuf::from(path)),
            [flag, authority] if flag == "--recorder-authority" => {
                options.recorder_authority =
                    Some(recording::parse_identity(authority).map_err(|_| usage())?);
            }
            [flag, parent] if flag == "--parent-pid" => {
                options.parent_pid = Some(owner::parse_parent_pid(parent).map_err(|()| usage())?);
            }
            _ => return Err(usage()),
        }
    }

    // Each flag took the word after it, so the words came in pairs.
    assert!(arguments.len().is_multiple_of(2));
    Ok(options)
}

fn run(options: &Options) -> io::Result<()> {
    let owner = owner::Owner::bind(options.parent_pid)?;
    run_set_qos_class_default()?;
    let _stop = stop::Stop::install()?;

    let timebase = Timebase::read()?;
    let first_marker_pid = run_report::marker_child().map(|marker| marker.pid);
    let mut out = diagnostics::stdout_group();
    let place = Place::named(&options.ring_name, options.ring_directory.as_deref())?;
    let recording = options
        .recording
        .clone()
        .unwrap_or_else(|| place.lock_path.with_extension("recording"));
    let control = run_control(&recording, options.recorder_authority)?;
    let started = Run::start(
        timebase,
        TICK_PERIOD_NS,
        options.look_interval,
        &place,
        &recording,
        &mut *out,
    );
    if started.is_ok() {
        out.submit();
    } else {
        out.begin();
    }
    let mut run = started?;
    let mut health = control
        .map(|control| {
            recording::control::Reporter::new(control, recording::control::Role::Collector)
        })
        .transpose()?;
    let result = run_collect(
        options,
        owner,
        &mut run,
        first_marker_pid,
        &mut out,
        &mut health,
    );
    if let Some(health) = &mut health {
        let state = if result.is_ok() {
            recording::control::State::Stopped
        } else {
            recording::control::State::Failed
        };
        health.update(
            state,
            run.ring
                .identity()
                .map_or(collector::ring::Identity([0; 2]), |identity| identity.run),
            run.ring.publication_newest(),
        )?;
    }
    if result.is_ok() {
        out.submit();
    } else {
        out.begin();
    }

    result
}

fn run_control(
    recording: &Path,
    authority: Option<collector::ring::Identity>,
) -> io::Result<Option<recording::control::Control>> {
    if let Some(authority) = authority {
        // A control file of another build ends the run, so its error may allocate.
        let control = recording::control::Control::open_worker(recording, authority)??;

        Ok(Some(control))
    } else {
        Ok(None)
    }
}

/// One past the newest event of the run `identity` names that the persister's `record` reports
/// saved, and zero where the record names another run or nothing or was not read, so that the
/// ring's log keeps its events as it does with no persister.
fn run_collect_saved(
    record: io::Result<recording::control::Health>,
    identity: Option<&collector::ring::RunIdentity>,
) -> u64 {
    let Some(identity) = identity else {
        return 0;
    };

    let health = match record {
        Ok(health) => health,
        // A record caught mid-write reads whole on a later tick, and one a persister left
        // mid-write as it died reads whole once the persister that follows it reports.
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => return 0,
        Err(error) => {
            diagnostics::error(format_args!(
                "collector: persister record unread, so the event log lets go of nothing: {error}"
            ));
            return 0;
        }
    };
    if health.run != identity.run {
        return 0;
    }

    health.events_end
}

/// Reports the collector's health after a tick, and tells `ring` which of its events the
/// persister reports saved.
fn run_collect_report(
    health: &mut recording::control::Reporter,
    ring: &mut Writer,
) -> io::Result<()> {
    let identity = ring.identity();
    let run = identity
        .as_ref()
        .map_or(collector::ring::Identity([0; 2]), |identity| identity.run);
    health.update(
        recording::control::State::Running,
        run,
        ring.publication_newest(),
    )?;
    let persister = health.control().read(recording::control::Role::Persister);
    ring.mark_events_saved(run_collect_saved(persister, identity.as_ref()));

    Ok(())
}

fn run_collect(
    options: &Options,
    owner: owner::Owner,
    run: &mut Run,
    first_marker_pid: io::Result<i32>,
    out: &mut Group,
    health: &mut Option<recording::control::Reporter>,
) -> io::Result<()> {
    let mut tick = run.first_tick;
    // Tick 0 is the warm-up tick, which `Run::start` ran.
    assert!(tick > 0);
    for _step in 0..u64::MAX {
        let result = run.tick(tick, out);
        if result.is_ok() {
            out.submit();
        } else {
            out.begin();
        }
        let (requested, removed) = if let Some(health) = health {
            run_collect_report(health, &mut run.ring)?;
            (health.control().stopping(), health.control().removed()?)
        } else {
            (false, false)
        };
        let owner_departed = owner.departed() || requested;
        let step = match result {
            Ok(step) => step,
            Err(error) => {
                if error.kind() == io::ErrorKind::Interrupted {
                    if stop::Stop::requested() {
                        return run.finish_recording(out);
                    }
                    if owner_departed {
                        return run.finish_recording(out);
                    }
                }
                return Err(error);
            }
        };
        assert_eq!(step.requested, tick);
        assert!(step.following > step.observed);
        if removed {
            run_finish(run, step.observed, first_marker_pid, out)?;
            return run_collect_removed(&run.ring);
        }
        let elapsed = options
            .seconds
            .is_some_and(|seconds| step.following > seconds.get());
        if elapsed {
            return run_finish(run, step.observed, first_marker_pid, out);
        }
        if stop::Stop::requested() {
            return run_finish(run, step.observed, first_marker_pid, out);
        }
        if owner_departed {
            return run_finish(run, step.observed, first_marker_pid, out);
        }

        tick = step.following;
    }
    unreachable!("collector exhausted its process-lifetime tick bound");
}

/// Unlinks the ring of a run whose recording was deleted or moved away, since only that
/// recording's registry named the ring for a persister to save.
fn run_collect_removed(ring: &Writer) -> io::Result<()> {
    diagnostics::error(format_args!(
        "collector: its recording was removed or moved while it recorded, so the run ends and \
         its ring {} goes, which nothing could save",
        ring.name()
    ));
    collector::ring::unlink_generation(ring.name())
}

fn run_finish(
    run: &mut Run,
    tick: u64,
    first_marker_pid: io::Result<i32>,
    out: &mut impl Write,
) -> io::Result<()> {
    let last_marker_pid = run_report::marker_child().map(|marker| marker.pid);
    let markers = Markers::of(first_marker_pid, last_marker_pid);
    run.finish(tick, &markers, out)
}

/// The shape of a ring with room for the readings of every tick the collector of `capacities`
/// reads, and a log of `RING_EVENTS` events.
fn start_ring_shape(capacities: Capacities) -> Shape {
    Shape {
        slot_count: RING_SLOTS,
        cpu_capacity: u64_from_usize(capacities.cpus),
        interface_capacity: u64_from_usize(capacities.interfaces),
        core_capacity: u64_from_usize(capacities.cores),
        state_capacity: u64_from_usize(capacities.states),
        fan_capacity: u64_from_usize(capacities.fans),
        process_capacity: u64_from_usize(capacities.processes),
        coalition_capacity: u64_from_usize(capacities.coalitions),
        event_capacity: u64_from_usize(RING_EVENTS),
    }
}

fn observation_or_unavailable(
    measured: io::Result<ObservationTimes>,
    out: &mut impl Write,
) -> io::Result<Option<ObservationTimes>> {
    match measured {
        Ok(times) => Ok(Some(times)),
        Err(error) => {
            writeln!(
                out,
                "observation clocks unavailable kind={:?} raw_status={:?}",
                error.kind(),
                error.raw_os_error()
            )?;
            Ok(None)
        }
    }
}

fn run_set_qos_class_default() -> io::Result<()> {
    let error = unsafe { pthread_set_qos_class_self_np(QOS_CLASS_DEFAULT, 0) };
    if error != 0 {
        return Err(io::Error::from_raw_os_error(error));
    }

    Ok(())
}

/// The collector and what a run keeps from one tick to the next.
struct Run {
    timebase: Timebase,
    schedule: Schedule,
    meter: Meter,
    collector: Collector,
    ring: Writer,
    publication: Publication,
    live_at_first_scan: Vec<i32>,
    warm_up_starts: u64,
    first_tick: u64,
    whole: Span,
    minute: Span,
    window: Span,
}

/// Requires private registration before managed acquisition publishes its first reading.
fn start_recording_ring(
    place: &Place,
    shape: Shape,
    root: &Path,
    timebase: Timebase,
    out: &mut impl Write,
) -> io::Result<Writer> {
    let start_ns = timebase.nanoseconds(clock::now())?;
    let capacity = DictionaryCapacity {
        entries: 65_536,
        arena_bytes: 64 * 1024 * 1024,
    };
    let size_bytes = Writer::system_size_bytes(shape, capacity)?;

    writeln!(
        out,
        "identity, battery, disks and system ring bytes={size_bytes} \
        reader_limit_bytes=1073741824"
    )?;

    let started = Registration::start_with_system(root, place, shape, capacity, start_ns)?;
    if let Some(error) = started.announcement_error() {
        writeln!(
            out,
            "recording announcement failed: {error}; collection and saving continue; \
            another Flightdeck cannot attach"
        )?;
    }
    let (ring, registered) = started.into_parts();
    registered?;
    Ok(ring)
}

impl Run {
    /// Starts the collector, reports what starting cost, and runs the warm-up tick, which
    /// no report counts.
    fn start(
        timebase: Timebase,
        tick_period_ns: u64,
        look_interval: Duration,
        place: &Place,
        recording: &Path,
        out: &mut impl Write,
    ) -> io::Result<Self> {
        assert!(tick_period_ns > 0);

        let mut meter = Meter::default();
        let mut collector = Collector::new(timebase, look_interval)?;
        // A second collector stops here, before its first tick, so the first runs on.
        let mut ring = start_recording_ring(
            place,
            start_ring_shape(collector.capacities()),
            recording,
            timebase,
            out,
        )?;

        let mut publication = Publication::new(&ring)?;
        let live_at_first_scan = run_report::live_at_first_scan(collector.tracker.last_listing());
        let schedule = Schedule::starting_now(timebase.ticks(tick_period_ns)?)?;

        run_report::report_start(out, &meter, timebase)?;

        publication.wait_until(&mut collector, schedule.deadline(0), &mut meter, &mut ring)?;
        let observed = observation_or_unavailable(recording::observation_times(timebase), out)?;
        publication.read(&mut collector, &mut meter, &mut ring, observed.as_ref())?;
        meter.measure(Source::Ring, || {
            publication.publish(&mut ring, &collector, 0, observed.as_ref())
        })?;
        let warm_up_starts = run_report::warm_up_starts(collector.events());
        publication.report(&ring, "warm-up", out)?;

        // Tick 0 is the warm-up tick, so the spans start past it.
        let first_tick = schedule.first_ahead_of(clock::now()).max(1);
        let start = Mark::take(&meter, timebase, &collector)?;
        Ok(Self {
            timebase,
            schedule,
            meter,
            collector,
            ring,
            publication,
            live_at_first_scan,
            warm_up_starts,
            first_tick,
            whole: Span::begin(start, first_tick),
            minute: Span::begin(start, first_tick),
            window: Span::begin(start, first_tick),
        })
    }

    /// Runs one observation after the requested deadline and reports the spans it closes.
    fn tick(&mut self, requested: u64, out: &mut impl Write) -> io::Result<Step> {
        self.tick_with_observation(requested, out, clock::now, recording::observation_times)
    }

    fn tick_with_observation(
        &mut self,
        requested: u64,
        out: &mut impl Write,
        mut now: impl FnMut() -> u64,
        observe: impl FnOnce(Timebase) -> io::Result<ObservationTimes>,
    ) -> io::Result<Step> {
        assert!(requested >= self.first_tick);

        let deadline = self.schedule.deadline(requested);
        self.publication.wait_until(
            &mut self.collector,
            deadline,
            &mut self.meter,
            &mut self.ring,
        )?;
        let started_at = now();
        let observed = requested.max(self.schedule.first_ahead_of(started_at).saturating_sub(1));
        let late_ticks = started_at.saturating_sub(deadline);
        let late = Duration::from_nanos(self.timebase.nanoseconds(late_ticks)?);
        let times = observation_or_unavailable(observe(self.timebase), out)?;
        self.publication.read(
            &mut self.collector,
            &mut self.meter,
            &mut self.ring,
            times.as_ref(),
        )?;
        self.meter.measure(Source::Ring, || {
            self.publication
                .publish(&mut self.ring, &self.collector, observed, times.as_ref())
        })?;

        let following = self.schedule.first_ahead_of(now()).max(observed + 1);
        let slips = following - requested - 1;
        self.whole.add(late, slips, &self.collector);
        self.minute.add(late, slips, &self.collector);
        self.window.add(late, slips, &self.collector);
        // A span closes on its last tick, so it never runs more ticks than it spans.
        assert!(self.window.ticks() <= TICKS_PER_WINDOW);
        assert!(self.minute.ticks() <= TICKS_PER_MINUTE);
        assert_eq!(following, self.whole.following());
        assert_eq!(following, self.minute.following());
        assert_eq!(following, self.window.following());

        let step = Step {
            requested,
            observed,
            following,
        };
        if step.closes_span(TICKS_PER_WINDOW) {
            let now = Mark::take(&self.meter, self.timebase, &self.collector)?;
            self.window
                .report(out, "ticks", observed, &now, &Source::OF_RING)?;
            self.window = Span::begin(now, following);
        }
        if step.closes_span(TICKS_PER_MINUTE) {
            let now = Mark::take(&self.meter, self.timebase, &self.collector)?;
            self.minute
                .report(out, "minute, ticks", observed, &now, &Source::OF_RING)?;
            self.publication.report(&self.ring, "minute", out)?;
            self.minute = Span::begin(now, following);
        }

        Ok(step)
    }

    /// Writes the whole run's report, which ends at `last_tick`, and the processes it missed.
    fn finish(
        &mut self,
        last_tick: u64,
        markers: &io::Result<Markers>,
        out: &mut impl Write,
    ) -> io::Result<()> {
        assert!(last_tick >= self.first_tick);
        // The run finishes only after its first tick.
        assert!(self.whole.ticks() > 0);

        let end = Mark::take(&self.meter, self.timebase, &self.collector)?;
        self.whole
            .report(out, "whole run, ticks", last_tick, &end, &Source::OF_RING)?;
        run_report::report_missed(
            out,
            markers,
            &self.live_at_first_scan,
            self.warm_up_starts + self.whole.starts(),
            &end,
        )?;
        self.finish_recording(out)
    }

    fn finish_recording(&mut self, out: &mut impl Write) -> io::Result<()> {
        self.publication.report(&self.ring, "tail", out)?;
        self.ring.finish();
        Ok(())
    }
}

/// The requested deadline, the observation it led to, and the next deadline still ahead.
struct Step {
    requested: u64,
    observed: u64,
    following: u64,
}

impl Step {
    /// Whether the requested tick's span ends before the following tick, even if the
    /// observation is already beyond that boundary. Spans count from tick 1.
    fn closes_span(&self, ticks_per_span: u64) -> bool {
        // `Run::start` runs the warm-up tick, 0, apart from every span.
        assert!(self.requested > 0);
        assert!(self.requested <= self.observed);
        assert!(self.observed < self.following);
        assert!(ticks_per_span > 0);

        // Each division floors, to the span the tick falls in.
        (self.following - 1) / ticks_per_span > (self.requested - 1) / ticks_per_span
    }
}

#[cfg(test)]
mod tests {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;
    use std::panic::AssertUnwindSafe;
    use std::sync::atomic::{AtomicBool, Ordering};

    use collector::processes;
    use collector::recording::control::{Control, Reporter, Role as Worker, Saved, State};
    use collector::ring::{
        Dropped, Found, FoundEvent, Identity, IdentityObservation, IdentityPublication, Reader,
        Readings, RunIdentity, SEGMENT_EVENTS,
    };
    use collector::tracker::Event;

    use super::*;

    mod activation;
    mod diagnostic_groups;
    #[path = "../../tests/support/process.rs"]
    mod process;
    mod tick_timing;

    const TEST_TICK_PERIOD_NS: u64 = 20_000_000;

    unsafe extern "C" {
        fn shm_unlink(name: *const std::ffi::c_char) -> c_int;
    }

    /// A ring only one test uses, whose lock file is in a directory of the test's own, and
    /// whose ring, lock file and directory are removed when the test ends, since a shared-memory
    /// object outlives the process that made it.
    struct TestRing {
        place: Place,
        directory: PathBuf,
    }

    struct TestRecording {
        ring: TestRing,
        root: PathBuf,
    }

    impl TestRecording {
        fn new(name: &str) -> Self {
            let root = scratch::directory().join(format!(
                "flightdeck-main-recording-{}-{name}",
                std::process::id()
            ));
            assert!(!root.exists());
            Self {
                ring: TestRing::new(name),
                root,
            }
        }
    }

    impl Drop for TestRecording {
        fn drop(&mut self) {
            if self.root.exists() {
                std::fs::remove_dir_all(&self.root).unwrap();
            }
        }
    }

    impl TestRing {
        fn new(test: &str) -> Self {
            let name = format!("fdm{}{test}", std::process::id());
            let directory = scratch::directory().join(format!("{name}.ring"));
            assert!(!directory.exists());
            Self {
                place: Place::in_directory(&directory, &name).unwrap(),
                directory,
            }
        }
    }

    impl Drop for TestRing {
        fn drop(&mut self) {
            // The lock file names the ring, as the writer recorded it, so a change to how rings
            // are named cannot leave one behind unseen.
            let name = match std::fs::read(&self.place.lock_path) {
                Ok(name) => name,
                Err(error) => {
                    assert_eq!(io::ErrorKind::NotFound, error.kind());
                    std::fs::remove_dir(&self.directory).unwrap();
                    return;
                }
            };
            if !name.is_empty() {
                let ring = std::ffi::CString::new(name).unwrap();
                assert_eq!(0, unsafe { shm_unlink(ring.as_ptr()) }, "unlink {ring:?}");
            }
            std::fs::remove_file(&self.place.lock_path).unwrap();
            std::fs::remove_dir(&self.directory).unwrap();
        }
    }

    /// The system's allocator, counting the calls made to it on a thread while that thread
    /// asks it to, so a test can see whether its own thread allocates.
    struct Counting;

    #[global_allocator]
    static COUNTING: Counting = Counting;

    thread_local! {
        static COUNTING_THIS_THREAD: Cell<bool> = const { Cell::new(false) };
        static CALLS_THIS_THREAD: Cell<u64> = const { Cell::new(0) };
    }

    fn count_call() {
        if COUNTING_THIS_THREAD.get() {
            CALLS_THIS_THREAD.set(CALLS_THIS_THREAD.get() + 1);
        }
    }

    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            count_call();
            unsafe { System.alloc(layout) }
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            count_call();
            unsafe { System.alloc_zeroed(layout) }
        }

        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            count_call();
            unsafe { System.dealloc(pointer, layout) }
        }

        unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            count_call();
            unsafe { System.realloc(pointer, layout, size) }
        }
    }

    /// Returns how many times `work` called the allocator on this thread.
    pub(crate) fn allocator_calls_in(work: impl FnOnce()) -> u64 {
        CALLS_THIS_THREAD.set(0);
        COUNTING_THIS_THREAD.set(true);
        work();
        COUNTING_THIS_THREAD.set(false);
        CALLS_THIS_THREAD.get()
    }

    /// Runs `work` while another thread starts a process every 2 ms, so the collector's
    /// ticks carry starts and exits.
    fn while_forking<T>(work: impl FnOnce() -> T) -> T {
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    std::process::Command::new("/usr/bin/true")
                        .status()
                        .unwrap();
                    std::thread::sleep(Duration::from_millis(2));
                }
            });
            // The scope waits for the forking thread, so it is stopped on a panic too.
            let result = std::panic::catch_unwind(AssertUnwindSafe(work));
            stop.store(true, Ordering::Relaxed);
            match result {
                Ok(result) => result,
                Err(panic) => std::panic::resume_unwind(panic),
            }
        })
    }

    #[test]
    fn allocates_nothing_in_a_warm_tick_or_the_reports_it_closes() {
        // Goal: a tick after the warm-up allocates nothing, with the window and minute
        // reports it writes, as docs/coding-style.md asks of the `collector` binary.
        // Method: run ticks 20 ms apart until the minute closes, so they write six window
        // reports while another thread starts processes.
        // Count the allocator calls made on this thread after private startup completes.
        let timebase = Timebase::read().unwrap();
        let mut sink = io::sink();
        let recording = TestRecording::new("alloc");
        let mut run = Run::start(
            timebase,
            TEST_TICK_PERIOD_NS,
            DEFAULT_LOOK_INTERVAL,
            &recording.ring.place,
            &recording.root,
            &mut sink,
        )
        .unwrap();

        let calls = while_forking(|| {
            allocator_calls_in(|| {
                let mut tick = run.first_tick;
                while tick <= TICKS_PER_MINUTE {
                    tick = run.tick(tick, &mut sink).unwrap().following;
                }
            })
        });

        assert!(run.whole.starts() > 0);
        assert_eq!(0, calls);
    }

    #[test]
    fn managed_collection_and_health_allocate_nothing_after_startup() {
        // Goal: the managed production loop retains startup-only collector allocation.
        // Method: run its real orchestration and mapped health for an accelerated minute.
        if std::env::var_os("FLIGHTDECK_MANAGED_ALLOCATION").is_none() {
            let mut child = process::OwnedChild::spawn(
                std::process::Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "tests::managed_collection_and_health_allocate_nothing_after_startup",
                        "--nocapture",
                    ])
                    .env("FLIGHTDECK_MANAGED_ALLOCATION", "1")
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::inherit()),
            );
            assert!(child.wait(Duration::from_secs(5)).success());
            return;
        }
        diagnostics::install(Role::Collector);
        let timebase = Timebase::read().unwrap();
        let recording = TestRecording::new("managedalloc");
        recording::private::create_private_dir(&recording.root).unwrap();
        let _owner =
            recording::private::FileLock::try_lock(&recording.root.join("recorder.lock")).unwrap();
        let control = Control::create(&recording.root).unwrap();
        let options = Options {
            seconds: NonZeroU64::new(TICKS_PER_MINUTE),
            look_interval: DEFAULT_LOOK_INTERVAL,
            ring_name: "managedalloc".into(),
            ring_directory: Some(recording.ring.directory.clone()),
            recording: Some(recording.root.clone()),
            parent_pid: None,
            recorder_authority: Some(control.authority()),
        };
        let mut out = diagnostics::stdout_group();
        let mut run = Run::start(
            timebase,
            TEST_TICK_PERIOD_NS,
            DEFAULT_LOOK_INTERVAL,
            &recording.ring.place,
            &recording.root,
            &mut *out,
        )
        .unwrap();
        out.submit();
        // A persister that reports this run saved, so the count covers a tick that takes its
        // report into the ring, which the read of its record below shows the ticks did.
        let _persister =
            persister_reporting(&recording.root, run.ring.identity().unwrap().run, u64::MAX);
        let mut health = Some(Reporter::new(control, Worker::Collector).unwrap());
        let owner = owner::Owner::bind(None).unwrap();
        // The marker process belongs to the final missed-process diagnostic; make that
        // independent diagnostic unavailable so this measurement covers collection itself.
        let marker = Err(io::Error::from(io::ErrorKind::NotFound));
        let calls = allocator_calls_in(|| {
            run_collect(&options, owner, &mut run, marker, &mut out, &mut health).unwrap();
        });
        assert_eq!(calls, 0);
        let control = health.as_ref().unwrap().control();
        let saved = run_collect_saved(
            control.read(Worker::Persister),
            run.ring.identity().as_ref(),
        );
        assert_eq!(u64::MAX, saved);
        let current = control.read(recording::control::Role::Collector).unwrap();
        assert_eq!(current.publication, run.ring.publication_newest());
        assert!(current.publication > 1);
    }

    #[test]
    fn takes_the_saved_events_end_a_persister_of_the_same_run_reports() {
        // Goal: the collector takes the end of the saved events from the persister's record
        // where the record names the ring's own run.
        // Method: report what is saved of a run in the persister's record and read it for that
        // run.
        let recording = TestRecording::new("savedrun");
        let (control, _persister) = control_reporting(&recording, Identity([3, 4]), 61);

        let record = control.read(Worker::Persister);

        assert_eq!(61, run_collect_saved(record, Some(&run_identity([3, 4]))));
    }

    #[test]
    fn takes_no_saved_events_from_a_persister_of_another_run() {
        // Goal: a persister still saving an earlier run lets go of none of this run's events.
        // Method: report what is saved of one run in the persister's record and read it for
        // another.
        let recording = TestRecording::new("savedother");
        let (control, _persister) = control_reporting(&recording, Identity([3, 4]), 61);

        let record = control.read(Worker::Persister);

        assert_eq!(0, run_collect_saved(record, Some(&run_identity([7, 8]))));
    }

    #[test]
    fn takes_no_saved_events_for_a_ring_that_names_no_run() {
        // Goal: a ring that names no run takes no report, since no record can name it.
        // Method: report what is saved of a run in the persister's record and read it for a
        // ring with no run.
        let recording = TestRecording::new("savednone");
        let (control, _persister) = control_reporting(&recording, Identity([3, 4]), 61);

        let record = control.read(Worker::Persister);

        assert_eq!(0, run_collect_saved(record, None));
    }

    #[test]
    fn takes_no_saved_events_from_a_record_left_mid_write() {
        // Goal: a persister's record the collector could not read whole lets go of none of the
        // run's events, whether a write was under way or the persister died in one.
        // Method: read for a run the error a record left mid-write gives its reader.
        let record = Err(io::Error::from(io::ErrorKind::WouldBlock));

        assert_eq!(0, run_collect_saved(record, Some(&run_identity([3, 4]))));
    }

    #[test]
    fn takes_no_saved_events_from_a_record_that_does_not_decode() {
        // Goal: a persister's record that does not decode, as one another build wrote, lets go
        // of none of the run's events.
        // Method: read for a run the error such a record gives its reader.
        let record = Err(io::Error::from(io::ErrorKind::InvalidData));

        assert_eq!(0, run_collect_saved(record, Some(&run_identity([3, 4]))));
    }

    #[test]
    fn tells_the_ring_which_events_the_persister_reports_saved() {
        // Goal: each tick carries the persister's report into the ring, so the log starts over
        // in a segment whose events are saved, where without the report it keeps them.
        // Method: in a ring of one slot whose log has room for four ticks of a segment of events
        // each, log two such ticks, report the first tick's events saved in the persister's
        // record, run the tick's report, log one event more and read the oldest event the log
        // holds.
        let recording = TestRecording::new("savedring");
        let (control, _persister) =
            control_reporting(&recording, Identity([3, 4]), SEGMENT_EVENTS + 1);
        let mut health = Reporter::new(control, Worker::Collector).unwrap();
        let mut ring = events_ring(&recording, &run_identity([3, 4]));
        publish_events(&mut ring, 1, SEGMENT_EVENTS);
        publish_events(&mut ring, 2, SEGMENT_EVENTS);

        run_collect_report(&mut health, &mut ring).unwrap();
        publish_events(&mut ring, 3, 1);

        let mut reader = Reader::open(&recording.ring.place.lock_path).unwrap();
        assert!(matches!(
            reader.read_event().unwrap(),
            FoundEvent::Event { number, .. } if number == SEGMENT_EVENTS + 1
        ));
    }

    fn run_identity(run: [u64; 2]) -> RunIdentity {
        RunIdentity {
            recording: Identity([1, 2]),
            run: Identity(run),
            boot: Identity([5, 6]),
        }
    }

    /// The control file of `recording`, with a persister that reports the events of `run`
    /// before `events_end` saved.
    fn control_reporting(
        recording: &TestRecording,
        run: Identity,
        events_end: u64,
    ) -> (Control, Reporter) {
        recording::private::create_private_dir(&recording.root).unwrap();
        let control = Control::create(&recording.root).unwrap();
        let persister = persister_reporting(&recording.root, run, events_end);
        (control, persister)
    }

    #[test]
    fn a_control_file_of_another_build_ends_the_collector_with_the_other_build_status() {
        // Goal: a collector that a recorder of another build started ends with the status that
        // tells its recorder not to start it again.
        // Method: stamp another build into a real control file's build word, as a recorder of
        // another build leaves it, open it as the collector does under the file's authority, and
        // map the error to the collector's exit status.
        use std::os::unix::fs::FileExt;
        let recording = TestRecording::new("other-build");
        recording::private::create_private_dir(&recording.root).unwrap();
        let authority = Control::create(&recording.root).unwrap().authority();
        let control = std::fs::OpenOptions::new()
            .write(true)
            .open(recording.root.join("recorder.control"))
            .unwrap();
        // The build word is the control file's seventh.
        control
            .write_all_at(&(recording::BUILD ^ 1).to_ne_bytes(), 6 * 8)
            .unwrap();

        let error = run_control(&recording.root, Some(authority)).err().unwrap();

        assert_eq!(
            exit_status(&error),
            i32::from(recording::child::OTHER_BUILD_EXIT_STATUS)
        );
    }

    #[test]
    fn any_other_failure_ends_the_collector_with_status_one() {
        // Goal: every failure but another build keeps the status the recorder retries.
        // Method: map a refused authority, the error a collector of another recorder meets.
        let error = io::Error::from(io::ErrorKind::PermissionDenied);

        let status = exit_status(&error);

        assert_eq!(status, 1);
    }

    /// A persister of the recording at `root`, whose control file exists, that reports the
    /// events of `run` before `events_end` saved.
    fn persister_reporting(root: &Path, run: Identity, events_end: u64) -> Reporter {
        let mut persister =
            Reporter::new(Control::open_writable(root).unwrap(), Worker::Persister).unwrap();
        let saved = Saved {
            publication: 1,
            events_end,
        };
        persister.update_saved(State::Running, run, saved).unwrap();
        persister
    }

    /// A ring of one slot for the run `identity` names, whose log has room for four segments of
    /// events.
    fn events_ring(recording: &TestRecording, identity: &RunIdentity) -> Writer {
        let shape = Shape {
            slot_count: 1,
            cpu_capacity: 1,
            interface_capacity: 1,
            core_capacity: 1,
            state_capacity: 1,
            fan_capacity: 1,
            process_capacity: 1,
            coalition_capacity: 1,
            event_capacity: 4 * SEGMENT_EVENTS,
        };
        Writer::create_with_identity(
            &recording.ring.place,
            shape,
            DictionaryCapacity::default(),
            identity,
            1,
        )
        .unwrap()
    }

    /// Publishes a tick that logs `event_count` events.
    fn publish_events(ring: &mut Writer, run_tick: u64, event_count: u64) {
        let event_count = usize::try_from(event_count).unwrap();
        let events: Vec<Event> = (0..event_count).map(|_| Event::Exec { pid: 7 }).collect();
        let identities = vec![
            IdentityObservation {
                pid: 7,
                ..IdentityObservation::EMPTY
            };
            event_count
        ];
        let readings = Readings {
            run_tick,
            cpus: &[],
            memory: &collector::machine::Memory::default(),
            interfaces: &[],
            ioreport: None,
            smc: None,
            processes: &[],
            processes_refused: 0,
            processes_gone: 0,
            coalitions: &[],
            events: &events,
            dropped: Dropped::default(),
        };
        let published = IdentityPublication {
            processes: &[],
            events: &identities,
        };
        ring.publish_with_identity(&readings, None, &published)
            .unwrap();
    }

    #[test]
    fn preserves_the_registration_refusal_before_managed_collection_starts() {
        // Goal: a managed worker refuses unregistered acquisition with the original cause.
        // Method: offer a public directory through the actual run startup boundary.
        use std::os::unix::fs::PermissionsExt;

        let timebase = Timebase::read().unwrap();
        let recording = TestRecording::new("registrationrefusal");
        std::fs::create_dir(&recording.root).unwrap();
        std::fs::set_permissions(&recording.root, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut output = io::Cursor::new(vec![0_u8; 32_768].into_boxed_slice());
        let refused = Run::start(
            timebase,
            TEST_TICK_PERIOD_NS,
            DEFAULT_LOOK_INTERVAL,
            &recording.ring.place,
            &recording.root,
            &mut output,
        )
        .err()
        .expect("managed startup must retain registration failure");
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
        assert!(!recording.root.join("runs").exists());
    }

    #[test]
    fn keeps_collecting_when_observation_clocks_are_unavailable() {
        // Goal: a clock snapshot outside its representable range cannot stop collection.
        // Method: refuse the clock at the actual tick boundary and read its next publication.
        let timebase = Timebase::read().unwrap();
        let recording = TestRecording::new("clockrefusal");
        let mut output = io::Cursor::new(vec![0_u8; 32_768].into_boxed_slice());
        let mut run = Run::start(
            timebase,
            TEST_TICK_PERIOD_NS,
            DEFAULT_LOOK_INTERVAL,
            &recording.ring.place,
            &recording.root,
            &mut output,
        )
        .unwrap();

        let calls = allocator_calls_in(|| {
            run.tick_with_observation(run.first_tick, &mut output, clock::now, |_timebase| {
                Err(io::Error::from(io::ErrorKind::InvalidData))
            })
            .unwrap();
        });

        let mut reader = Reader::open(&recording.ring.place.lock_path).unwrap();
        reader.read().unwrap();
        reader.read().unwrap();
        assert_eq!(None, reader.tick().times);
        assert!(!reader.tick().processes.is_empty());
        assert_eq!(0, calls);
        let count = usize::try_from(output.position()).unwrap();
        let report = std::str::from_utf8(&output.get_ref()[..count]).unwrap();
        assert!(report.contains("observation clocks unavailable kind=InvalidData"));
    }

    #[test]
    fn publishes_the_events_cpus_and_interfaces_each_tick_read() {
        // Goal: each tick hands the ring the process events it drained, under the event
        // numbers its publication names, with the CPUs and interfaces it read.
        // Method: run ten ticks 20 ms apart while another thread starts processes, then read
        // every publication and every event the ring holds.
        let timebase = Timebase::read().unwrap();
        let mut sink = io::sink();
        let recording = TestRecording::new("event");
        let mut run = Run::start(
            timebase,
            TEST_TICK_PERIOD_NS,
            DEFAULT_LOOK_INTERVAL,
            &recording.ring.place,
            &recording.root,
            &mut sink,
        )
        .unwrap();
        while_forking(|| {
            let mut tick = run.first_tick;
            while tick <= 10 {
                tick = run.tick(tick, &mut sink).unwrap().following;
            }
        });

        let mut reader = Reader::open(&recording.ring.place.lock_path).unwrap();
        let mut named = 0;
        while let Found::Publication { .. } = reader.read().unwrap() {
            assert!(!reader.tick().cpus.is_empty());
            assert!(!reader.tick().interfaces.is_empty());
            named += reader.tick().events.end - reader.tick().events.start;
        }
        let mut starts = 0;
        let mut found = 0;
        while let FoundEvent::Event { event, .. } = reader.read_event().unwrap() {
            found += 1;
            if let Event::Start { .. } = event {
                starts += 1;
            }
        }

        assert!(starts > 0);
        assert_eq!(named, found);
    }

    fn arguments(words: &[&str]) -> Vec<String> {
        words.iter().map(|&word| word.to_owned()).collect()
    }

    #[test]
    fn runs_until_stopped_without_arguments() {
        // Goal: a run given no arguments runs until it is stopped.
        // Method: parse an empty argument list.
        assert_eq!(None, options_from(&arguments(&[])).unwrap().seconds);
    }

    #[test]
    fn accepts_an_explicit_parent_pid_for_an_app_owned_run() {
        // Goal: app-launched collection can bind to its actual parent through an explicit flag.
        // Method: parse an otherwise ordinary run with the highest permitted parent PID.
        assert_eq!(
            Some(99_999),
            options_from(&arguments(&["--parent-pid", "99999"]))
                .unwrap()
                .parent_pid
        );
    }

    macro_rules! parent_options {
        ($($name:ident, $value:expr;)*) => {$(
            #[test]
            fn $name() {
                // Goal: an invalid parent PID is a startup usage error, never an assertion.
                // Method: parse one fixed invalid parent flag value through the real CLI parser.
                assert!(options_from(&arguments(&["--parent-pid", $value])).is_err());
            }
        )*};
    }

    parent_options! {
        rejects_a_zero_parent_pid, "0";
        rejects_launchd_as_the_expected_parent, "1";
        rejects_a_negative_parent_pid, "-2";
        rejects_a_non_numeric_parent_pid, "parent";
        rejects_a_parent_pid_past_the_kernel_bound, "100000";
        rejects_a_parent_pid_past_i32, "2147483648";
    }

    #[test]
    fn rejects_a_missing_parent_pid_value() {
        // Goal: parent ownership requires the explicit numeric value after its flag.
        // Method: parse the flag alone.
        assert!(options_from(&arguments(&["--parent-pid"])).is_err());
    }

    #[test]
    fn ordinary_collection_has_no_parent_binding() {
        // Goal: external CLI collection remains independent of its original caller.
        // Method: parse the default options and confirm no ownership was requested.
        assert_eq!(None, options_from(&arguments(&[])).unwrap().parent_pid);
    }

    #[test]
    fn rejects_a_wrong_parent_before_using_the_ring_or_sensors() {
        // Goal: startup refuses ownership before expensive collection or invalid ring setup.
        // Method: request this process as its own parent and an unusable ring name.
        let own_pid = processes::own_pid().unwrap().to_string();
        let options = options_from(&arguments(&[
            "--parent-pid",
            &own_pid,
            "--ring",
            "invalid/ring",
        ]))
        .unwrap();

        let error = run(&options).unwrap_err();

        assert_eq!(io::ErrorKind::InvalidInput, error.kind());
        assert!(error.to_string().contains("actual parent PID"));
    }

    #[test]
    fn binds_the_actual_parent_and_checks_it_without_allocating() {
        // Goal: startup binding and collection-step parent checks use no Rust heap operations.
        // Method: read the real parent and measure binding plus 1000000 scalar checks.
        let parent = owner::parent_pid();
        let timebase = Timebase::read().unwrap();
        let pid = processes::own_pid().unwrap();
        let before = processes::read_usage(timebase, pid).unwrap().unwrap();
        let started = std::time::Instant::now();
        let mut checks = 0;
        let calls = allocator_calls_in(|| {
            let bound = owner::Owner::bind(Some(parent)).unwrap();
            let independent = owner::Owner::bind(None).unwrap();
            for _attempt in 0..1_000_000 {
                assert!(!bound.departed());
                assert!(!independent.departed());
                checks += 1;
            }
        });
        let elapsed_ns = started.elapsed().as_nanos();
        let after = processes::read_usage(timebase, pid).unwrap().unwrap();

        assert_eq!(1_000_000, checks);
        assert_eq!(0, calls);
        eprintln!(
            "parent checks={checks} wall_ns={elapsed_ns} rust_allocator_calls={calls} cpu_ns={}",
            after.user_ns + after.system_ns - before.user_ns - before.system_ns
        );
    }

    #[test]
    fn runs_for_the_seconds_given() {
        // Goal: --seconds sets how long a run lasts.
        // Method: parse --seconds 5.
        assert_eq!(
            NonZeroU64::new(5),
            options_from(&arguments(&["--seconds", "5"]))
                .unwrap()
                .seconds
        );
    }

    #[test]
    fn records_to_the_explicit_private_destination() {
        // Goal: an isolated recording path leaves the selected ring name intact.
        // Method: parse both independent destination options.
        let options = options_from(&arguments(&[
            "--ring",
            "isolated",
            "--recording",
            "/tmp/isolated-recording",
        ]))
        .unwrap();

        assert_eq!(options.ring_name, "isolated");
        assert_eq!(
            options.recording,
            Some(PathBuf::from("/tmp/isolated-recording"))
        );
    }

    #[test]
    fn rejects_a_run_of_zero_seconds() {
        // Goal: a run of no seconds is a usage error, since it would report nothing.
        // Method: parse --seconds 0.
        assert!(options_from(&arguments(&["--seconds", "0"])).is_err());
    }

    #[test]
    fn takes_no_look_interval_without_arguments() {
        // Goal: a run given no arguments looks for new processes after every wake that carries a
        // fork.
        // Method: parse an empty argument list.
        assert_eq!(
            Duration::ZERO,
            options_from(&arguments(&[])).unwrap().look_interval
        );
    }

    #[test]
    fn looks_at_most_once_an_interval_given_in_milliseconds() {
        // Goal: --rescan-ms sets the look interval in milliseconds.
        // Method: parse --rescan-ms 20.
        assert_eq!(
            Duration::from_millis(20),
            options_from(&arguments(&["--rescan-ms", "20"]))
                .unwrap()
                .look_interval
        );
    }

    #[test]
    fn takes_both_options_in_either_order() {
        // Goal: the options parse in any order.
        // Method: parse --rescan-ms before --seconds.
        assert_eq!(
            Ok(Options {
                seconds: NonZeroU64::new(5),
                look_interval: Duration::from_millis(20),
                ring_name: DEFAULT_RING.to_owned(),
                ring_directory: None,
                recording: None,
                parent_pid: None,
                recorder_authority: None,
            }),
            options_from(&arguments(&["--rescan-ms", "20", "--seconds", "5"]))
        );
    }

    #[test]
    fn rejects_an_unknown_option() {
        // Goal: a flag the collector does not take is a usage error.
        // Method: parse --minutes 5.
        assert!(options_from(&arguments(&["--minutes", "5"])).is_err());
    }

    #[test]
    fn closes_a_window_after_its_tenth_tick() {
        // Goal: a window closes after its tenth tick.
        // Method: ask whether tick 10 closes a window, with tick 11 following it.
        let step = Step {
            requested: 10,
            observed: 10,
            following: 11,
        };
        assert!(step.closes_span(TICKS_PER_WINDOW));
    }

    #[test]
    fn keeps_a_window_open_before_its_tenth_tick() {
        // Goal: a window stays open through its ninth tick.
        // Method: ask whether tick 9 closes a window, with tick 10 following it.
        let step = Step {
            requested: 9,
            observed: 9,
            following: 10,
        };
        assert!(!step.closes_span(TICKS_PER_WINDOW));
    }

    #[test]
    fn closes_a_window_whose_tenth_tick_slipped() {
        // Goal: a window whose tenth tick slipped still closes, after the tick before it.
        // Method: ask whether tick 9 closes a window, with tick 11 following it.
        let step = Step {
            requested: 9,
            observed: 9,
            following: 11,
        };
        assert!(step.closes_span(TICKS_PER_WINDOW));
    }

    #[test]
    fn closes_a_minute_after_its_sixtieth_tick() {
        // Goal: a minute closes after its sixtieth tick.
        // Method: ask whether tick 60 closes a minute, with tick 61 following it.
        let step = Step {
            requested: 60,
            observed: 60,
            following: 61,
        };
        assert!(step.closes_span(TICKS_PER_MINUTE));
    }

    #[test]
    #[should_panic(expected = "self.requested > 0")]
    fn refuses_the_warm_up_tick() {
        // Goal: the warm-up tick, which `Run::start` runs apart, never reaches a span.
        // Method: ask whether tick 0 closes a window.
        let step = Step {
            requested: 0,
            observed: 0,
            following: 1,
        };
        step.closes_span(TICKS_PER_WINDOW);
    }
}
