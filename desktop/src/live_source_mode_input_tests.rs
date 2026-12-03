use std::path::{Path, PathBuf};
use std::thread::park_timeout;
use std::time::{Duration, Instant};

use collector::recording::{Registration, identity_text, random_identity};
use collector::ring::{ObservationTimes, Place, Readings, Shape, Writer};
use gpui::{Modifiers, TestAppContext, VisualTestContext, WindowOptions};
use serde_json::Value;

use super::{InputDriver, InputHarness};
use crate::live_dashboard::LiveDashboard;
use crate::live_source::Worker;
use crate::live_source_mode::SourceMode;

#[gpui::test]
fn opening_a_saved_recording_updates_the_existing_window_and_rendered_source_controls(
    cx: &mut TestAppContext,
) {
    // Open a real empty store through the installed File action and platform path response.
    let saved = SavedRecording::new();
    let mut harness = InputHarness::setup(cx);
    assert_eq!(harness.driver.source_title(), "Flightdeck · Live");

    harness.driver.choose_recording(&saved.root);
    harness.driver.await_source(SourceMode::Recorded);

    assert_eq!(harness.driver.source_title(), "Flightdeck · Recorded");
    assert!(harness.driver.visible("source-sidebar:Saved recording"));
    assert!(harness.driver.visible("source-status:Recorded"));
    harness.teardown();
}

#[gpui::test]
fn the_window_bar_names_live_diagnostics_on_the_self_page(cx: &mut TestAppContext) {
    // Goal: a live window never says its readings are a captured file, as the prototype does.
    // Method: open the live Self-monitoring page and read the window bar's note.
    let mut harness = InputHarness::setup_route(cx, "self");
    assert!(
        harness
            .driver
            .visible("source-sidebar:Live Flightdeck diagnostics")
    );
    harness.teardown();
}

#[gpui::test]
fn the_window_bar_names_live_system_information_on_the_computer_page(cx: &mut TestAppContext) {
    // Goal: the Computer page, which reads this Mac and no recording, says so in the window bar.
    // Method: open the Computer page and read the window bar's note.
    let mut harness = InputHarness::setup_route(cx, "computer");
    assert!(
        harness
            .driver
            .visible("source-sidebar:Live system information")
    );
    harness.teardown();
}

#[gpui::test]
fn failing_to_open_a_recording_retains_the_existing_window_source_and_selection(
    cx: &mut TestAppContext,
) {
    // A real reader failure must leave the accepted live presentation and window title intact.
    let mut harness = InputHarness::setup(cx);
    let selected = harness.driver.accepted_selection();
    let missing = unique_root("missing");

    harness.driver.choose_recording(&missing);
    harness.driver.await_open_failure();

    assert_eq!(harness.driver.source_title(), "Flightdeck · Live");
    assert_eq!(harness.driver.accepted_selection(), selected);
    assert!(
        harness
            .driver
            .visible("source-sidebar:Live data from the collector")
    );
    assert!(harness.driver.visible("source-follow:Live"));
    harness.teardown();
}

#[gpui::test]
fn canceling_the_recording_picker_retains_the_existing_window_source_and_selection(
    cx: &mut TestAppContext,
) {
    // Cancel the real installed path prompt before any candidate recording is committed.
    let mut harness = InputHarness::setup(cx);
    let selected = harness.driver.accepted_selection();

    harness.driver.open_from_menu();
    harness.driver.cancel_directory_picker();
    harness.driver.render_pending();

    assert_eq!(harness.driver.source_title(), "Flightdeck · Live");
    assert_eq!(harness.driver.accepted_selection(), selected);
    assert!(
        harness
            .driver
            .visible("source-sidebar:Live data from the collector")
    );
    assert!(harness.driver.visible("source-follow:Live"));
    harness.teardown();
}

#[gpui::test]
fn self_monitoring_preserves_the_paused_inspection_while_the_live_position_advances(
    cx: &mut TestAppContext,
) {
    // Navigate and copy through rendered controls while a real ring advances beyond inspection.
    let mut recording = LiveRecording::new();
    recording.publish();
    let mut harness = InputHarness::setup_source(cx, &recording.root);
    harness.driver.await_publication(1);
    harness.driver.pause_following();
    let requested = harness.driver.inspection_request();
    harness.driver.await_held_publication(1);
    assert_eq!(harness.driver.inspection_request(), requested);
    recording.publish();

    harness.driver.click_source_control("navigation:self");
    harness.driver.await_diagnostic_publication(2);
    recording.publish();
    harness.driver.await_diagnostic_publication(3);

    assert_eq!(harness.driver.inspection_request(), requested);
    assert!(!harness.driver.visible("missing-observation"));
    assert!(!harness.driver.visible("inspection-time"));
    harness.teardown();
}

