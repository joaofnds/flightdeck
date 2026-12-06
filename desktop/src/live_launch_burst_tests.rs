//! How long a CPU burst takes to reach Overview's CPU line, from the publication that completes
//! the first span whose mean passes 70% to the first frame whose line does, timed with nothing on
//! screen. The line ends at the newest span the window holds whole, so a burst draws only once
//! a span it fills ends, and the time before that is the span's, not the app's. The test works
//! out which publication completes that span and fails where the line passes 70% before it, or
//! not within a tick of the page after it. A GPUI test
//! window opens a recording the test writes as a collector would, a steady 10% for the whole
//! range and then bursts of 100%, a publication a second on the test's own clock, and plays
//! the app's timers and a 120 Hz display as the latency cells do. Each figure leaves out the
//! frame's wait and the GPU's work, as theirs do. Opt-in, since it takes minutes and times the
//! release build the app ships:
//!
//! ```text
//! POLARS_MAX_THREADS=6 POLARS_ASYNC_THREAD_COUNT=1 cargo test --release \
//!     --manifest-path desktop/Cargo.toml --features automation --bin flightdeck burst_tests \
//!     -- --ignored --nocapture
//! ```
use std::path::PathBuf;
use std::sync::PoisonError;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use collector::machine::{CPUTicks, Memory};
use collector::recording::{self, RegisteredRun, Registry, private};
use collector::ring::{Dropped, ObservationTimes, Place, Readings, Shape, Writer};
use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use serde_json::json;

use super::{AppClock, INPUT_WAIT, OPEN_WAIT, WINDOW_HEIGHT, WINDOW_WIDTH};
use crate::charts::newest_drawn;
use crate::live_dashboard::LiveDashboard;

/// The chart and line a burst is read from, Overview's CPU.
const PANEL: &str = "live-cpu";
const LINE: &str = "All cores";
/// The ranges a burst is timed at, in minutes.
const RANGE_MINUTES: [u64; 2] = [5, 15];
const BURSTS: u32 = 5;
const STEADY_PERCENT: u32 = 10;
const BURST_PERCENT: u32 = 100;
/// The share of the chart a burst's line must pass.
const PASS: f32 = 70.0;
const PUBLICATION_INTERVAL: Duration = Duration::from_secs(1);
/// The spans a burst's mean may take to pass `PASS`: the span it starts in, which may hold too
/// little of it to pass, and the next, which it fills.
const BURST_SPANS_MAX: u64 = 2;
/// Room in the ring for the steady range the window opens on, which the Store reads at its start.
/// Later publications may overwrite it once the Store has read them, as a collector's do.
const SLOTS: u64 = 1024;
const _: () = assert!(RANGE_MINUTES[1] * 60 < SLOTS);
const CONTINUOUS_FIRST_NS: u64 = 100_000_000_000;
const AWAKE_FIRST_NS: u64 = 80_000_000_000;

#[test]
#[ignore = "opt-in latency of a fabricated burst; takes minutes in a release build"]
fn a_cpu_burst_reaches_the_overview_line() {
    // Goal: the line passes 70% in the frames after the publication that completes the first span
    // of a CPU burst whose mean passes 70%, and in none before, at the 5 and 15 minute ranges,
    // and how long that takes. Method: steady 10% for the range, then five bursts of 100% a
    // second, each starting a fifth of a span further into its span and a fifth of the page's
    // tick later than the last, timing each from that publication to the frame whose newest
    // point first passes 70%, and letting a whole span settle back at 10% between them.
    let _cell = super::CELLS.lock().unwrap_or_else(PoisonError::into_inner);
    super::assert_timed_as_shipped();

    for minutes in RANGE_MINUTES {
        gpui::run_test_once(
            0,
            Box::new(move |dispatcher| {
                let mut harness = BurstHarness::setup(dispatcher, minutes);
                let before = harness.asked();
                for burst in 0..BURSTS {
                    let phase = crate::live_timer::TICK_INTERVAL * burst / BURSTS;
                    let offset = harness.span_seconds * u64::from(burst) / u64::from(BURSTS);
                    let (passed, publications) = harness.burst(phase, offset);
                    let line = json!({"minutes": minutes, "burst": burst,
                        "span_seconds": harness.span_seconds, "offset_seconds": offset,
                        "publications": publications, "phase_ms": phase.as_millis(),
                        "passed_ms": passed.as_secs_f64() * 1e3});
                    println!("{line}");
                    assert!(
                        passed < crate::live_timer::TICK_INTERVAL,
                        "a burst took longer than the page's tick to reach the line: {line}"
                    );
                    harness.settle_steady();
                }
                let after = harness.asked();
                let line = json!({"minutes": minutes,
                    "publications": after.publications - before.publications,
                    "mailbox_looks": after.looks.looks - before.looks.looks,
                    "views": after.looks.views - before.looks.views,
                    "requests": after.requests - before.requests});
                println!("{line}");
                harness.teardown();
            }),
        );
    }
}

