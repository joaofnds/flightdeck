use std::path::{Path, PathBuf};

use collector::recording::{Registration, identity_text, random_identity};
use collector::ring::{ObservationTimes, Place, Readings, Shape, Writer};
use gpui::TestAppContext;

use super::{InputDriver, InputHarness, OPENED_SECOND};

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
fn canceling_the_recording_picker_keeps_the_window_s_recording_and_held_second(
    cx: &mut TestAppContext,
) {
    // Goal: canceling File > Open Recording leaves the window on the recording it showed, still
    // holding the second it held.
    // Method: open the Energy page over a recording, hold its oldest second, open the recording
    // picker through the installed action and cancel it. Read the window's title, its window bar
    // note, its control to go back to the newest second and the second its chart shows.
    let mut harness = InputHarness::setup(cx);
    harness.driver.select_second(OPENED_SECOND - 3);
    harness.driver.render_pending();

    harness.driver.open_from_menu();
    harness.driver.cancel_directory_picker();
    harness.driver.render_pending();

    let shown = (
        harness.driver.source_title(),
        harness
            .driver
            .visible("source-sidebar:Live data from the collector"),
        harness.driver.visible("source-follow:Live"),
        harness.driver.shown_second(),
    );
    assert_eq!(
        shown,
        (
            "Flightdeck · Live".to_owned(),
            true,
            true,
            Some(OPENED_SECOND - 3)
        )
    );
    harness.teardown();
}

impl InputDriver {
    fn source_title(&mut self) -> String {
        self.context.window_title().unwrap()
    }

    fn visible(&mut self, selector: &'static str) -> bool {
        self.context.debug_bounds(selector).is_some()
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