#[gpui::test]
fn computer_navigation_preserves_the_accepted_diagnostic_inspection(cx: &mut TestAppContext) {
    // Metadata routes must not replace the accepted inspected observation with a null selection.
    let mut recording = LiveRecording::new();
    recording.publish();
    let mut harness = InputHarness::setup_source(cx, &recording.root);
    harness.driver.await_publication(1);
    harness.driver.pause_following();
    let requested = harness.driver.inspection_request();
    harness.driver.await_held_publication(1);
    assert_eq!(harness.driver.inspection_request(), requested);
    recording.publish();

    for _visit in 0..2 {
        harness.driver.click_source_control("navigation:computer");
        harness
            .driver
            .await_source_state(LiveDashboard::tick, |dashboard| {
                dashboard.snapshot.is_some()
            });
        harness.driver.click_source_control("navigation:self");
        harness.driver.await_diagnostic_publication(2);

        assert_eq!(harness.driver.inspection_request(), requested);
    }
    harness.teardown();
}

impl InputHarness {
    fn setup_source(cx: &mut TestAppContext, root: &Path) -> Self {
        let worker = Worker::start(root.to_owned()).unwrap();
        let window = cx.update(|cx| {
            cx.open_window(WindowOptions::default(), |_, cx| {
                crate::native_workflows::create_dashboard(worker, "energy".into(), None, cx)
            })
            .unwrap()
        });
        let view = window.root(cx).unwrap();
        let context = VisualTestContext::from_window(window.into(), cx);
        Self {
            driver: InputDriver { view, context },
        }
    }
}

impl InputDriver {
    fn source_title(&mut self) -> String {
        self.context.window_title().unwrap()
    }

    /// Pauses on the latest reading, which the prototype does by selecting a time on a chart.
    fn pause_following(&mut self) {
        self.view.update(&mut self.context, LiveDashboard::pause);
        self.context.run_until_parked();
    }

    fn visible(&mut self, selector: &'static str) -> bool {
        self.context.debug_bounds(selector).is_some()
    }

    fn click_source_control(&mut self, selector: &'static str) {
        let bounds = super::menu_control_bounds(&mut self.context, selector);
        self.context
            .simulate_click(bounds.center(), Modifiers::none());
        self.context.run_until_parked();
    }

    fn choose_recording(&mut self, root: &Path) {
        self.open_from_menu();
        self.context
            .simulate_path_prompt_response(|_| Some(vec![root.to_owned()]));
        self.view
            .update(&mut self.context, LiveDashboard::native_tick);
    }

    fn await_source(&mut self, mode: SourceMode) {
        self.await_source_state(LiveDashboard::native_tick, |dashboard| {
            dashboard.native.source == mode
        });
    }

    fn await_open_failure(&mut self) {
        self.await_source_state(LiveDashboard::native_tick, |dashboard| {
            dashboard
                .native
                .notice
                .as_ref()
                .is_some_and(|notice| notice.starts_with("Recording unchanged:"))
        });
    }