/// A recording a burst is written to, open live in a test window the size of the latency
/// cells'. The collector comes last, so a failed run drops the window before the ring.
struct BurstHarness {
    window: VisualTestContext,
    dashboard: Entity<LiveDashboard>,
    clock: AppClock,
    /// When the next publication is due on the test's clock, on the schedule the window opened
    /// on.
    scheduled: Instant,
    /// How far behind that schedule the publications run, which each burst sets.
    phase: Duration,
    /// The seconds each point of the CPU line stands for in this window and range.
    span_seconds: u64,
    collector: Collector,
}

impl BurstHarness {
    fn setup(dispatcher: gpui::TestDispatcher, minutes: u64) -> Self {
        // The range timed before this one ran on this thread and left its last point behind.
        newest_drawn::forget();
        let collector = Collector::start(minutes * 60);
        let text = std::sync::Arc::new(gpui_apple::AppleTextSystem::new());
        let mut app = TestAppContext::build_with_text_system(dispatcher, Some("burst"), text);
        let (dashboard, mut window) = super::open(&collector.root, &mut app);
        let clock = AppClock::start(&dashboard, &mut window);
        let mut harness = Self {
            window,
            dashboard,
            clock,
            scheduled: Instant::now(),
            phase: Duration::ZERO,
            span_seconds: 0,
            collector,
        };

        harness
            .window
            .simulate_resize(size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)));
        harness
            .dashboard
            .update(&mut harness.window, |dashboard, cx| {
                dashboard.set_range(crate::time_range::Range::minutes(minutes), cx);
                dashboard.navigate("overview", cx);
            });
        let drawn = harness.run_until(OPEN_WAIT, |_| newest().is_some_and(|value| value < PASS));
        assert!(drawn.is_some(), "the line never drew the steady reading");
        harness.span_seconds = newest_drawn::span_seconds(PANEL, LINE)
            .expect("the CPU line draws on a clock, whose points each stand for a span");
        harness.scheduled = Instant::now();
        harness
    }

    fn teardown(self) {
        let Self {
            mut window,
            dashboard,
            collector,
            ..
        } = self;
        crate::live_dashboard::input_tests::close_dashboard_window(&mut window, &dashboard);
        drop(window.cx.update(crate::live_dashboard::uninstall_store));
        window.cx.run_until_parked();
        window.cx.quit();
        drop(collector);
    }

    /// Publishes 100% a second `phase` behind the schedule the window opened on, from the reading
    /// `offset` seconds into a span up to the one that completes the first span whose mean passes
    /// `PASS`, and answers how long the line took to pass it from that publication, and how many
    /// publications the burst took. The line stays below `PASS` until that publication.
    fn burst(&mut self, phase: Duration, offset: u64) -> (Duration, u64) {
        self.phase = phase;
        self.burst_align(offset);
        let publications = burst_publications(offset, self.span_seconds);

        for publication in 1..publications {
            let (_, passed) = self.burst_publish();
            assert!(
                passed.is_none(),
                "the line passed {PASS} after publication {publication} of a burst whose mean \
                 passes it only at publication {publications}"
            );
        }
        let (published, passed) = self.burst_publish();

        let Some(passed) = passed else {
            panic!("the line did not pass {PASS} after publication {publications} of a burst");
        };
        (passed.duration_since(published), publications)
    }

    /// Publishes the steady reading until the next reading falls `offset` seconds into its span.
    fn burst_align(&mut self, offset: u64) {
        assert!(offset < self.span_seconds);
        for _ in 0..self.span_seconds {
            if self.collector.next_second() % self.span_seconds == offset {
                return;
            }
            self.publish(STEADY_PERCENT);
        }
        assert_eq!(self.collector.next_second() % self.span_seconds, offset);
    }

    /// Publishes 100% and plays the app until the next publication is due, and answers when it
    /// published and when a frame's line first passed `PASS`, if one did.
    fn burst_publish(&mut self) -> (Instant, Option<Instant>) {
        let published = self.publish(BURST_PERCENT);
        let due = self.due();

        let played = self.run_until(INPUT_WAIT, |_| passed() || due <= Instant::now());
        assert!(played.is_some(), "the page stopped playing");
        (published, played.filter(|_| passed()))
    }

    /// Publishes the steady reading until the line falls back below `PASS`, then a span more, so
    /// the next burst starts after a span of the steady reading alone.
    fn settle_steady(&mut self) {
        let publications_max = BURST_SPANS_MAX * self.span_seconds;
        let mut published = 0;
        while passed() {
            assert!(published < publications_max, "the line never fell back");
            self.publish(STEADY_PERCENT);
            published += 1;
        }
        for _ in 0..self.span_seconds {
            self.publish(STEADY_PERCENT);
        }
    }

    /// When the next publication is due on the test's clock.
    fn due(&self) -> Instant {
        self.scheduled + self.phase
    }

    /// What the page has asked the store for so far, and the publications it could ask for.
    fn asked(&self) -> Asked {
        Asked {
            publications: self.collector.tick,
            looks: crate::live_dashboard::MAILBOX_LOOKS.with(std::cell::Cell::get),
            requests: self
                .dashboard
                .read_with(&self.window, |dashboard, _| dashboard.generation),
        }
    }

    /// Plays the app until the next publication is due, publishes `percent` and answers when it
    /// did.
    fn publish(&mut self, percent: u32) -> Instant {
        let due = self.due();
        let reached = self.run_until(INPUT_WAIT, |_| due <= Instant::now());
        assert!(reached.is_some(), "a publication never came due");

        self.collector.publish(percent);
        let published = Instant::now();
        self.scheduled += PUBLICATION_INTERVAL;
        published
    }

    /// Plays the app's timers, its wake and the display until `done` holds, and answers when it
    /// first held, or none past `bound`.
    fn run_until(
        &mut self,
        bound: Duration,
        mut done: impl FnMut(&mut Self) -> bool,
    ) -> Option<Instant> {
        let started = Instant::now();
        for _ in 0..super::STEPS_MAX {
            if done(self) {
                return Some(Instant::now());
            }
            if bound < started.elapsed() {
                return None;
            }
            let next = self.clock.step(&self.dashboard, &mut self.window);
            self.clock.wait_until(next);
        }
        panic!("a wait took {} steps", super::STEPS_MAX);
    }
}

