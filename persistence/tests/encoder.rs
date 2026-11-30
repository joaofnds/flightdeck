#[cfg(test)]
#[path = "encoder_fixture/mod.rs"]
mod fixture;

#[cfg(test)]
#[path = "query_support/schema.rs"]
mod saved_schema;

#[cfg(test)]
mod tests {
    use super::fixture;
    use super::saved_schema;

    use collector::processes::Unreadable;
    use collector::ring::{DictionaryCapacity, Place, RingReader, Writer};
    use collector::tracker::{Event, Noticed};
    use persistence::engine::{Engine, Row, scan};
    use persistence::resources::{Footprint, WORKING_BYTES_MAX, Watchdog};
    use persistence::schema::{BATTERY_FIELDS, IDENTITY_FIELDS, TABLES, Table};
    use persistence::{Encoder, IdentitySource, Limits, Observation, Window};
    use polars::prelude::{Field, Schema};
    use polars_parquet::parquet::compression::Compression;
    use polars_parquet::parquet::metadata::RowGroupMetadata;
    use polars_parquet::parquet::read::read_metadata;
    use std::io::Write;
    use std::os::unix::fs::DirBuilderExt;
    use std::path::PathBuf;
    use std::process::{Command, Output};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    struct Directory(PathBuf);
    static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

