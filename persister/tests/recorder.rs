//! The production recorder supervises workers without owning their data locks.
#[cfg(test)]
#[path = "event_stream/source.rs"]
mod terminal_source;

#[cfg(test)]
mod saved_windows;

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    use collector::recording::control::{Control, Health, Role, State};
    use collector::ring::{Place, unlink_generation};

    /// `Control::read` refuses a publication caught between its two sequence stores, and these
    /// tests read beside live workers, whose publication the scheduler can pause there. The
    /// recorder takes that refusal to mean the health is not known yet, and so do these tests. A
    /// writer that never finishes its publication still fails at the bound.
    trait SettledHealth {
        fn settled(&self, role: Role) -> Health;
    }

    impl SettledHealth for Control {
        fn settled(&self, role: Role) -> Health {
            for _attempt in 0..3000 {
                match self.read(role) {
                    Ok(health) => return health,
                    Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock),
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("a health publication stayed interrupted");
        }
    }

    struct Recording {
        root: PathBuf,
        place: Place,
        child: Option<Child>,
        ring: String,
        seconds: u64,
        memory: u64,
        sync_fault: Option<PathBuf>,
    }

    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
        fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    }

    #[test]
    fn closed_tails_are_canonical_before_the_next_acquisition_registers() {
        // Goal: missed live collector observations cannot evict recoverable registered tails.
        // Method: hold commit ownership over two closed sources, then release the real recorder.
        use collector::recording::Registry;
        let mut recording = Recording::new("closed-tails", 2);
        Control::create(&recording.root).unwrap();
        let first = recording.fixture_closed();
        let second = recording.fixture_closed();
        let before = Registry::read(&recording.root).unwrap();
        assert_eq!(before.runs.len(), 2);
        let held = persistence::Store::open(&recording.root).unwrap();
        recording.launch(PathBuf::from(env!("CARGO_BIN_EXE_persister")).with_file_name("recorder"));
        let control = recording.wait_for(|control| {
            let health = control.settled(Role::Controller);
            health.heartbeat_ns > 0
        });
        let began = control.settled(Role::Controller).heartbeat_ns;
        recording.wait_for(|control| {
            control.settled(Role::Controller).heartbeat_ns >= began + 2_000_000_000
        });
        let blocked = Registry::read(&recording.root).unwrap();
        let unchanged = blocked
            .runs
            .iter()
            .map(|run| run.identity)
            .collect::<Vec<_>>()
            == before
                .runs
                .iter()
                .map(|run| run.identity)
                .collect::<Vec<_>>();
        drop(held);
        assert!(
            unchanged,
            "replacement registered while prior tails had no commit owner"
        );
        let root = recording.root.clone();
        recording.wait_for(|_control| {
            Registry::read(&root).unwrap().runs.last().unwrap().identity != second
        });
        let after = Registry::read(&root).unwrap();
        assert_ne!(after.runs.last().unwrap().identity, second);
        for old in &before.runs {
            assert!(Registry::completed(&root, &old.identity, &old.ring_name).unwrap());
        }
        recording.wait_for_exit();
        recording.assert_saved_run(first, 1, 1);
        recording.assert_saved_run(second, 2, 2);
        eprintln!("closed tails canonical before new acquisition: first=1..2 second=2..3 loss=0");
    }

    #[test]
    fn a_native_managed_worker_reports_its_original_registration_refusal() {
        // Goal: worker startup preserves the ownership cause through the diagnostic boundary.
        // Method: hold the recording lock and launch its actual authorized collector directly.
        use collector::recording::{identity_text, private::FileLock};
        let mut recording = Recording::new("worker-refusal", 2);
        let control = Control::create(&recording.root).unwrap();
        let lock = FileLock::try_lock(&recording.root.join("collector.lock")).unwrap();
        let expected = FileLock::try_lock(&recording.root.join("collector.lock"))
            .err()
            .expect("the held worker lock must refuse another owner");
        assert_eq!(expected.kind(), std::io::ErrorKind::WouldBlock);
        let diagnostics = recording.beside_root().join("diagnostics");
        recording.child = Some(
            Command::new(
                PathBuf::from(env!("CARGO_BIN_EXE_persister")).with_file_name("collector"),
            )
            .arg("--recording")
            .arg(&recording.root)
            .arg("--ring")
            .arg(&recording.ring)
            .arg("--ring-directory")
            .arg(recording.ring_directory())
            .arg("--recorder-authority")
            .arg(identity_text(control.authority()).to_string())
            .stdout(Stdio::null())
            .stderr(fs::File::create(&diagnostics).unwrap())
            .spawn()
            .unwrap(),
        );
        let status = recording.wait_for_status();
        drop(lock);
        assert_eq!(status.code(), Some(1));
        let output = fs::read_to_string(diagnostics).unwrap();
        assert!(output.contains(&expected.to_string()), "{output}");
        assert!(!output.contains("managed recording registration failed"));
        assert!(!output.contains("collection continues"));
        assert!(!recording.root.join("runs").exists());
        eprintln!("native managed registration refusal: {output}");
    }

    #[test]
    fn a_terminal_only_replacement_drains_despite_old_stopped_health() {
        // Goal: zero-publication event history needs its own canonical receipt before stop.
        // Method: register an event-before-observation replacement and launch the real recorder.
        use collector::recording::{Registry, control::Reporter};
        let mut recording = Recording::new("terminal-stop", 2);
        Control::create(&recording.root).unwrap();
        let mut first = recording.fixture_writer();
        let previous = first.identity().unwrap();
        first.finish();
        drop(first);
        Registry::retire(&recording.root, &previous).unwrap();
        let replacement = recording.fixture_terminal();
        for role in [Role::Collector, Role::Persister] {
            let mut reporter =
                Reporter::new(Control::open_writable(&recording.root).unwrap(), role).unwrap();
            reporter.update(State::Stopped, previous.run, 0).unwrap();
        }
        recording.launch(PathBuf::from(env!("CARGO_BIN_EXE_persister")).with_file_name("recorder"));
        recording.wait_for_exit();
        let budget = std::sync::Arc::new(persistence::resources::ByteBudget::new(1 << 28));
        let catalog =
            persistence::canonical::catalog::Catalog::open(&recording.root, &budget).unwrap();
        let page = catalog
            .event_objects_page(None, 2, &mut persistence::canonical::ReadWork::default())
            .unwrap();
        assert_eq!(page.objects.len(), 1);
        assert_eq!(page.objects[0].recovery.run, replacement);
        assert_eq!(page.objects[0].recovery.rows, 1);
        assert_eq!(
            page.objects[0].recovery.losses,
            persistence::Losses::default()
        );
        let events =
            persistence::event_recovery::read_page(&recording.root, &replacement, 1, 1).unwrap();
        assert_eq!(events.coverage, 1..2);
        assert_eq!(
            events.rows.column("event").unwrap().u64().unwrap().get(0),
            Some(1)
        );
        assert_eq!(events.rows.column("publication").unwrap().null_count(), 1);
        assert_eq!(events.next, None);
        let registry = Registry::read(&recording.root).unwrap();
        assert!(
            Registry::completed(&recording.root, &replacement, &registry.runs[1].ring_name)
                .unwrap()
        );
        assert!(crate::saved_windows::saved_manifests(&recording.root, &replacement).is_empty());
        eprintln!(
            "native terminal replacement exact_events=1..2 publications=0 loss=0 receipt=true"
        );
    }

    #[test]
    fn an_endless_recorder_records_again_over_a_run_that_ended_by_itself() {
        // Goal: a recorder with no end of its own starts acquisition when the last collector left
        // a stopped record that no stop request explains, as one outliving its controller does.
        // Method: leave that record, launch a recorder without --seconds, and see readings advance.
        use collector::recording::control::Reporter;
        let mut recording = Recording::new("ended-by-itself", 30);
        Control::create(&recording.root).unwrap();
        let mut reporter = Reporter::new(
            Control::open_writable(&recording.root).unwrap(),
            Role::Collector,
        )
        .unwrap();
        reporter
            .update(State::Stopped, collector::ring::Identity([1, 2]), 0)
            .unwrap();
        recording.child = Some(
            Command::new(Recording::recorder_executable())
                .arg("--recording")
                .arg(&recording.root)
                .args(["--ring", &recording.ring])
                .arg("--ring-directory")
                .arg(recording.ring_directory())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );

        let control = recording.wait_for(|control| {
            let collector = control.settled(Role::Collector);
            collector.state == State::Running && collector.publication >= 2
        });

        assert!(!control.stopping());
        Control::open_writable(&recording.root)
            .unwrap()
            .request_stop()
            .unwrap();
        recording.wait_for_exit();
    }

    #[test]
    fn a_recording_moved_away_ends_its_recorder_its_workers_and_its_ring() {
        // Goal: a recording deleted or moved to the Trash while it records leaves no process
        // running and no ring in shared memory, since nothing can reach or save them again.
        // Method: move the live recording's directory away, as the Trash does, until the
        // recorder exits, and see each worker gone and the ring unlinked.
        let mut recording = Recording::new("moved-away", 120);
        let diagnostics = recording.beside_root().join("diagnostics");
        recording.launch_with(
            Recording::recorder_executable(),
            Stdio::null(),
            Stdio::from(fs::File::create_new(&diagnostics).unwrap()),
        );
        let control = recording.wait_for(|control| {
            control.settled(Role::Collector).state == State::Running
                && control.settled(Role::Persister).alive().unwrap()
        });
        let ring = recording.last_ring();

        let ended = recording.moved_away_until(|recording| {
            recording
                .child
                .as_mut()
                .unwrap()
                .try_wait()
                .unwrap()
                .is_some()
        });

        assert!(ended, "the recorder outlived its recording");
        assert!(!recording.wait_for_status().success());
        assert!(!control.settled(Role::Collector).alive().unwrap());
        assert!(!control.settled(Role::Persister).alive().unwrap());
        assert_eq!(
            unlink_generation(&ring).unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
        assert!(
            fs::read_to_string(&diagnostics)
                .unwrap()
                .contains("was removed or moved while it recorded")
        );
    }

    #[test]
    fn a_collector_with_no_recorder_ends_and_unlinks_its_ring_when_its_recording_moves_away() {
        // Goal: a collector whose recorder died, which no stop request can reach once its
        // recording is gone, ends by itself rather than collecting for ever into a ring no
        // persister can save.
        // Method: kill the recorder, move the recording away until the workers have exited.
        let mut recording = Recording::start("orphan-moved-away", 120);
        let control = recording.wait_for(|control| {
            control.settled(Role::Collector).state == State::Running
                && control.settled(Role::Persister).alive().unwrap()
        });
        let ring = recording.last_ring();
        let mut dead = recording.child.take().unwrap();
        dead.kill().unwrap();
        dead.wait().unwrap();

        let ended = recording.moved_away_until(|_| {
            !control.settled(Role::Collector).alive().unwrap()
                && !control.settled(Role::Persister).alive().unwrap()
        });

        assert!(ended, "a worker outlived its recording");
        assert_eq!(
            unlink_generation(&ring).unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
    }

    #[test]
    fn replaces_a_failed_persister_without_replacing_acquisition() {
        // Goal: a worker death cannot permanently stop saving a healthy collector's tail.
        // Method: kill the owned persister, observe replacement and drain a finite real run.
        let mut recording = Recording::start("replace", 8);
        let before = recording.wait_for(|control| {
            control.settled(Role::Collector).state == State::Running
                && control.settled(Role::Persister).alive().unwrap()
        });
        let collector = before.settled(Role::Collector);
        let persister = before.settled(Role::Persister);

        assert_eq!(0, unsafe { kill(persister.pid, 9) });
        let after = recording.wait_for(|control| {
            let current = control.settled(Role::Persister);
            current.alive().unwrap() && current.creation != persister.creation
        });

        assert_eq!(collector.creation, after.settled(Role::Collector).creation);
        recording.wait_for_exit();
        recording.assert_saved_publications(after.settled(Role::Collector).publication);
        assert_eq!(State::Stopped, after.settled(Role::Controller).state);
        assert!(after.settled(Role::Persister).publication > 0);
    }

    #[test]
    fn a_recorder_records_again_after_a_reboot_took_the_last_runs_source() {
        // Goal: a reboot removes the ring of the run that was recording, and nothing can bring it
        // back, so the next launch goes on to record rather than wait for that source for good.
        // Method: kill the cohort as a power loss would, unlink the ring, relaunch, and see a new
        // collector's readings advance.
        let mut recording = Recording::start("lost-source", 30);
        let before = recording.wait_for(|control| {
            control.settled(Role::Collector).state == State::Running
                && control.settled(Role::Persister).alive().unwrap()
        });
        let collector = before.settled(Role::Collector);
        recording.power_loss(&before);

        recording.launch(Recording::recorder_executable());

        let after = recording.wait_for(|control| {
            let current = control.settled(Role::Collector);
            current.creation != collector.creation
                && current.state == State::Running
                && current.publication >= 2
        });
        assert_eq!(before.authority(), after.authority());
        Control::open_writable(&recording.root)
            .unwrap()
            .request_stop()
            .unwrap();
        recording.wait_for_exit();
        let registry = collector::recording::Registry::read(&recording.root).unwrap();
        let saved = crate::saved_windows::saved_manifests(
            &recording.root,
            &registry.runs.last().unwrap().identity,
        );
        assert!(saved[0].losses.unknown);
    }

    #[test]
    fn a_stop_completes_after_a_reboot_took_the_last_runs_source() {
        // Goal: a stop ends the recorder even though the last run's source can never supply its
        // tail, since no persister could ever retire that run.
        // Method: leave a lost source, stop before the replacement's first instruction, release it.
        let mut recording = Recording::start("stop-lost-source", 30);
        let before = recording.wait_for(|control| {
            control.settled(Role::Collector).state == State::Running
                && control.settled(Role::Persister).alive().unwrap()
        });
        recording.power_loss(&before);
        recording.launch_held();

        recording.stop_from_another_terminal();
        recording.release_held();

        recording.wait_for_exit();
    }

    #[test]
    fn controller_death_preserves_workers_and_relaunch_adopts_survivors() {
        // Goal: loss of the controller leaves workers independent; relaunch recovers supervision.
        // Method: kill it, verify advancing acquisition, then kill persistence and relaunch.
        let mut recording = Recording::start("adopt", 30);
        let before = recording.wait_for(|control| {
            control.settled(Role::Collector).state == State::Running
                && control.settled(Role::Persister).alive().unwrap()
        });
        let collector = before.settled(Role::Collector);
        let persister = before.settled(Role::Persister);
        let mut dead = recording.child.take().unwrap();
        dead.kill().unwrap();
        dead.wait().unwrap();
        recording.wait_for(|control| {
            control.settled(Role::Collector).publication >= collector.publication + 2
        });
        assert_eq!(before.settled(Role::Persister).creation, persister.creation);
        assert!(before.settled(Role::Persister).alive().unwrap());
        assert_eq!(0, unsafe { kill(persister.pid, 9) });
        recording.wait_for(|control| !control.settled(Role::Persister).alive().unwrap());
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(before.settled(Role::Persister).creation, persister.creation);
        recording.launch(PathBuf::from(env!("CARGO_BIN_EXE_persister")).with_file_name("recorder"));
        let after = recording.wait_for(|control| {
            let current = control.settled(Role::Persister);
            current.alive().unwrap() && current.creation != persister.creation
        });
        assert_eq!(before.authority(), after.authority());
        assert_eq!(collector.creation, after.settled(Role::Collector).creation);
        Control::open_writable(&recording.root)
            .unwrap()
            .request_stop()
            .unwrap();
        recording.wait_for_exit();
        recording.assert_saved_publications(after.settled(Role::Collector).publication);
    }

    #[test]
    fn a_relaunched_controller_recovers_a_subsequent_adopted_worker_exit() {
        // Goal: native exit status remains observable after adopting a non-child worker.
        // Method: relaunch around two live workers, then kill the adopted persister.
        let mut recording = Recording::start("adopt-exit", 30);
        let control = recording.wait_for(|control| {
            control.settled(Role::Collector).state == State::Running
                && control.settled(Role::Persister).alive().unwrap()
        });
        let acquisition = control.settled(Role::Collector);
        let persistence = control.settled(Role::Persister);
        let original = control.settled(Role::Controller);
        let mut dead = recording.child.take().unwrap();
        dead.kill().unwrap();
        dead.wait().unwrap();
        recording.launch(PathBuf::from(env!("CARGO_BIN_EXE_persister")).with_file_name("recorder"));
        recording.wait_for(|control| {
            let current = control.settled(Role::Controller);
            current.creation != original.creation && current.state == State::Running
        });
        assert_eq!(0, unsafe { kill(persistence.pid, 9) });
        let began = Instant::now();
        recording.wait_for(|control| {
            let current = control.settled(Role::Persister);
            current.creation != persistence.creation && current.alive().unwrap()
        });
        assert!(began.elapsed() < Duration::from_secs(6));
        assert_eq!(
            acquisition.creation,
            control.settled(Role::Collector).creation
        );
        Control::open_writable(&recording.root)
            .unwrap()
            .request_stop()
            .unwrap();
        recording.wait_for_exit();
        recording.assert_saved_publications(control.settled(Role::Collector).publication);
    }

    #[test]
    fn a_competing_controller_cannot_replace_or_stop_the_owner() {
        // Goal: the recorder lock grants a single controller without disturbing a live cohort.
        // Method: launch a second real controller, then verify native worker identities.
        let mut recording = Recording::start("contend", 8);
        let control = recording.wait_for(|control| {
            control.settled(Role::Collector).state == State::Running
                && control.settled(Role::Persister).alive().unwrap()
        });
        let collector = control.settled(Role::Collector);
        let persister = control.settled(Role::Persister);
        let result =
            Command::new(PathBuf::from(env!("CARGO_BIN_EXE_persister")).with_file_name("recorder"))
                .arg("--recording")
                .arg(&recording.root)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap();
        assert!(!result.success());
        assert_eq!(
            collector.creation,
            control.settled(Role::Collector).creation
        );
        assert_eq!(
            persister.creation,
            control.settled(Role::Persister).creation
        );
        assert!(control.settled(Role::Collector).alive().unwrap());
        assert!(control.settled(Role::Persister).alive().unwrap());
        recording.wait_for_exit();
        recording.assert_saved_publications(control.settled(Role::Collector).publication);
    }

    #[test]
    fn a_failed_launch_backs_off_and_recovers_after_the_executable_returns() {
        // Goal: a missing sibling cannot permanently disable saving or replace acquisition.
        // Method: withhold only this fixture's persister executable, then restore it.
        let mut recording = Recording::new("launch", 30);
        let binaries = recording.beside_root().join("bin");
        fs::DirBuilder::new().mode(0o700).create(&binaries).unwrap();
        let built = PathBuf::from(env!("CARGO_BIN_EXE_persister"));
        fs::copy(built.with_file_name("recorder"), binaries.join("recorder")).unwrap();
        symlink(
            built.with_file_name("collector"),
            binaries.join("collector"),
        )
        .unwrap();
        recording.launch(binaries.join("recorder"));
        let control = recording.wait_for(|control| control.settled(Role::Controller).retries >= 3);
        let delayed = control.settled(Role::Controller);
        assert_eq!(
            delayed.failure,
            collector::recording::control::Failure::Launch
        );
        assert_eq!(delayed.state, State::Retrying);
        assert!(delayed.next_attempt_ns > delayed.heartbeat_ns);
        assert!(delayed.next_attempt_ns - delayed.heartbeat_ns <= 5_000_000_000);
        let acquisition = control.settled(Role::Collector);
        std::thread::sleep(Duration::from_millis(2100));
        let refreshed = control.settled(Role::Controller);
        assert!(refreshed.heartbeat_ns > delayed.heartbeat_ns + 1_000_000_000);
        assert_eq!(refreshed.next_attempt_ns, delayed.next_attempt_ns);
        let cleared = Instant::now();
        symlink(&built, binaries.join("persister")).unwrap();
        recording.wait_for(|control| control.settled(Role::Persister).alive().unwrap());
        assert!(cleared.elapsed() < Duration::from_secs(6));
        assert_eq!(
            acquisition.creation,
            control.settled(Role::Collector).creation
        );
        Control::open_writable(&recording.root)
            .unwrap()
            .request_stop()
            .unwrap();
        recording.wait_for_exit();
        recording.assert_saved_publications(control.settled(Role::Collector).publication);
    }

    #[test]
    fn a_transient_write_failure_recovers_the_tail_after_permissions_return() {
        // Goal: a real storage refusal leaves structured retry state and recovers exact tail.
        // Method: make the isolated data destination read-only until the first commit fails.
        let mut recording = Recording::start("write", 6);
        let control =
            recording.wait_for(|control| control.settled(Role::Persister).alive().unwrap());
        let data = recording.root.join("data");
        fs::set_permissions(&data, fs::Permissions::from_mode(0o500)).unwrap();
        let delayed = recording.wait_for(|control| control.settled(Role::Controller).retries > 0);
        assert_eq!(delayed.settled(Role::Persister).publication, 0);
        assert_ne!(delayed.settled(Role::Persister).state, State::Running);
        let cleared = Instant::now();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
        recording.wait_for_exit();
        assert!(cleared.elapsed() < Duration::from_secs(30));
        recording.assert_saved_publications(control.settled(Role::Collector).publication);
    }

    #[test]
    fn a_native_sync_failure_recovers_without_advancing_durable_health_early() {
        // Goal: native full-sync EIO reaches the commit owner and the controller recovers its tail.
        // Method: interpose only this isolated persister's Parquet sync while an owned flag exists.
        if let Some(path) = std::env::var_os("FLIGHTDECK_FCNTL_PROBE") {
            verify_fcntl_forwarding(&PathBuf::from(path));
            return;
        }
        let mut recording = Recording::new("sync", 6);
        recording.sync_fault = Some(a_native_sync_failure_library(&recording));
        let diagnostic = recording.beside_root().join("diagnostics");
        recording.launch_with(
            PathBuf::from(env!("CARGO_BIN_EXE_persister")).with_file_name("recorder"),
            Stdio::null(),
            Stdio::from(fs::File::create_new(&diagnostic).unwrap()),
        );
        let control =
            recording.wait_for(|control| control.settled(Role::Persister).alive().unwrap());
        fs::write(recording.beside_root().join("refuse-sync"), b"refuse").unwrap();
        recording.wait_for(|control| control.settled(Role::Controller).retries > 0);
        let path = fs::read_to_string(recording.beside_root().join("sync-observed")).unwrap();
        assert!(PathBuf::from(&path).starts_with(recording.root.canonicalize().unwrap()));
        assert!(path.ends_with(".parquet"));
        assert!(path.contains("/pending/"));
        assert_eq!(control.settled(Role::Persister).publication, 0);
        assert_ne!(control.settled(Role::Persister).state, State::Running);
        let before = Instant::now();
        fs::remove_file(recording.beside_root().join("refuse-sync")).unwrap();
        recording.wait_for_exit();
        assert!(before.elapsed() < Duration::from_secs(30));
        let output = fs::read_to_string(&diagnostic).unwrap();
        assert!(
            output.contains("Input/output error (os error 5)"),
            "{output}"
        );
        eprintln!(
            "native_sync_eio path={path} recovery_ns={} diagnostics={output}",
            before.elapsed().as_nanos()
        );
        recording.assert_saved_publications(control.settled(Role::Collector).publication);
    }

    /// Builds the library that refuses the persister's sync, and shows it forwards every other
    /// `fcntl` as it found it.
    fn a_native_sync_failure_library(recording: &Recording) -> PathBuf {
        let library = recording.beside_root().join("sync-fault.dylib");
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let built = Command::new(rustc)
            .args(["--edition=2024", "--crate-type=cdylib"])
            .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/faults/sync.rs"))
            .arg("-o")
            .arg(&library)
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        for injected in [false, true] {
            let mut probe =
                fcntl_probe_command(&recording.beside_root().join("forwarding"), "owner");
            if injected {
                probe.env("DYLD_INSERT_LIBRARIES", &library);
            }
            let output = probe.output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            eprintln!(
                "fcntl_forwarding injected={injected} F_GETPATH=pass F_SETFD=pass \
                 F_SETLK=pass F_GETLK=pass"
            );
        }
        library
    }

    #[repr(C)]
    struct FileRegion {
        start: i64,
        length: i64,
        pid: i32,
        kind: i16,
        whence: i16,
    }

    fn fcntl_probe_command(path: &std::path::Path, mode: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "tests::a_native_sync_failure_recovers_without_advancing_durable_health_early",
                "--nocapture",
            ])
            .env("FLIGHTDECK_FCNTL_PROBE", path)
            .env("FLIGHTDECK_FCNTL_MODE", mode);
        command
    }

    fn verify_fcntl_forwarding(path: &std::path::Path) {
        use std::os::fd::AsRawFd;
        unsafe extern "C" {
            fn fcntl(descriptor: i32, command: i32, ...) -> i32;
        }
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .unwrap();
        let descriptor = file.as_raw_fd();
        let mut bytes = [0_u8; 1024];
        assert_eq!(unsafe { fcntl(descriptor, 50, bytes.as_mut_ptr()) }, 0);
        let resolved = std::ffi::CStr::from_bytes_until_nul(&bytes)
            .unwrap()
            .to_str()
            .unwrap();
        assert_eq!(PathBuf::from(resolved), path.canonicalize().unwrap());
        assert_eq!(unsafe { fcntl(descriptor, 2, 1) }, 0);
        assert_eq!(unsafe { fcntl(descriptor, 1) } & 1, 1);
        let mut region = FileRegion {
            start: 0,
            length: 1,
            pid: 0,
            kind: 3,
            whence: 0,
        };
        let mode = std::env::var("FLIGHTDECK_FCNTL_MODE").unwrap();
        if mode == "contended" {
            assert_eq!(unsafe { fcntl(descriptor, 8, &raw const region) }, -1);
            assert!(matches!(
                std::io::Error::last_os_error().raw_os_error(),
                Some(13 | 35)
            ));
            assert_eq!(unsafe { fcntl(descriptor, 7, &raw mut region) }, 0);
            assert_eq!(region.kind, 3);
            assert!(region.pid > 0);
            return;
        }
        assert_eq!(unsafe { fcntl(descriptor, 8, &raw const region) }, 0);
        if mode == "owner" {
            let child = fcntl_probe_command(path, "contended").output().unwrap();
            assert!(
                child.status.success(),
                "{}",
                String::from_utf8_lossy(&child.stderr)
            );
        }
        region.kind = 2;
        assert_eq!(unsafe { fcntl(descriptor, 8, &raw const region) }, 0);
        if mode == "owner" {
            let child = fcntl_probe_command(path, "free").output().unwrap();
            assert!(
                child.status.success(),
                "{}",
                String::from_utf8_lossy(&child.stderr)
            );
        }
    }

    #[test]
    fn resource_pressure_has_bounded_retry_cadence_and_preserves_acquisition() {
        // Goal: a watchdog refusal cannot become a rapid restart loop or stop acquisition.
        // Method: force the isolated encoder below its startup footprint and observe retries.
        let mut recording = Recording::new("pressure", 45);
        recording.memory = 1;
        recording.launch(PathBuf::from(env!("CARGO_BIN_EXE_persister")).with_file_name("recorder"));
        let control = recording.wait_for(|control| control.settled(Role::Controller).retries > 0);
        let acquisition = control.settled(Role::Collector);
        let began = Instant::now();
        let initial = control.settled(Role::Controller).retries;
        recording.wait_for(|control| control.settled(Role::Controller).retries >= initial + 3);
        let health = control.settled(Role::Controller);
        assert_eq!(
            health.failure,
            collector::recording::control::Failure::Resource
        );
        assert!(began.elapsed() >= Duration::from_secs(7));
        assert!(
            (4_900_000_000..=5_000_000_000)
                .contains(&(health.next_attempt_ns - health.heartbeat_ns))
        );
        assert_eq!(
            acquisition.creation,
            control.settled(Role::Collector).creation
        );
        assert!(control.settled(Role::Collector).publication > acquisition.publication + 5);
        eprintln!(
            "resource_backoff retries={} elapsed_ns={} next_delay_ns={}",
            health.retries,
            began.elapsed().as_nanos(),
            health.next_attempt_ns - health.heartbeat_ns
        );
        // Restore the fixture's explicit configuration through a controller relaunch so it
        // can drain and prove bounded cleanup; this is not an automatic pressure-clear claim.
        recording.relaunch_controller_with_room();
        recording.wait_for(|control| control.settled(Role::Persister).alive().unwrap());
        Control::open_writable(&recording.root)
            .unwrap()
            .request_stop()
            .unwrap();
        recording.wait_for_exit();
        recording.assert_saved_publications(control.settled(Role::Collector).publication);
    }

    #[test]
    fn a_stop_during_a_controller_relaunch_stops_the_replacement() {
        // Goal: a stop that lands while a relaunch is on its way to the control file is served.
        // Method: kill the controller, start the real replacement held by SIGSTOP before its first
        // instruction, stop, wait for the old workers to exit on that stop, then release it.
        let mut recording = Recording::start("stop-relaunch", 120);
        let control = recording.wait_for(|control| {
            control.settled(Role::Collector).state == State::Running
                && control.settled(Role::Persister).alive().unwrap()
        });
        let mut controller = recording.child.take().unwrap();
        controller.kill().unwrap();
        controller.wait().unwrap();
        recording.launch_held();

        recording.stop_from_another_terminal();
        recording.wait_for_old_workers();
        let newest = control.settled(Role::Collector).publication;
        recording.release_held();
        recording.wait_for_exit();

        recording.assert_saved_publications(newest);
    }

    #[test]
    fn stopping_a_replacement_before_its_first_timed_tick_drains_both_exact_tails() {
        // Goal: stopping before the replacement persister launches cannot skip the new tail.
        // Method: kill acquisition, stop at replacement registration, and query both exact runs.
        let mut recording = Recording::start("collector-exit", 30);
        let control = recording.wait_for(|control| {
            control.settled(Role::Collector).state == State::Running
                && control.settled(Role::Persister).alive().unwrap()
        });
        let first = control.settled(Role::Collector);
        let reader = collector::ring::RingReader::open(&recording.place.lock_path).unwrap();
        assert_eq!(0, unsafe { kill(first.pid, 9) });
        let root = recording.root.clone();
        recording.wait_for(|control| {
            collector::recording::Registry::read(&root)
                .unwrap()
                .runs
                .len()
                == 2
                && control.settled(Role::Persister).state == State::Stopped
        });
        let replacement = control.settled(Role::Collector);
        eprintln!("stop at replacement registration before timed tick: {replacement:?}");
        let first_newest = reader.publication_newest().unwrap();
        let registry = collector::recording::Registry::read(&recording.root).unwrap();
        assert_eq!(registry.runs.len(), 2);
        let replacement_source =
            collector::ring::RingReader::open_generation(&registry.runs[1].ring_name).unwrap();
        let replacement_first = replacement_source.publication_first();
        let replacement_newest = replacement_source.publication_newest().unwrap();
        assert!(replacement_newest <= replacement_first);
        eprintln!(
            "replacement before timed tick first={replacement_first} newest={replacement_newest}"
        );
        assert_ne!(registry.runs[0].identity.run, registry.runs[1].identity.run);
        assert!(
            collector::recording::Registry::completed(
                &recording.root,
                &registry.runs[0].identity,
                &registry.runs[0].ring_name
            )
            .unwrap()
        );
        Control::open_writable(&recording.root)
            .unwrap()
            .request_stop()
            .unwrap();
        recording.wait_for_exit();
        recording.assert_saved_run(registry.runs[0].identity, 1, first_newest);
        recording.assert_saved_run(
            registry.runs[1].identity,
            replacement_first,
            control.settled(Role::Collector).publication,
        );
    }

    #[test]
    fn an_invariant_abort_stops_restarts_and_still_allows_the_healthy_persister_to_drain() {
        // Goal: an invariant-class acquisition exit remains visible instead of looping.
        // Method: abort only this owned collector, observe terminal control and exact old tail.
        let mut recording = Recording::start("invariant", 30);
        let control = recording.wait_for(|control| {
            control.settled(Role::Collector).state == State::Running
                && control.settled(Role::Persister).alive().unwrap()
        });
        let acquisition = control.settled(Role::Collector);
        let reader = collector::ring::RingReader::open(&recording.place.lock_path).unwrap();
        assert_eq!(0, unsafe { kill(acquisition.pid, 6) });
        let mut controller = recording.child.take().unwrap();
        let mut exited = false;
        for _attempt in 0..1000 {
            if let Some(status) = controller.try_wait().unwrap() {
                assert!(!status.success());
                exited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if !exited {
            controller.kill().unwrap();
            controller.wait().unwrap();
        }
        assert!(
            exited,
            "controller did not classify invariant exit within ten steps"
        );
        recording.wait_for(|control| control.settled(Role::Persister).state == State::Stopped);
        let terminal = control.settled(Role::Controller);
        assert_eq!(terminal.state, State::Failed);
        assert_eq!(
            terminal.failure,
            collector::recording::control::Failure::Invariant
        );
        assert_eq!(
            control.settled(Role::Collector).creation,
            acquisition.creation
        );
        assert_eq!(
            collector::recording::Registry::read(&recording.root)
                .unwrap()
                .runs
                .len(),
            1
        );
        recording.assert_saved_publications(reader.publication_newest().unwrap());
    }

    #[test]
    fn blocked_diagnostics_do_not_block_drain_or_controller_lock_release() {
        // Goal: health and owned-worker progress survive a completely blocked diagnostic sink.
        // Method: prefill a bounded Unix stream, keep its reader open and never consume it.
        use std::io::Write;
        use std::os::fd::OwnedFd;
        use std::os::unix::net::UnixStream;
        let mut recording = Recording::new("blocked", 6);
        let (_reader, mut sink) = UnixStream::pair().unwrap();
        sink.set_nonblocking(true).unwrap();
        let mut full = false;
        for _attempt in 0..16384 {
            match sink.write(&[b'x'; 4096]) {
                Ok(count) => assert!(count > 0),
                Err(error) => {
                    assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
                    full = true;
                    break;
                }
            }
        }
        assert!(full);
        sink.set_nonblocking(false).unwrap();
        recording.launch_with(
            PathBuf::from(env!("CARGO_BIN_EXE_persister")).with_file_name("recorder"),
            Stdio::from(OwnedFd::from(sink.try_clone().unwrap())),
            Stdio::from(OwnedFd::from(sink)),
        );
        let control =
            recording.wait_for(|control| control.settled(Role::Collector).state == State::Running);
        recording.wait_for_exit();
        assert_eq!(control.settled(Role::Controller).state, State::Stopped);
        recording.assert_saved_publications(control.settled(Role::Collector).publication);
        assert!(
            !collector::recording::private::FileLock::held(&recording.root.join("recorder.lock"))
                .unwrap()
        );
    }

    #[test]
    #[ignore = "opt-in native full awake-minute resource observation"]
    fn reports_all_recording_roles_over_an_ordinary_awake_minute() {
        // Goal: an ordinary recording accounts for controller and both worker roles.
        // Method: observe the release controller's actual full awake minute and final drain.
        resource_minute(false);
    }

    #[test]
    #[ignore = "opt-in native full awake-minute watchdog resource observation"]
    fn reports_all_restarted_workers_over_a_pressure_awake_minute() {
        // Goal: persistent watchdog exits remain included in the recording CPU interval.
        // Method: refuse only this fixture's memory admission for a complete awake minute.
        resource_minute(true);
    }

    fn resource_minute(pressure: bool) {
        let name = if pressure {
            "cost-pressure"
        } else {
            "cost-ordinary"
        };
        let mut recording = Recording::new(name, 70);
        if pressure {
            recording.memory = 1;
        }
        let output = recording.beside_root().join("resources");
        recording.launch_with(
            PathBuf::from(env!("CARGO_BIN_EXE_persister")).with_file_name("recorder"),
            Stdio::from(fs::File::create_new(&output).unwrap()),
            Stdio::from(fs::File::create_new(recording.beside_root().join("diagnostics")).unwrap()),
        );
        let control =
            recording.wait_for(|control| control.settled(Role::Collector).state == State::Running);
        eprintln!(
            "resource_start pressure={pressure} root={} controller={:?} collector={:?} \
             persister={:?}",
            recording.root.display(),
            control.settled(Role::Controller),
            control.settled(Role::Collector),
            control.settled(Role::Persister)
        );
        let report = resource_minute_wait(&output);
        eprintln!("resource_report pressure={pressure}\n{report}");
        eprintln!(
            "resource_end controller={:?}",
            control.settled(Role::Controller)
        );
        if pressure {
            recording.relaunch_controller_with_room();
        }
        Control::open_writable(&recording.root)
            .unwrap()
            .request_stop()
            .unwrap();
        recording.wait_for_exit();
        let newest = control.settled(Role::Collector).publication;
        assert_eq!(control.settled(Role::Persister).publication, newest);
        let registry = collector::recording::Registry::read(&recording.root).unwrap();
        assert_eq!(registry.runs.len(), 1);
        let run = registry.runs[0].identity;
        let final_window =
            crate::saved_windows::saved_manifests(&recording.root, &run).swap_remove(0);
        assert_eq!(final_window.publication_end, newest + 1);
        assert_eq!(final_window.losses, persistence::Losses::default());
        eprintln!(
            "resource_drained publications_end={} canonical_window={}",
            newest + 1,
            final_window.identity.window
        );
    }

    fn resource_minute_wait(output: &std::path::Path) -> String {
        for _attempt in 0..800 {
            let report = fs::read_to_string(output).unwrap();
            if let Some(minute) = report
                .lines()
                .find(|line| line.starts_with("recording minute "))
            {
                assert!(minute.contains("clock=awake_ns "));
                assert!(!minute.contains("unavailable"));
                let elapsed = minute
                    .split_ascii_whitespace()
                    .find_map(|word| word.strip_prefix("elapsed_ns="))
                    .unwrap()
                    .parse::<u64>()
                    .unwrap();
                assert!(elapsed >= 60_000_000_000);
                assert!(report.contains("recorder_footprint_bytes="));
                assert!(report.contains("acquisition_footprint_bytes="));
                return report;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("no full awake resource interval within eighty seconds");
    }

    impl Recording {
        fn fixture_writer(&self) -> collector::ring::Writer {
            let shape = collector::ring::Shape {
                slot_count: 2,
                cpu_capacity: 1,
                interface_capacity: 1,
                core_capacity: 1,
                state_capacity: 1,
                fan_capacity: 1,
                process_capacity: 1,
                coalition_capacity: 1,
                event_capacity: 2,
            };
            let (writer, registered) =
                collector::recording::Registration::start(&self.root, &self.place, shape, 1)
                    .unwrap()
                    .into_parts();
            registered.unwrap();
            writer
        }

        fn fixture_closed(&self) -> collector::ring::RunIdentity {
            let mut writer = self.fixture_writer();
            // These clocks count from this Mac's boot, which can lie past a shorter period.
            persistence::retention::Period::from_seconds(10 * 365 * 86_400)
                .unwrap()
                .write(&collector::recording::private::PrivateDirectory::open(&self.root).unwrap())
                .unwrap();
            let identity = writer.identity().unwrap();
            let memory = collector::machine::Memory::default();
            let readings = collector::ring::Readings {
                run_tick: 0,
                cpus: &[],
                memory: &memory,
                interfaces: &[],
                ioreport: None,
                smc: None,
                processes: &[],
                processes_refused: 0,
                processes_gone: 0,
                coalitions: &[],
                events: &[collector::tracker::Event::Exec { pid: 41 }],
                dropped: collector::ring::Dropped::default(),
            };
            writer.publish_observed(
                &readings,
                &collector::ring::ObservationTimes {
                    wall_ns: 1_000_000_000,
                    continuous_ns: 1,
                    awake_ns: 1,
                },
            );
            writer.finish();
            drop(writer);
            identity
        }

        fn fixture_terminal(&self) -> collector::ring::RunIdentity {
            let identity = self.fixture_closed();
            let mut registry = collector::recording::Registry::read(&self.root).unwrap();
            let source = registry.runs.last().unwrap().ring_name.clone();
            let target = format!("{}.99", source.rsplit_once('.').unwrap().0);
            super::terminal_source::withhold(&source, &target, 1);
            assert_eq!(registry.runs.len(), 2);
            registry.runs[1].ring_name.clone_from(&target);
            registry.runs[1].collector_pid = 0;
            registry.write(&self.root).unwrap();
            unlink_generation(&source).unwrap();
            identity
        }
        /// A private directory beside the recording, since a recording's root admits no name a
        /// writer does not put there.
        /// The directory of the ring's lock file, beside the recording, so the test leaves none
        /// in the user's Application Support.
        fn ring_directory(&self) -> &std::path::Path {
            self.place.lock_path.parent().unwrap()
        }

        fn beside_root(&self) -> PathBuf {
            let beside = self.root.with_extension("beside");
            match fs::DirBuilder::new().mode(0o700).create(&beside) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("{error}"),
            }

            beside
        }

        /// The ring of the newest run the recording registered.
        fn last_ring(&self) -> String {
            let registry = collector::recording::Registry::read(&self.root).unwrap();
            registry.runs.last().unwrap().ring_name.clone()
        }

        /// Moves the recording's directory away, as the Trash does, until `ended` holds or 30
        /// seconds pass, then moves it back so the fixture removes it, and says whether `ended`
        /// held.
        fn moved_away_until(&mut self, mut ended: impl FnMut(&mut Self) -> bool) -> bool {
            let moved = self.root.with_extension("moved");
            fs::rename(&self.root, &moved).unwrap();
            let start = Instant::now();
            let mut held = false;
            while !held && start.elapsed() < Duration::from_secs(30) {
                std::thread::sleep(Duration::from_millis(10));
                held = ended(self);
            }
            fs::rename(&moved, &self.root).unwrap();

            held
        }

        /// Ends the cohort at once and removes the last run's ring, which is what a power loss
        /// or a reboot leaves, since macOS keeps shared memory only until it restarts.
        fn power_loss(&mut self, control: &Control) {
            let mut controller = self.child.take().unwrap();
            controller.kill().unwrap();
            controller.wait().unwrap();
            assert_eq!(0, unsafe { kill(control.settled(Role::Collector).pid, 9) });
            assert_eq!(0, unsafe { kill(control.settled(Role::Persister).pid, 9) });
            self.wait_for_old_workers();
            let registry = collector::recording::Registry::read(&self.root).unwrap();
            unlink_generation(&registry.runs.last().unwrap().ring_name).unwrap();
        }

        fn start(name: &str, seconds: u64) -> Self {
            let mut recording = Self::new(name, seconds);
            recording
                .launch(PathBuf::from(env!("CARGO_BIN_EXE_persister")).with_file_name("recorder"));
            recording
        }

        fn new(name: &str, seconds: u64) -> Self {
            let root =
                scratch::directory().join(format!("fd-recorder-{}-{name}", std::process::id()));
            assert!(!root.exists());
            fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
            let ring = format!("fd-recorder-{}-{name}", std::process::id());
            let place = Place::in_directory(&root.with_extension("ring"), &ring).unwrap();
            Self {
                root,
                place,
                child: None,
                ring,
                seconds,
                memory: 256 * 1024 * 1024,
                sync_fault: None,
            }
        }

        fn launch(&mut self, executable: PathBuf) {
            self.launch_with(executable, Stdio::null(), Stdio::null());
        }

        fn recorder_executable() -> PathBuf {
            PathBuf::from(env!("CARGO_BIN_EXE_persister")).with_file_name("recorder")
        }

        fn recorder_arguments(&self) -> [String; 10] {
            [
                "--recording".into(),
                self.root.to_str().unwrap().into(),
                "--ring".into(),
                self.ring.clone(),
                "--ring-directory".into(),
                self.ring_directory().to_str().unwrap().into(),
                "--seconds".into(),
                self.seconds.to_string(),
                "--memory-bytes".into(),
                self.memory.to_string(),
            ]
        }

        /// Starts the recorder stopped before its first instruction, so its process start is
        /// fixed while the test decides what happens before it runs.
        fn launch_held(&mut self) {
            const WNOHANG: i32 = 1;
            const WUNTRACED: i32 = 2;
            const STOPPED_STATUS: i32 = 0x7f;
            assert!(self.child.is_none());
            let child = Command::new("/bin/sh")
                .args(["-c", r#"kill -STOP $$; exec "$0" "$@""#])
                .arg(Self::recorder_executable())
                .args(self.recorder_arguments())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let pid = i32::try_from(child.id()).unwrap();
            self.child = Some(child);
            for _attempt in 0..3000 {
                let mut status = 0;
                if unsafe { waitpid(pid, &raw mut status, WNOHANG | WUNTRACED) } == pid {
                    assert_eq!(status & 0xff, STOPPED_STATUS, "the held shell exited");
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("the held recorder never stopped");
        }

        fn release_held(&self) {
            const SIGCONT: i32 = 19;
            let pid = i32::try_from(self.child.as_ref().unwrap().id()).unwrap();
            assert_eq!(0, unsafe { kill(pid, SIGCONT) });
        }

        /// Requests a stop the way a user does, by a second run of the recorder's own command.
        fn stop_from_another_terminal(&self) {
            let status = Command::new(Self::recorder_executable())
                .args(["--recording", self.root.to_str().unwrap(), "--stop", "yes"])
                .status()
                .unwrap();
            assert!(status.success());
        }

        fn wait_for_old_workers(&self) {
            for _attempt in 0..3000 {
                let held = ["collector.lock", "persister.lock"].iter().any(|name| {
                    collector::recording::private::FileLock::held(&self.root.join(name)).unwrap()
                });
                if !held {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("the old workers never exited on the stop");
        }

        fn launch_with(&mut self, executable: PathBuf, stdout: Stdio, stderr: Stdio) {
            assert!(self.child.is_none());
            let mut command = Command::new(executable);
            if let Some(library) = &self.sync_fault {
                command
                    .env("DYLD_INSERT_LIBRARIES", library)
                    .env(
                        "FLIGHTDECK_TEST_REFUSE_SYNC",
                        self.beside_root().join("refuse-sync"),
                    )
                    .env(
                        "FLIGHTDECK_TEST_SYNC_OBSERVED",
                        self.beside_root().join("sync-observed"),
                    );
            }
            let child = command
                .args(self.recorder_arguments())
                .stdout(stdout)
                .stderr(stderr)
                .spawn()
                .unwrap();
            self.child = Some(child);
        }

        /// Returns once the replacement controller holds the control file and reports its health,
        /// so the caller's next step runs against the replacement.
        fn relaunch_controller_with_room(&mut self) {
            let original = Control::open(&self.root)
                .unwrap()
                .settled(Role::Controller)
                .creation;
            let mut controller = self.child.take().unwrap();
            controller.kill().unwrap();
            controller.wait().unwrap();
            self.memory = 256 * 1024 * 1024;
            self.launch(Self::recorder_executable());
            self.wait_for(|control| control.settled(Role::Controller).creation != original);
        }

        fn wait_for(&mut self, predicate: impl Fn(&Control) -> bool) -> Control {
            let start = Instant::now();
            for _attempt in 0..3000 {
                assert!(
                    self.child
                        .as_mut()
                        .is_none_or(|child| child.try_wait().unwrap().is_none()),
                    "recorder exited before readiness"
                );
                if let Ok(control) = Control::open(&self.root) {
                    if predicate(&control) {
                        return control;
                    }
                }
                assert!(start.elapsed() < Duration::from_secs(30));
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("recorder readiness timed out");
        }

        fn assert_saved_publications(&self, newest: u64) {
            let registry = collector::recording::Registry::read(&self.root).unwrap();
            assert_eq!(registry.runs.len(), 1);
            self.assert_saved_run(registry.runs[0].identity, 1, newest);
        }

        fn assert_saved_run(&self, run: collector::ring::RunIdentity, first: u64, newest: u64) {
            let manifest = crate::saved_windows::saved_manifests(&self.root, &run)
                .into_iter()
                .find(|manifest| manifest.identity.window == 0)
                .unwrap();
            assert_eq!(manifest.publication_first, first);
            assert_eq!(manifest.publication_end, newest + 1);
            assert_eq!(manifest.losses.publications, 0);
            assert_eq!(manifest.losses.events, 0);
            eprintln!(
                "exact_saved root={} run={run:?} publications={}..{} events={}..{} losses={:?}",
                self.root.display(),
                manifest.publication_first,
                manifest.publication_end,
                manifest.events_first,
                manifest.events_end,
                manifest.losses
            );
            let data = self
                .root
                .join(&manifest.data_directory)
                .join("ticks.parquet");
            let engine = persistence::engine::Engine::new();
            engine
                .register_lazy(
                    "ticks",
                    persistence::engine::scan(&data, persistence::engine::FileCRC::unsealed())
                        .unwrap(),
                )
                .unwrap();
            let rows = engine
                .query("SELECT publication FROM ticks ORDER BY publication")
                .unwrap();
            let actual: Vec<_> = rows
                .column("publication")
                .unwrap()
                .u64()
                .unwrap()
                .into_no_null_iter()
                .collect();
            assert_eq!(actual, (first..=newest).collect::<Vec<_>>());
            let budget =
                std::sync::Arc::new(persistence::resources::ByteBudget::new(128 * 1024 * 1024));
            let relation = engine.event_source(&self.root, &manifest, &budget).unwrap();
            let events = engine
                .query(&format!("SELECT event FROM {relation} ORDER BY event"))
                .unwrap();
            let actual: Vec<_> = events
                .column("event")
                .unwrap()
                .u64()
                .unwrap()
                .into_no_null_iter()
                .collect();
            assert_eq!(
                actual,
                (manifest.events_first..manifest.events_end).collect::<Vec<_>>()
            );
        }

        fn wait_for_exit(&mut self) {
            assert!(self.wait_for_status().success());
        }

        fn wait_for_status(&mut self) -> std::process::ExitStatus {
            for _attempt in 0..3000 {
                if let Some(status) = self.child.as_mut().unwrap().try_wait().unwrap() {
                    return status;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("recorder failed to drain");
        }

        fn drop_report(&self) {
            if let Ok(output) = fs::read_to_string(self.beside_root().join("diagnostics")) {
                eprintln!("failed fixture diagnostics: {output}");
            }
            if let Ok(control) = Control::open(&self.root) {
                eprintln!(
                    "failed fixture health: controller={:?} collector={:?} persister={:?}",
                    control.read(Role::Controller),
                    control.read(Role::Collector),
                    control.read(Role::Persister)
                );
            }
        }
    }

    impl Drop for Recording {
        fn drop(&mut self) {
            if std::thread::panicking() {
                self.drop_report();
            }
            if self.beside_root().join("refuse-sync").exists() {
                fs::remove_file(self.beside_root().join("refuse-sync")).unwrap();
            }
            if self.root.join("data").exists() {
                fs::set_permissions(self.root.join("data"), fs::Permissions::from_mode(0o700))
                    .unwrap();
            }
            // Request stop even when the controller died: a surviving acquisition owns its
            // mapping, notices the request, and lets a surviving persister drain its tail.
            if let Ok(control) = Control::open_writable(&self.root) {
                control.request_stop().unwrap();
            }
            let mut stopped = false;
            for _attempt in 0..3000 {
                let controller_stopped = self
                    .child
                    .as_mut()
                    .is_none_or(|child| child.try_wait().unwrap().is_some());
                let workers_stopped = ["collector.lock", "persister.lock"].iter().all(|name| {
                    !collector::recording::private::FileLock::held(&self.root.join(name)).unwrap()
                });
                if controller_stopped && workers_stopped {
                    stopped = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            if !stopped {
                if let Some(child) = &mut self.child {
                    if child.try_wait().unwrap().is_none() {
                        child.kill().unwrap();
                        child.wait().unwrap();
                    }
                }
                eprintln!(
                    "Owned recording retained for cleanup after stop timeout: {}",
                    self.root.display()
                );
                assert!(
                    std::thread::panicking(),
                    "owned workers remain alive after bounded cleanup"
                );
                return;
            }
            self.drop_rings();
            fs::remove_dir_all(&self.root).unwrap();
            if self.root.with_extension("beside").exists() {
                fs::remove_dir_all(self.root.with_extension("beside")).unwrap();
            }
        }
    }

    impl Recording {
        /// Removes every ring the recording registered, the ring its lock file names, the lock
        /// file and the directory that holds it, once the workers have stopped.
        fn drop_rings(&self) {
            if let Ok(registry) = collector::recording::Registry::read(&self.root) {
                for run in registry.runs {
                    assert!(run.ring_name.starts_with(&self.place.name_prefix));
                    match unlink_generation(&run.ring_name) {
                        Ok(()) => {}
                        Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::NotFound),
                    }
                }
            }
            if self.place.lock_path.exists() {
                let name = fs::read_to_string(&self.place.lock_path).unwrap();
                match unlink_generation(name.trim()) {
                    Ok(()) => {}
                    Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::NotFound),
                }
                fs::remove_file(&self.place.lock_path).unwrap();
            }
            fs::remove_dir(self.ring_directory()).unwrap();
        }
    }
}