/// What the page had asked the store for by some moment.
struct Asked {
    /// The publications the collector had made.
    publications: u64,
    looks: crate::live_dashboard::MailboxLooks,
    /// The requests the page had sent the worker, each of which asks the store.
    requests: u64,
}

/// The value of the newest point Overview's CPU line drew in the last frame that drew it.
fn newest() -> Option<f32> {
    newest_drawn::value(PANEL, LINE)
}

/// Whether the newest point Overview's CPU line drew passes `PASS`.
fn passed() -> bool {
    newest().is_some_and(|value| PASS < value)
}

/// The publications of a burst whose first reading falls `offset` seconds into a span of
/// `span_seconds` after spans of the steady reading alone, up to the one that completes the first
/// span whose mean passes `PASS`.
fn burst_publications(offset: u64, span_seconds: u64) -> u64 {
    assert!(offset < span_seconds);
    let span = f64::from(u32::try_from(span_seconds).unwrap());
    let mut publications = 0;
    for index in 0..BURST_SPANS_MAX {
        let steady_seconds = if index == 0 { offset } else { 0 };
        publications += span_seconds - steady_seconds;
        let steady = f64::from(u32::try_from(steady_seconds).unwrap());
        let sum = f64::from(STEADY_PERCENT) * steady + f64::from(BURST_PERCENT) * (span - steady);
        let mean = sum / span;
        // The drawn value is read back from pixels, so a mean at the mark could read either side.
        assert!(
            (mean - f64::from(PASS)).abs() > 1.0,
            "a burst {offset} seconds into a span of {span_seconds} draws a mean of {mean}"
        );
        if f64::from(PASS) < mean {
            return publications;
        }
    }
    panic!("a burst {offset} seconds into a span of {span_seconds} never passes {PASS}");
}