    fn await_publication(&mut self, publication: u64) {
        self.await_source_state(LiveDashboard::tick, |dashboard| {
            dashboard.snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.selection["selected"]["publication"].as_u64() == Some(publication)
            })
        });
    }

    /// Waits for the hold to have its reading of `publication` and for the page read a pause
    /// may send to be answered. That read asks for the second the held window needs, which may
    /// hold no reading, so the page's own selection cannot show what is held.
    fn await_held_publication(&mut self, publication: u64) {
        self.await_source_state(LiveDashboard::tick, |dashboard| {
            !dashboard.reply_pending
                && dashboard.hold.as_ref().is_some_and(|hold| {
                    hold.reading.complete
                        && hold.reading.failure.is_none()
                        && hold
                            .reading
                            .target
                            .identity
                            .as_ref()
                            .is_some_and(|identity| {
                                identity["publication"].as_u64() == Some(publication)
                            })
                })
        });
    }

    fn await_diagnostic_publication(&mut self, publication: u64) {
        self.await_source_state(LiveDashboard::tick, |dashboard| {
            dashboard.snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.catalog["latest_observation"]["publication"].as_u64() == Some(publication)
            })
        });
    }

    fn await_source_state(
        &mut self,
        step: fn(&mut LiveDashboard, &mut gpui::Context<LiveDashboard>),
        ready: impl Fn(&LiveDashboard) -> bool,
    ) {
        let started = Instant::now();
        let deadline = started + Duration::from_secs(5);
        for _attempt in 0..5001 {
            self.view.update(&mut self.context, step);
            self.context.run_until_parked();
            if self
                .view
                .read_with(&self.context, |dashboard, _| ready(dashboard))
            {
                return;
            }
            if Instant::now() >= deadline {
                break;
            }
            park_timeout(Duration::from_millis(1));
        }
        let observed = self.view.read_with(&self.context, |dashboard, _| {
            serde_json::json!({"route":dashboard.request.route,
                "second":dashboard.request.second,"identity":dashboard.request.identity,
                "generation":dashboard.generation,"error":dashboard.error,
                "reply_pending":dashboard.reply_pending,
                "hold":dashboard.hold.as_ref().map(|hold| serde_json::json!({
                    "second":hold.reading.target.second,
                    "identity":hold.reading.target.identity,
                    "complete":hold.reading.complete,
                    "failure":hold.reading.failure})),
                "notice":dashboard.native.notice,
                "snapshot_generation":dashboard.snapshot.as_ref().map(|s|s.generation),
                "latest":dashboard.snapshot.as_ref().map(|s|&s.catalog["latest_observation"]),
                "selected":dashboard.snapshot.as_ref().map(|s|&s.selection["selected"])})
        });
        panic!(
            "Source input condition did not complete after {:?}; {observed}",
            started.elapsed()
        );
    }

    fn inspection_request(&self) -> (Option<u64>, Option<Value>) {
        self.view.read_with(&self.context, |dashboard, _| {
            (dashboard.request.second, dashboard.request.identity.clone())
        })
    }
}

struct SavedRecording {
    root: PathBuf,
}

impl SavedRecording {
    fn new() -> Self {
        let root = unique_root("saved");
        let store = persistence::Store::open(&root).unwrap();
        drop(store);
        Self { root }
    }
}

impl Drop for SavedRecording {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.root).unwrap();
    }
}

pub(crate) struct LiveRecording {
    pub(crate) root: PathBuf,
    lock_path: PathBuf,
    writer: Writer,
    publication: u64,
    clock_offset_seconds: u64,
}

impl LiveRecording {
    pub(crate) fn new() -> Self {
        Self::with_process_capacity(1)
    }

    /// Starts a Store over this recording with the app's byte budget.
    pub(crate) fn start_store(&self) -> viewer::store::Store {
        viewer::store::Store::start_with_payload(&self.root, viewer::store::BYTES_MAX).unwrap()
    }

    /// The lock file that names the ring, which another reader opens as the persister does.
    pub(crate) fn lock_path(&self) -> &Path {
        &self.lock_path
    }

    pub(crate) fn with_process_capacity(process_capacity: u64) -> Self {
        let root = unique_root("live");
        // The lock file is in a directory beside the recording, which the drop removes with it.
        let name = root.file_name().unwrap().to_str().unwrap();
        let place = Place::in_directory(&root.with_extension("ring"), name).unwrap();
        let shape = Shape {
            slot_count: 4,
            cpu_capacity: 1,
            interface_capacity: 1,
            core_capacity: 1,
            state_capacity: 1,
            fan_capacity: 1,
            process_capacity,
            coalition_capacity: 1,
            event_capacity: 1,
        };
        let (writer, registered) = Registration::start(&root, &place, shape, 1)
            .unwrap()
            .into_parts();
        registered.unwrap();
        Self {
            root,
            lock_path: place.lock_path,
            writer,
            publication: 0,
            clock_offset_seconds: 0,
        }
    }

    pub(crate) fn restart(&mut self) -> collector::ring::RunIdentity {
        let shape = collector::ring::RingReader::open_generation(self.writer.name())
            .unwrap()
            .shape();
        let mut identity = self.writer.identity().unwrap();
        identity.run = random_identity().unwrap();
        self.writer.finish();
        self.clock_offset_seconds += self.publication;
        let place = Place {
            lock_path: self.root.join("restart.lock"),
            name_prefix: format!("/fdr{}", std::process::id()),
        };
        let writer = Writer::create_recording(
            &place,
            shape,
            &identity,
            (self.clock_offset_seconds + 1) * 1_000_000_000,
        )
        .unwrap();
        let mut registry = collector::recording::Registry::read(&self.root).unwrap();
        assert_eq!(registry.runs.len(), 1);
        registry.runs.push(collector::recording::RegisteredRun {
            identity,
            ring_name: writer.name().to_owned(),
            collector_pid: 0,
        });
        registry.write(&self.root).unwrap();
        let previous = std::mem::replace(&mut self.writer, writer);
        collector::ring::unlink_generation(previous.name()).unwrap();
        drop(previous);
        self.publication = 0;

        identity
    }