    impl Directory {
        fn new() -> Self {
            let unique = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
            let directory = std::env::temp_dir()
                .join(format!("task19-encoder-{}-{unique}", std::process::id()));
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&directory)
                .unwrap();
            Self(directory)
        }
    }
    impl Drop for Directory {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn preserves_typed_values_and_unknown_availability() {
        // Goal: each source remains queryable with measured zero distinct from absence.
        // Method: encode a bounded complete fixture then independently query typed fields.
        let directory = Directory::new();
        let window = unavailable_window();

        let manifest = Encoder.encode(&window, &directory.0).unwrap();

        assert_eq!(manifest.len(), 10);
        assert_eq!(
            count(
                &directory,
                "ticks",
                "wall_ns IS NULL AND gpu_energy_nj IS NULL \
            AND power_watts IS NULL AND soc_celsius IS NULL AND dropped_starts=11 \
            AND dropped_execs=12 AND dropped_exits=13"
            ),
            1
        );
        assert_eq!(
            count(
                &directory,
                "processes",
                "pid=0 AND user_ns=0 AND system_ns=3 \
            AND energy_nj=4 AND instructions=5 AND super_instructions=6 AND cycles=7 \
            AND idle_wakeups=8 AND interrupt_wakeups=9 AND pageins=10 AND resident_bytes=11 \
            AND footprint_bytes=12 AND disk_read_bytes=13 AND disk_written_bytes=14 \
            AND threads=-1 AND faults=2 AND context_switches=3 AND mach_syscalls=2147483647 \
            AND unix_syscalls=-2147483648"
            ),
            1
        );
        assert_eq!(
            count(
                &directory,
                "events",
                "pid=42 AND availability=1 \
            AND user_ns IS NULL AND awake_ns_at_start IS NULL AND noticed=1"
            ),
            1
        );
        assert_eq!(
            count(
                &directory,
                "events",
                "pid=43 AND availability=0 AND user_ns=52"
            ),
            1
        );
        assert_eq!(
            count(
                &directory,
                "events",
                "pid=41 AND coalition IS NULL \
            AND awake_ns_at_start IS NULL AND kind=1"
            ),
            1
        );
        assert_eq!(
            count(&directory, "memory", "total_bytes=1 AND pressure=1"),
            1
        );
        assert_eq!(
            count(&directory, "interfaces", "interface=1 AND receive_drops=8"),
            1
        );
    }

    fn unavailable_window() -> Window {
        let shape = fixture::profile(false);
        let mut tick = fixture::tick(&shape);
        tick.run_tick = 99;
        tick.ioreport_read = false;
        tick.smc_read = false;
        tick.gpu_active_ns.clear();
        tick.fan_rpm.clear();
        tick.processes[0].usage.user_ns = 0;
        tick.events = 7..10;
        let events = [
            Event::Start {
                pid: 41,
                coalition: None,
            },
            Event::Exit {
                pid: 42,
                last: Err(Unreadable::Refused),
                noticed: Noticed::AlreadyExited,
            },
            Event::Exit {
                pid: 43,
                last: Ok(fixture::usage(50)),
                noticed: Noticed::OnExit,
            },
        ];
        let numbered: Vec<_> = events
            .iter()
            .enumerate()
            .map(|(index, event)| persistence::NumberedEvent {
                number: u64::try_from(index).unwrap() + 7,
                tick: 99,
                event,
            })
            .collect();
        let identity = fixture::window(false).identity;
        let mut window = Window::new(identity, Limits::from_shape(&shape).unwrap());
        window
            .push_tick(
                &Observation {
                    publication: 8,
                    wall_ns: None,
                    continuous_ns: None,
                    awake_ns: None,
                },
                &tick,
                &numbered,
            )
            .unwrap();

        window
    }

    #[test]
    fn preserves_exact_saved_schema_with_empty_measurement_tables() {
        // Goal: persisted column names, positions and widths remain stable even without rows.
        // Method: independently describe every Parquet table, including the empty fan table.
        let directory = Directory::new();
        let window = unavailable_window();

        Encoder.encode(&window, &directory.0).unwrap();

        assert_eq!(count(&directory, "fans", "true"), 0);
        assert_saved_schema(&directory, SavedSchema::Original);
    }

    #[test]
    fn preserves_exact_saved_schema_for_all_captured_extensions() {
        // Goal: optional fields retain their complete ordered storage contract alongside base data.
        // Method: capture all extensions, including empty identity tables, then inspect real files.
        let directory = Directory::new();
        let window = extended_window(&directory);

        Encoder.encode(&window, &directory.0).unwrap();

        assert_saved_schema(&directory, SavedSchema::Extended);
    }

    #[derive(Clone, Copy)]
    enum SavedSchema {
        Original,
        Extended,
    }

    fn assert_saved_schema(directory: &Directory, schema: SavedSchema) {
        for table in TABLES {
            let mut expected = table
                .catalog()
                .columns
                .iter()
                .map(|column| (column.name, persistence::schema::storage_name(column.kind)))
                .collect::<Vec<_>>();
            if matches!(schema, SavedSchema::Extended) {
                match table {
                    Table::Ticks => {
                        expected.extend(BATTERY_FIELDS);
                        expected.push(("physical_disks", "VARCHAR"));
                    }
                    Table::Processes | Table::Events => expected.extend(IDENTITY_FIELDS),
                    _ => {}
                }
            }
            if matches!(table, Table::Events) {
                expected.extend([
                    ("event_observation_version", "UTINYINT"),
                    ("event_observation_availability", "UTINYINT"),
                ]);
            }
            let expected = expected
                .into_iter()
                .map(|(name, kind)| Field::new(name.into(), saved_schema::data_type(kind)))
                .collect::<Schema>();
            let path = directory.0.join(format!("{}.parquet", table.name()));

            let actual = scan(&path, persistence::engine::FileCRC::unsealed())
                .unwrap()
                .collect_schema()
                .unwrap();

            assert_eq!(*actual, expected, "saved schema for {}", table.name());
        }
    }

    fn extended_window(directory: &Directory) -> Window {
        let mut shape = fixture::profile(false);
        shape.slot_count = 2;
        shape.event_capacity = 2;
        let mut tick = fixture::tick(&shape);
        tick.processes.clear();
        tick.processes_refused = 0;
        tick.processes_gone = 0;
        tick.battery = Some(collector::battery::BatteryReading {
            source_continuous_ns: 1,
            current_ma: Some(i64::MIN),
            ..collector::battery::BatteryReading::default()
        });
        tick.disks = Some(collector::disks::DiskSnapshot::default());
        let mut window = Window::new(
            fixture::window(false).identity,
            Limits::from_shape(&shape).unwrap(),
        );
        let place = Place {
            lock_path: directory.0.join("identity.lock"),
            name_prefix: "fdencschema".into(),
        };
        let writer = Writer::create_with_identity(
            &place,
            shape,
            DictionaryCapacity {
                entries: 1,
                arena_bytes: 4096,
            },
            &window.identity.run,
            0,
        )
        .unwrap();
        let reader = RingReader::open(&place.lock_path).unwrap();
        window
            .push_tick_with_identity(
                &Observation {
                    publication: 1,
                    wall_ns: Some(1),
                    continuous_ns: Some(1),
                    awake_ns: Some(1),
                },
                &tick,
                &[],
                &IdentitySource {
                    reader: &reader,
                    processes: &[],
                    events: &[],
                },
            )
            .unwrap();
        drop(reader);
        let name = writer.name().to_owned();
        drop(writer);
        collector::ring::unlink_generation(&name).unwrap();

        window
    }

    #[test]
    fn admits_a_window_by_at_least_the_memory_of_each_frame() {
        // Goal: the bound the encoder admits a window by covers what each of its frames takes,
        // so a column added to the catalog cannot outgrow it unseen.
        // Method: build every table's frame of a 61-tick window and of one with groups held,
        // and compare each frame's own estimate of its memory with the bound.
        let directory = Directory::new();
        for window in [fixture::window(false), extended_window(&directory)] {
            for table in TABLES {
                let frame = persistence::frame(table, &window).unwrap();
                let bytes = u64::try_from(frame.estimated_size(true)).unwrap();
                let bound = persistence::frame_bytes(table, &window).unwrap();
                assert!(bytes <= bound, "{}: {bytes} > {bound}", table.name());
            }
        }
    }

    #[test]
    fn refuses_to_replace_an_existing_table_file() {
        // Goal: encoding cannot overwrite a table already present in the private directory.
        // Method: reserve its first output name and verify both the error and original bytes.
        let directory = Directory::new();
        let window = unavailable_window();
        let path = directory.0.join("ticks.parquet");
        std::fs::write(&path, b"reserved table").unwrap();

        let result = Encoder.encode(&window, &directory.0);

        assert!(matches!(
            result,
            Err(persistence::Error::Bound("existing table"))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), b"reserved table");
    }

    #[test]
    fn writes_bounded_zstd_row_groups_without_bloom_filters() {
        // Goal: native encoding preserves bounded row groups and the recording compression policy.
        // Method: independently inspect Parquet metadata for a table crossing one group boundary.
        let directory = Directory::new();
        let mut shape = fixture::profile(false);
        shape.process_capacity = 300;
        let tick = fixture::tick(&shape);
        let mut window = Window::new(
            fixture::window(false).identity,
            Limits::from_shape(&shape).unwrap(),
        );
        for publication in 1..=61 {
            window
                .push_tick(
                    &Observation {
                        publication,
                        wall_ns: Some(publication),
                        continuous_ns: Some(publication),
                        awake_ns: Some(publication),
                    },
                    &tick,
                    &[],
                )
                .unwrap();
        }

        Encoder.encode(&window, &directory.0).unwrap();

        let path = directory.0.join("processes.parquet");
        let metadata = read_metadata(&mut std::fs::File::open(&path).unwrap()).unwrap();
        let groups: Vec<_> = metadata
            .row_groups
            .iter()
            .map(RowGroupMetadata::num_rows)
            .collect();
        let incompatible = metadata
            .row_groups
            .iter()
            .flat_map(RowGroupMetadata::parquet_columns)
            .filter(|column| {
                column.compression() != Compression::Zstd || column.bloom_filter_offset().is_some()
            })
            .count();
        assert_eq!(groups, [16_384, 1916]);
        assert_eq!(incompatible, 0);
    }

    fn count(directory: &Directory, table: &str, condition: &str) -> u64 {
        let engine = Engine::new();
        let path = directory.0.join(format!("{table}.parquet"));
        engine
            .register_lazy(
                "saved",
                scan(&path, persistence::engine::FileCRC::unsealed()).unwrap(),
            )
            .unwrap();

        let frame = engine
            .query(&format!("SELECT count(*) FROM saved WHERE {condition}"))
            .unwrap();

        Row::new(&frame, 0).unwrap().get(0).unwrap()
    }

    #[test]
    fn refuses_an_overfull_window_without_changing_its_staged_readings() {
        // Goal: delayed persistence cannot accumulate a second window in working memory.
        // Method: fill sixty-one publications, refuse the next, then check retained counts.
        let mut window = fixture::window(false);
        let shape = fixture::profile(false);
        let tick = fixture::tick(&shape);
        let before = window.staged_bytes();

        let refused = window.push_tick(
            &Observation {
                publication: 62,
                wall_ns: Some(1),
                continuous_ns: Some(60_000_000_000),
                awake_ns: Some(60_000_000_000),
            },
            &tick,
            &[],
        );

        assert!(matches!(
            refused,
            Err(persistence::Error::Bound("window ticks"))
        ));
        assert_eq!(window.tick_count(), 61);
        assert_eq!(window.staged_bytes(), before);
    }

    #[test]
    fn refuses_a_tick_that_outgrows_its_validated_source_capacity() {
        // Goal: a changed or corrupt source cannot grow a validated staging allocation.
        // Method: grow the process section past its bound and retain an empty window.
        let shape = fixture::profile(false);
        let mut tick = fixture::tick(&shape);
        tick.processes.push(tick.processes[0]);
        let mut window = Window::new(
            fixture::window(false).identity,
            Limits::from_shape(&shape).unwrap(),
        );
        let before = window.staged_bytes();

        let refused = window.push_tick(
            &Observation {
                publication: 1,
                wall_ns: None,
                continuous_ns: None,
                awake_ns: None,
            },
            &tick,
            &[],
        );

        assert!(matches!(
            refused,
            Err(persistence::Error::Bound("tick section rows"))
        ));
        assert_eq!(window.tick_count(), 0);
        assert_eq!(window.staged_bytes(), before);
    }

    #[test]
    fn bounds_a_fully_populated_sixty_one_tick_capacity_profile() {
        // Goal: the complete measured-capacity schema fits the proposed whole-worker budget.
        // Method: stage and encode 61 injected ticks in an isolated native-observed child.
        let output = child("full");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn releases_native_window_working_state_after_warmup() {
        // Goal: repeated encoding has bounded steady physical-footprint growth.
        // Method: observe 8 warmups then 64 complete small windows in an isolated child.
        let output = child("growth");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn rejects_a_native_megabyte_per_window_leak() {
        // Goal: the growth observation detects native allocation outside Rust GlobalAlloc.
        // Method: retain and touch 1 MiB malloc blocks after each encoded small window.
        let output = child("leak");
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("unstable native footprint"));
    }

    #[test]
    fn terminates_on_a_low_native_footprint_allowance() {
        // Goal: native memory refusal ends the worker without returning an encoder success.
        // Method: touch native pages above a baseline-relative limit and reap the exit.
        let output = child("watchdog");
        assert_eq!(output.status.code(), Some(74));
        assert!(String::from_utf8_lossy(&output.stderr).contains("memory limit current="));
    }

    #[test]
    fn terminates_a_blocked_operation_at_its_drain_deadline() {
        // Goal: native engine or durability hangs cannot hold the steady worker forever.
        // Method: block a guarded native call past a short configured drain deadline.
        let output = child("deadline");

        assert_eq!(output.status.code(), Some(75));
    }

    #[test]
    fn native_memory_refusal_ignores_a_stalled_diagnostic_sink() {
        // Goal: a blocked reporter writer cannot postpone native memory refusal.
        // Method: fill a child's private stderr socket and reap its real watchdog exit.
        assert_eq!(diagnostic_child("memory-stalled").code(), Some(74));
    }

    #[test]
    fn operation_deadline_ignores_a_stalled_diagnostic_sink() {
        // Goal: a blocked reporter writer cannot postpone the operation deadline.
        // Method: fill a child's private stderr socket and reap its real watchdog exit.
        assert_eq!(diagnostic_child("deadline-stalled").code(), Some(75));
    }

    #[test]
    fn native_memory_refusal_ignores_an_occupied_diagnostic_formatter() {
        // Goal: a formatter holding diagnostic staging cannot postpone memory refusal.
        // Method: witness Display entry before arming the child's real memory watchdog.
        assert_eq!(diagnostic_child("memory-occupied").code(), Some(74));
    }

    #[test]
    fn operation_deadline_ignores_an_occupied_diagnostic_formatter() {
        // Goal: a formatter holding diagnostic staging cannot postpone the deadline.
        // Method: witness Display entry before arming the child's real operation watchdog.
        assert_eq!(diagnostic_child("deadline-occupied").code(), Some(75));
    }

    fn diagnostic_child(mode: &str) -> std::process::ExitStatus {
        if let Ok(selected) = std::env::var("FLIGHTDECK_WATCHDOG_DIAGNOSTIC_TEST") {
            assert_eq!(selected, mode);
            diagnostic_child_run(mode);
            panic!("watchdog did not terminate diagnostic fixture");
        }

        let test = match mode {
            "memory-stalled" => "native_memory_refusal_ignores_a_stalled_diagnostic_sink",
            "deadline-stalled" => "operation_deadline_ignores_a_stalled_diagnostic_sink",
            "memory-occupied" => "native_memory_refusal_ignores_an_occupied_diagnostic_formatter",
            "deadline-occupied" => "operation_deadline_ignores_an_occupied_diagnostic_formatter",
            _ => panic!("unknown diagnostic watchdog fixture"),
        };
        let directory = Directory::new();
        let stdout = directory.0.join("stdout");
        let stderr = directory.0.join("stderr");
        let ready = directory.0.join("ready");
        let process = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("tests::{test}"), "--nocapture"])
            .env("FLIGHTDECK_WATCHDOG_DIAGNOSTIC_TEST", mode)
            .env("FLIGHTDECK_WATCHDOG_DIAGNOSTIC_READY", &ready)
            .stdout(std::fs::File::create_new(&stdout).unwrap())
            .stderr(std::fs::File::create_new(&stderr).unwrap())
            .spawn()
            .unwrap();
        let mut child = DiagnosticChild(Some(process));
        let status = child.wait_bounded(&ready);
        let output = std::fs::read_to_string(stdout).unwrap();
        let errors = std::fs::read_to_string(stderr).unwrap();
        assert!(
            output
                .lines()
                .any(|line| line == "diagnostic_watchdog_ready"),
            "fixture did not reach installed reporter: {status}\n{output}\n{errors}"
        );
        status
    }

    struct DiagnosticChild(Option<std::process::Child>);

    impl DiagnosticChild {
        fn wait_bounded(&mut self, ready: &std::path::Path) -> std::process::ExitStatus {
            let mut deadline = Instant::now() + std::time::Duration::from_secs(10);
            let mut armed = false;
            for _poll in 0..10_000 {
                if let Some(status) = self.0.as_mut().unwrap().try_wait().unwrap() {
                    self.0 = None;
                    return status;
                }
                if !armed {
                    if ready.try_exists().unwrap() {
                        deadline = Instant::now() + std::time::Duration::from_secs(2);
                        armed = true;
                    }
                }
                if Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            panic!("diagnostic watchdog child exceeded independent deadline");
        }
    }

    impl Drop for DiagnosticChild {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                if child.try_wait().unwrap().is_none() {
                    child.kill().unwrap();
                    child.wait().unwrap();
                }
            }
        }
    }

    fn diagnostic_child_run(mode: &str) {
        let sink = mode.ends_with("stalled").then(StalledDiagnostics::new);
        collector::diagnostics::install(collector::diagnostics::Role::Persister);
        let formatter = sink.is_none().then(OccupiedDiagnostic::start);
        if sink.is_some() {
            collector::diagnostics::error(format_args!("occupy stalled diagnostic sink"));
        }
        println!("diagnostic_watchdog_ready");
        std::io::stdout().flush().unwrap();
        let ready = std::env::var_os("FLIGHTDECK_WATCHDOG_DIAGNOSTIC_READY").unwrap();
        std::fs::write(ready, b"ready").unwrap();

        if mode.starts_with("memory") {
            let baseline = Footprint::read().unwrap();
            let guard = Watchdog::start(baseline.lifetime_bytes_max + 4 * 1024 * 1024).unwrap();
            let native = NativeBlock::new(16 * 1024 * 1024);
            std::thread::sleep(std::time::Duration::from_secs(2));
            drop(native);
            drop(guard);
        } else {
            let guard = Watchdog::with_operation_limit(
                WORKING_BYTES_MAX,
                std::time::Duration::from_millis(100),
            )
            .unwrap();
            let operation = guard.operation().unwrap();
            assert_eq!(unsafe { usleep(500_000) }, 0);
            drop(operation);
            drop(guard);
        }
        drop(formatter);
        drop(sink);
    }

    struct StalledDiagnostics(std::os::unix::net::UnixStream);

    impl StalledDiagnostics {
        fn new() -> Self {
            use std::os::fd::AsRawFd;

            let (mut writer, reader) = std::os::unix::net::UnixStream::pair().unwrap();
            writer.set_nonblocking(true).unwrap();
            let mut full = false;
            for _write in 0..4_096 {
                match writer.write(&[b'x'; 4_096]) {
                    Ok(count) => assert!(count > 0),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        full = true;
                        break;
                    }
                    Err(error) => panic!("diagnostic socket fill failed: {error}"),
                }
            }
            assert!(full, "diagnostic socket exceeded fixture fill bound");
            writer.set_nonblocking(false).unwrap();
            assert_eq!(unsafe { dup2(writer.as_raw_fd(), 2) }, 2);
            Self(reader)
        }
    }

    impl Drop for StalledDiagnostics {
        fn drop(&mut self) {
            self.0.shutdown(std::net::Shutdown::Both).unwrap();
        }
    }

    struct OccupiedDiagnostic {
        release: std::sync::mpsc::SyncSender<()>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    struct DiagnosticFormatter {
        entered: std::sync::mpsc::SyncSender<()>,
        release: std::sync::mpsc::Receiver<()>,
    }

    impl OccupiedDiagnostic {
        fn start() -> Self {
            let (entered, witness) = std::sync::mpsc::sync_channel(0);
            let (release, wait) = std::sync::mpsc::sync_channel(1);
            let thread = std::thread::spawn(move || {
                collector::diagnostics::error(format_args!(
                    "{}",
                    DiagnosticFormatter {
                        entered,
                        release: wait,
                    }
                ));
            });
            witness
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap();
            Self {
                release,
                thread: Some(thread),
            }
        }
    }

    impl Drop for OccupiedDiagnostic {
        fn drop(&mut self) {
            self.release.send(()).unwrap();
            self.thread.take().unwrap().join().unwrap();
        }
    }

    impl std::fmt::Display for DiagnosticFormatter {
        fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            self.entered.send(()).unwrap();
            self.release
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            output.write_str("released diagnostic formatter")
        }
    }

    #[test]
    fn terminates_native_encoding_before_a_pending_window_can_publish() {
        // Goal: real engine allocations during encoding cannot publish beyond the guard.
        // Method: encode a full window above a small native allowance after creating pending.
        let run = child_fixture("pending-watchdog");

        assert_eq!(run.output.status.code(), Some(74));
        let stdout = String::from_utf8(run.output.stdout).unwrap();
        let pending = stdout
            .lines()
            .find_map(|line| line.strip_prefix("pending_path="))
            .map(PathBuf::from)
            .unwrap();
        assert!(pending.starts_with(&run.directory.0));
        assert!(std::fs::read_dir(pending).unwrap().take(11).any(|entry| {
            entry
                .unwrap()
                .path()
                .extension()
                .is_some_and(|value| value == "parquet")
        }));
        let store = persistence::Store::open(&run.directory.0).unwrap();
        let mut identity = fixture::window(false).identity;
        identity.run.recording = store.recording();
        let saved = persistence::canonical::catalog::Catalog::open(
            &run.directory.0,
            &std::sync::Arc::new(persistence::resources::ByteBudget::new(1 << 28)),
        )
        .unwrap()
        .windows_of(
            &identity.run,
            &mut persistence::canonical::ReadWork::default(),
        )
        .unwrap();
        assert!(saved.is_empty());
    }

    struct ResourceRun {
        output: Output,
        directory: Directory,
    }

    fn child(mode: &str) -> Output {
        child_fixture(mode).output
    }

    fn child_fixture(mode: &str) -> ResourceRun {
        if let Ok(selected) = std::env::var("FLIGHTDECK_ENCODER_RESOURCE_TEST") {
            assert_eq!(selected, mode);
            println!("resource_child_started={mode}");
            std::io::stdout().flush().unwrap();
            resource_child(mode);
            std::process::exit(0);
        }
        let test = match mode {
            "full" => "tests::bounds_a_fully_populated_sixty_one_tick_capacity_profile",
            "growth" => "tests::releases_native_window_working_state_after_warmup",
            "leak" => "tests::rejects_a_native_megabyte_per_window_leak",
            "watchdog" => "tests::terminates_on_a_low_native_footprint_allowance",
            "deadline" => "tests::terminates_a_blocked_operation_at_its_drain_deadline",
            "pending-watchdog" => {
                "tests::terminates_native_encoding_before_a_pending_window_can_publish"
            }
            _ => panic!("unknown resource child"),
        };
        let directory = Directory::new();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env("FLIGHTDECK_ENCODER_RESOURCE_TEST", mode)
            .env("FLIGHTDECK_ENCODER_RESOURCE_ROOT", &directory.0)
            .output()
            .unwrap();
        println!("{}", String::from_utf8_lossy(&output.stdout));
        println!("{}", String::from_utf8_lossy(&output.stderr));
        assert!(
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .any(|line| line == format!("resource_child_started={mode}"))
        );
        ResourceRun { output, directory }
    }

    fn resource_child(mode: &str) {
        if mode == "pending-watchdog" {
            pending_native_encode();
            panic!("native encoding watchdog did not terminate");
        }
        if mode == "deadline" {
            let guard = Watchdog::with_operation_limit(
                WORKING_BYTES_MAX,
                std::time::Duration::from_millis(100),
            )
            .unwrap();
            let operation = guard.operation().unwrap();
            assert_eq!(unsafe { usleep(500_000) }, 0);
            drop(operation);
            drop(guard);
            panic!("watchdog did not terminate blocked operation");
        }
        if mode == "watchdog" {
            assert_eq!(unsafe { atexit(unexpected_cleanup) }, 0);
            let baseline = Footprint::read().unwrap();
            let guard = Watchdog::start(baseline.lifetime_bytes_max + 4 * 1024 * 1024).unwrap();
            let native = NativeBlock::new(16 * 1024 * 1024);
            std::thread::sleep(std::time::Duration::from_secs(2));
            drop(native);
            drop(guard);
            panic!("watchdog did not terminate");
        }
        let guard = Watchdog::start(WORKING_BYTES_MAX).unwrap();
        if mode == "full" {
            full_window();
        } else {
            growth_windows(mode == "leak");
        }
        drop(guard);
    }

    fn pending_native_encode() {
        let root = PathBuf::from(std::env::var_os("FLIGHTDECK_ENCODER_RESOURCE_ROOT").unwrap());
        let store = persistence::Store::open(&root).unwrap();
        let mut window = fixture::window(true);
        window.identity.run.recording = store.recording();
        let pending = persistence::canonical::ready_fixture::ReadyWindow::create(&root).unwrap();
        println!("pending_path={}", pending.path().display());
        std::io::stdout().flush().unwrap();
        let baseline = Footprint::read().unwrap();
        let guard = Watchdog::start(baseline.lifetime_bytes_max + 32 * 1024 * 1024).unwrap();
        Encoder.encode(&window, pending.path()).unwrap();
        drop(guard);
    }

    fn full_window() {
        let directory = Directory::new();
        let start = Instant::now();
        let window = fixture::window(true);
        println!(
            "full staged_bytes={} stage_ns={}",
            window.staged_bytes(),
            start.elapsed().as_nanos()
        );
        let encoded = Encoder.encode(&window, &directory.0).unwrap();
        let footprint = Footprint::read().unwrap();
        println!(
            "full total_ns={} current_bytes={} peak_bytes={} tables={encoded:?}",
            start.elapsed().as_nanos(),
            footprint.current_bytes,
            footprint.lifetime_bytes_max
        );
        assert!(footprint.lifetime_bytes_max <= WORKING_BYTES_MAX);
        assert_eq!(count(&directory, "processes", "true"), 732_000);
        assert_eq!(count(&directory, "coalitions", "true"), 1_731_424);
        assert_eq!(count(&directory, "events", "true"), 999_424);
        assert_saved_schema(&directory, SavedSchema::Original);
    }

    fn growth_windows(leak: bool) {
        let mut footprints = Vec::with_capacity(64);
        let mut leaks = Vec::with_capacity(72);
        for index in 0..72 {
            let directory = Directory::new();
            let window = fixture::window(false);
            Encoder.encode(&window, &directory.0).unwrap();
            drop(window);
            if leak {
                leaks.push(NativeBlock::new(1024 * 1024));
            }
            let footprint = Footprint::read().unwrap();
            println!(
                "window={index} current_bytes={} peak_bytes={}",
                footprint.current_bytes, footprint.lifetime_bytes_max
            );
            if index >= 8 {
                footprints.push(footprint.current_bytes);
            }
        }
        assert!(
            stable_growth(&footprints),
            "unstable native footprint: {footprints:?}"
        );
    }

    /// Evaluates the observed completed-window footprints after the warmup period.
    #[must_use]
    pub fn stable_growth(footprints: &[u64]) -> bool {
        if footprints.len() != 64 {
            return false;
        }
        let first = footprints[0];
        let Some(last) = footprints.last() else {
            return false;
        };
        if last.saturating_sub(first) > 63 * 128 * 1024 {
            return false;
        }
        let minimum = footprints.iter().min();
        let maximum = footprints.iter().max();
        match (minimum, maximum) {
            (Some(minimum), Some(maximum)) => maximum.saturating_sub(*minimum) <= 8 * 1024 * 1024,
            _ => false,
        }
    }

    struct NativeBlock(*mut std::ffi::c_void);

    impl NativeBlock {
        fn new(bytes: usize) -> Self {
            assert!(bytes <= 16 * 1024 * 1024);
            let pointer = unsafe { malloc(bytes) };
            assert!(!pointer.is_null());
            unsafe {
                pointer.cast::<u8>().write_bytes(0x7f, bytes);
            }
            // Nothing reads the block, so an optimized build would remove its allocation, its
            // write and its free, and the footprint these tests measure would never grow.
            Self(std::hint::black_box(pointer))
        }
    }
    impl Drop for NativeBlock {
        fn drop(&mut self) {
            unsafe {
                free(self.0);
            }
        }
    }
    unsafe extern "C" {
        fn dup2(source: i32, target: i32) -> i32;
        fn usleep(microseconds: u32) -> i32;
        fn atexit(callback: extern "C" fn()) -> i32;
        fn _exit(status: i32) -> !;
        fn malloc(bytes: usize) -> *mut std::ffi::c_void;
        fn free(pointer: *mut std::ffi::c_void);
    }

    extern "C" fn unexpected_cleanup() {
        // Immediate watchdog termination must not run C++ or C exit handlers.
        unsafe { _exit(99) }
    }
}