/// A collector run on one CPU, which publishes a reading of a share of that CPU busy at a time.
/// Dropping it removes its ring and its recording.
struct Collector {
    writer: Writer,
    root: PathBuf,
    tick: u64,
    wall_first: u64,
    cpu: CPUTicks,
}

impl Collector {
    /// Creates a recording and publishes `seconds` of the steady reading, the newest at this
    /// second.
    fn start(seconds: u64) -> Self {
        let root = scratch::directory().join(format!(
            "flightdeck-burst-{}",
            recording::identity_text(recording::random_identity().unwrap())
        ));
        let store = persistence::Store::open(&root).unwrap();
        persistence::retention::Period::from_seconds(86_400)
            .unwrap()
            .write(&private::PrivateDirectory::open(&root).unwrap())
            .unwrap();
        let identity = recording::new_run_identity(store.recording()).unwrap();
        drop(store);
        let place = Place {
            lock_path: root.join("burst.lock"),
            name_prefix: format!("/fdburst{}", std::process::id()),
        };
        let writer =
            Writer::create_recording(&place, SHAPE, &identity, CONTINUOUS_FIRST_NS).unwrap();
        register(&root, &identity, writer.name());
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let mut collector = Self {
            writer,
            root,
            tick: 0,
            wall_first: now - seconds,
            cpu: CPUTicks::default(),
        };

        for _ in 0..seconds {
            collector.publish(STEADY_PERCENT);
        }
        collector
    }

    /// The wall second the next reading is taken in.
    fn next_second(&self) -> u64 {
        self.wall_first + self.tick
    }

    /// Publishes the next second's reading, with `percent` of the CPU busy since the last.
    fn publish(&mut self, percent: u32) {
        assert!(percent <= 100);
        self.cpu.user += percent;
        self.cpu.idle += 100 - percent;
        let memory = Memory {
            total_bytes: 8_589_934_592,
            free_bytes: 4_294_967_296,
            ..Memory::default()
        };
        let times = ObservationTimes {
            wall_ns: self.next_second() * 1_000_000_000,
            continuous_ns: CONTINUOUS_FIRST_NS + self.tick * 1_000_000_000,
            awake_ns: AWAKE_FIRST_NS + self.tick * 1_000_000_000,
        };
        let readings = Readings {
            run_tick: self.tick,
            cpus: &[self.cpu],
            memory: &memory,
            interfaces: &[],
            ioreport: None,
            smc: None,
            processes: &[],
            processes_refused: 0,
            processes_gone: 0,
            coalitions: &[],
            events: &[],
            dropped: Dropped::default(),
        };

        self.writer.publish_observed(&readings, &times);
        self.tick += 1;
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        let unlinked = collector::ring::unlink_generation(self.writer.name());
        let removed = std::fs::remove_dir_all(&self.root);
        if !std::thread::panicking() {
            unlinked.unwrap();
            removed.unwrap();
        }
    }
}

const SHAPE: Shape = Shape {
    slot_count: SLOTS,
    cpu_capacity: 1,
    interface_capacity: 1,
    core_capacity: 1,
    state_capacity: 1,
    fan_capacity: 1,
    process_capacity: 1,
    coalition_capacity: 1,
    event_capacity: 2,
};

/// Names the run in the recording's registry, as the collector does when it starts.
fn register(root: &std::path::Path, identity: &collector::ring::RunIdentity, ring: &str) {
    let lock = private::FileLock::wait_short(&root.join("registration.lock")).unwrap();
    let mut registry = Registry::read(root).unwrap();
    registry
        .add(
            root,
            RegisteredRun {
                identity: *identity,
                ring_name: ring.to_owned(),
                collector_pid: std::process::id(),
            },
        )
        .unwrap();
    registry.write(root).unwrap();
    drop(lock);
}

#[test]
fn a_burst_counts_its_publications_to_the_end_of_the_first_span_whose_mean_passes() {
    // Goal: the burst test expects the line to pass in the publication that completes the first
    // span whose mean passes 70%, the span a burst starts in when it fills more than two thirds
    // of it and the next one otherwise. Method: the publications of bursts starting 0, 3, 6, 9
    // and 12 seconds into a span of fifteen.
    let publications = [0, 3, 6, 9, 12].map(|offset| burst_publications(offset, 15));

    assert_eq!(publications, [15, 12, 24, 21, 18]);
}