    pub(crate) fn publish(&mut self) {
        let readings = Readings {
            run_tick: self.publication,
            cpus: &[collector::machine::CPUTicks::default()],
            memory: &collector::machine::Memory::default(),
            interfaces: &[],
            ioreport: None,
            smc: None,
            processes: &[],
            processes_refused: 0,
            processes_gone: 0,
            coalitions: &[],
            events: &[],
            dropped: collector::ring::Dropped::default(),
        };
        self.writer.publish_observed(
            &readings,
            &ObservationTimes {
                wall_ns: (1000 + self.clock_offset_seconds + self.publication) * 1_000_000_000,
                continuous_ns: (self.clock_offset_seconds + self.publication + 1) * 1_000_000_000,
                awake_ns: (self.clock_offset_seconds + self.publication + 1) * 1_000_000_000,
            },
        );
        self.publication += 1;
    }

    /// The publication of the newest second the recording published, which counts the seconds it
    /// published.
    pub(crate) fn publication(&self) -> u64 {
        self.publication
    }

    pub(crate) fn publish_resources(&mut self) {
        self.publish_resources_with_processes(&[]);
    }

    pub(crate) fn publish_resources_with_processes(
        &mut self,
        processes: &[collector::processes::Process],
    ) {
        let elapsed = self.clock_offset_seconds + self.publication;
        let count = u32::try_from(elapsed).unwrap();
        let cpus = [collector::machine::CPUTicks {
            user: count,
            idle: count,
            ..collector::machine::CPUTicks::default()
        }];
        let memory = collector::machine::Memory {
            total_bytes: 9_007_199_254_740_993,
            ..collector::machine::Memory::default()
        };
        let mut name = [0_u8; collector::interfaces::IFNAMSIZ];
        name[..3].copy_from_slice(b"en0");
        let interfaces = [collector::interfaces::Interface {
            index: 7,
            name: collector::interfaces::Name::from_bytes(name, 3).unwrap(),
            received_bytes: elapsed,
            sent_bytes: elapsed,
            received_packets: elapsed,
            sent_packets: elapsed,
            receive_errors: 0,
            send_errors: 0,
            receive_drops: 0,
        }];
        self.writer.publish_observed(
            &Readings {
                run_tick: self.publication,
                cpus: &cpus,
                memory: &memory,
                interfaces: &interfaces,
                ioreport: None,
                smc: Some(collector::ring::SmcReadings {
                    power_watts: 0.1,
                    soc_celsius: 40.0,
                    cpu_celsius: None,
                    gpu_celsius: None,
                    fan_rpm: &[1234.0],
                }),
                processes,
                processes_refused: 0,
                processes_gone: 0,
                coalitions: &[],
                events: &[],
                dropped: collector::ring::Dropped::default(),
            },
            &ObservationTimes {
                wall_ns: (1000 + elapsed) * 1_000_000_000,
                continuous_ns: (elapsed + 1) * 1_000_000_000,
                awake_ns: (elapsed + 1) * 1_000_000_000,
            },
        );
        self.publication += 1;
    }

    /// Lets `seconds` of every clock pass with no tick, so the next tick is that much later.
    pub(crate) fn skip_seconds(&mut self, seconds: u64) {
        self.clock_offset_seconds += seconds;
    }

    /// The wall-clock second of the newest tick published.
    pub(crate) fn last_second(&self) -> u64 {
        assert!(self.publication > 0);
        1000 + self.clock_offset_seconds + self.publication - 1
    }
}

impl Drop for LiveRecording {
    fn drop(&mut self) {
        self.writer.finish();
        collector::ring::unlink_generation(self.writer.name()).unwrap();
        std::fs::remove_dir_all(&self.root).unwrap();
        std::fs::remove_dir_all(self.root.with_extension("ring")).unwrap();
    }
}

fn unique_root(kind: &str) -> PathBuf {
    let token = identity_text(random_identity().unwrap());
    scratch::directory().join(format!("flightdeck-source-{kind}-{token}"))
}
