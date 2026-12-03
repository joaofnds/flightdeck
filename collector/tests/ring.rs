//! Tests of the ring across processes, which run the reader binary as the other process.

// Clippy lets a test unwrap only inside a module marked as a test's.
#[cfg(test)]
mod tests {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;
    use std::ffi::{CString, c_char, c_int, c_void};
    use std::fs::File;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::PathBuf;
    use std::process::{Command, Output};
    use std::sync::{Barrier, Mutex, MutexGuard};
    use std::time::{Duration, Instant};

    use collector::coalitions::Coalition;
    use collector::machine::Memory;
    use collector::processes::{Process, Task, Usage};
    use collector::ring::{
        DEFAULT_RING, DictionaryCapacity, Dropped, Found, FoundEvent, Identity,
        IdentityAvailability, IdentityObservation, IdentityPublication, IdentityUnavailable,
        ObservationTimes, Place, ProcessCreation, ProcessIdentity, ProgramBuffers, ProgramBytes,
        ProgramLengths, ProgramReference, Reader, Readings, RingReader, RunIdentity, Shape, Tick,
        TickBuffers, UsageAvailability, Writer,
    };
    use collector::tracker::{Event, Noticed};

    unsafe extern "C" {
        fn shm_open(name: *const c_char, oflag: c_int, ...) -> c_int;
        fn shm_unlink(name: *const c_char) -> c_int;
        fn mmap(
            address: *mut c_void,
            length: usize,
            protection: c_int,
            flags: c_int,
            fd: c_int,
            offset: i64,
        ) -> *mut c_void;
        fn mprotect(address: *mut c_void, length: usize, protection: c_int) -> c_int;
        fn munmap(address: *mut c_void, length: usize) -> c_int;
        fn getuid() -> u32;
        fn ftruncate(fd: c_int, length: i64) -> c_int;
    }

    const O_RDONLY: c_int = 0x0000;
    const O_RDWR: c_int = 0x0002;
    const O_CREAT: c_int = 0x0200;
    const O_EXCL: c_int = 0x0800;
    const ENOENT: i32 = 2;
    const EPERM: i32 = 1;
    const EACCES: i32 = 13;
    const PROT_READ: c_int = 0x01;
    const PROT_WRITE: c_int = 0x02;
    const MAP_SHARED: c_int = 0x0001;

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
    fn allocator_calls_in(work: impl FnOnce()) -> u64 {
        CALLS_THIS_THREAD.set(0);
        COUNTING_THIS_THREAD.set(true);
        work();
        COUNTING_THIS_THREAD.set(false);
        CALLS_THIS_THREAD.get()
    }

    /// A ring's place that only one test uses, which removes the lock file and every ring it
    /// named when the test ends, since a shared-memory object outlives the process that made it.
    struct TestPlace {
        place: Place,
        /// The prefix and token of each ring name a spoiled lock file named, so the place
        /// removes the rings made under a token the lock file no longer names.
        tokens_spoiled: Mutex<Vec<String>>,
    }

    /// Held while a test spawns a reader, and while a test drops a writer and makes the next.
    /// macOS's `posix_spawn` holds the spawning process's descriptors until the child's exec
    /// closes them, so a reader spawned on another test's thread could hold a dropped writer's
    /// lock for that moment.
    static SPAWNS: Mutex<()> = Mutex::new(());

    fn spawns() -> MutexGuard<'static, ()> {
        SPAWNS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A ring of four slots with room for one record of each kind.
    const SHAPE: Shape = Shape {
        slot_count: 4,
        cpu_capacity: 1,
        interface_capacity: 1,
        core_capacity: 1,
        state_capacity: 1,
        fan_capacity: 1,
        process_capacity: 1,
        coalition_capacity: 1,
        event_capacity: 4,
    };

    /// The readings of a tick of `run_tick` that read nothing else.
    fn readings(run_tick: u64, memory: &Memory) -> Readings<'_> {
        Readings {
            run_tick,
            cpus: &[],
            memory,
            interfaces: &[],
            ioreport: None,
            smc: None,
            processes: &[],
            processes_refused: 0,
            processes_gone: 0,
            coalitions: &[],
            events: &[],
            dropped: Dropped::default(),
        }
    }

    /// Publishes a tick of `run_tick` that read nothing else.
    fn publish(writer: &mut Writer, run_tick: u64) {
        writer.publish(&readings(run_tick, &Memory::default()));
    }

    fn run_identity(run: u64) -> RunIdentity {
        RunIdentity {
            recording: Identity([11, 12]),
            run: Identity([21, run]),
            boot: Identity([31, 32]),
        }
    }

    fn tick_buffer(shape: Shape) -> Tick {
        let count = |value| usize::try_from(value).unwrap();
        Tick::from_buffers(TickBuffers {
            cpus: Vec::with_capacity(count(shape.cpu_capacity)),
            interfaces: Vec::with_capacity(count(shape.interface_capacity)),
            gpu_active_ns: Vec::with_capacity(count(shape.state_capacity)),
            core_active_ns: vec![0; count(shape.core_capacity * shape.state_capacity)],
            core_state_counts: Vec::with_capacity(count(shape.core_capacity)),
            state_capacity: count(shape.state_capacity),
            fan_rpm: Vec::with_capacity(count(shape.fan_capacity)),
            processes: Vec::with_capacity(count(shape.process_capacity)),
            coalitions: Vec::with_capacity(count(shape.coalition_capacity)),
        })
    }

    fn program_observation(program: &ProgramReference) -> IdentityObservation {
        IdentityObservation {
            pid: 1,
            usage: UsageAvailability::Refused,
            identity: ProcessIdentity::Measured {
                creation: ProcessCreation {
                    unique_id: 0,
                    pid_version: 0,
                },
                program: *program,
            },
        }
    }

    fn identity_writer(place: &TestPlace, shape: Shape, run: u64) -> Writer {
        Writer::create_with_identity(
            &place.place,
            shape,
            DictionaryCapacity {
                entries: 2,
                arena_bytes: 64,
            },
            &run_identity(run),
            run,
        )
        .unwrap()
    }

    fn publish_program(writer: &mut Writer, program: &ProgramReference) {
        writer
            .publish_with_identity(
                &readings(1, &Memory::default()),
                None,
                &IdentityPublication {
                    processes: &[program_observation(program)],
                    events: &[],
                },
            )
            .unwrap();
    }

    fn reader_program(reader: &mut RingReader) -> ProgramReference {
        let mut tick = tick_buffer(reader.shape());
        let mut identities = Vec::with_capacity(1);
        reader
            .read_identity_into(&mut tick, &mut identities)
            .unwrap();
        *identities[0].program().unwrap()
    }

    fn start_identity_event() -> Event {
        Event::Start {
            pid: 1,
            coalition: None,
        }
    }

    fn publish_identity_empty_slots(writer: &mut Writer, memory: &Memory) {
        let empty = IdentityPublication {
            processes: &[],
            events: &[],
        };
        for number in 2..=122 {
            writer
                .publish_with_identity(&readings(number, memory), None, &empty)
                .unwrap();
        }
    }

    #[test]
    fn dictionary_interning_uses_only_startup_storage() {
        // Goal: insertion and lookup do not allocate after dictionary startup.
        // Method: intern a known name and a new name while counting allocator calls.
        let place = TestPlace::new("id_intern_alloc");
        let mut writer = identity_writer(&place, SHAPE, 1);
        let bytes = ProgramBytes {
            executable_name: b"helper",
            app_path: None,
        };
        let other = ProgramBytes {
            executable_name: b"other",
            app_path: None,
        };
        let mut first = None;
        writer.intern_program(&bytes, &mut first).unwrap();
        let mut repeated = None;
        let mut different = None;

        let calls = allocator_calls_in(|| {
            writer.intern_program(&bytes, &mut repeated).unwrap();
            writer.intern_program(&other, &mut different).unwrap();
        });

        assert_eq!(0, calls);
        assert_eq!(first, repeated);
        assert_ne!(first, different);
    }

    #[test]
    fn identity_records_and_long_retained_events_read_without_allocating() {
        // Goal: refused usage and old events retain original metadata without allocation.
        // Method: read identity-only rows, recycle 120 slots, then read the old event.
        let place = TestPlace::new("idretain");
        let shape = Shape {
            slot_count: 120,
            ..SHAPE
        };
        let mut writer = identity_writer(&place, shape, 1);
        let bytes = ProgramBytes {
            executable_name: b"helper\xff",
            app_path: Some(b"/A.app"),
        };
        let mut program = None;
        writer.intern_program(&bytes, &mut program).unwrap();
        let program = program.unwrap();
        let process = program_observation(&program);
        let event = IdentityObservation {
            usage: UsageAvailability::NotApplicable,
            ..process
        };
        let memory = Memory::default();
        let mut source = readings(1, &memory);
        let events = [start_identity_event()];
        source.events = &events;
        let mut reader = RingReader::open(place.lock_path()).unwrap();
        let mut tick = tick_buffer(shape);
        let mut identities = Vec::with_capacity(1);
        let mut name = [0; 4095];
        let mut app = [0; 4095];
        let mut buffers = ProgramBuffers {
            executable_name: &mut name,
            app_path: &mut app,
        };
        let metadata = IdentityPublication {
            processes: &[process],
            events: &[event],
        };
        let calls = allocator_calls_in(|| {
            writer
                .publish_with_identity(&source, None, &metadata)
                .unwrap();
            assert!(matches!(
                reader
                    .read_identity_into(&mut tick, &mut identities)
                    .unwrap(),
                Found::Publication { .. }
            ));
            assert_eq!(process.creation(), identities[0].creation());
            assert_eq!(process.usage, identities[0].usage);
            publish_identity_empty_slots(&mut writer, &memory);
            let mut identity = IdentityObservation::EMPTY;
            let found = reader.read_event_identity(&mut identity).unwrap();
            assert!(matches!(found, FoundEvent::Event { number: 1, .. }));

            assert_eq!(event.creation(), identity.creation());
            assert_eq!(event.usage, identity.usage);
            assert_eq!(
                (7, 6),
                reader
                    .copy_program(identity.program().unwrap(), &mut buffers)
                    .unwrap()
            );
        });

        assert_eq!(0, calls);
        assert_eq!(6, reader.source_layout_version());
        assert_eq!(b"helper\xff", &name[..7]);
        assert_eq!(b"/A.app", &app[..6]);
    }

    #[test]
    fn reading_an_event_leaves_its_program_bytes_in_the_buffers() {
        // Goal: a reader that keeps the bytes of an identity read needs no second copy.
        // Method: publish an event that names a program, and read its bytes and lengths once.
        let place = TestPlace::new("idbytes");
        let mut writer = identity_writer(&place, SHAPE, 1);
        let bytes = ProgramBytes {
            executable_name: b"helper\xff",
            app_path: Some(b"/A.app"),
        };
        let mut program = None;
        writer.intern_program(&bytes, &mut program).unwrap();
        let process = program_observation(&program.unwrap());
        let event = IdentityObservation {
            usage: UsageAvailability::NotApplicable,
            ..process
        };
        let memory = Memory::default();
        let mut source = readings(1, &memory);
        let events = [start_identity_event()];
        source.events = &events;
        let mut reader = RingReader::open(place.lock_path()).unwrap();
        writer
            .publish_with_identity(
                &source,
                None,
                &IdentityPublication {
                    processes: &[process],
                    events: &[event],
                },
            )
            .unwrap();
        let mut name = [0; 4095];
        let mut app = [0; 4095];

        let mut identity = IdentityObservation::EMPTY;
        let (found, lengths) = reader
            .read_event_identity_bytes(
                &mut identity,
                &mut ProgramBuffers {
                    executable_name: &mut name,
                    app_path: &mut app,
                },
            )
            .unwrap();

        assert!(matches!(found, FoundEvent::Event { number: 1, .. }));
        assert_eq!(
            ProgramLengths {
                executable_name: 7,
                app_path: 6
            },
            lengths
        );
        assert_eq!(b"helper\xff", &name[..7]);
        assert_eq!(b"/A.app", &app[..6]);
    }

    /// Publishes events that name a long program, a program with no app, and no program.
    fn publish_programs_of_decreasing_length(writer: &mut Writer) {
        let mut program_of = |executable_name: &[u8], app_path: Option<&[u8]>| {
            let mut program = None;
            writer
                .intern_program(
                    &ProgramBytes {
                        executable_name,
                        app_path,
                    },
                    &mut program,
                )
                .unwrap();
            program.unwrap()
        };
        let long = program_of(b"long-helper-name", Some(b"/Applications/Long.app"));
        let short = program_of(b"sh", None);
        let event_of = |program: &ProgramReference| IdentityObservation {
            usage: UsageAvailability::NotApplicable,
            ..program_observation(program)
        };
        let unnamed = IdentityObservation {
            pid: 1,
            usage: UsageAvailability::NotApplicable,
            identity: ProcessIdentity::Unavailable {
                creation: None,
                reason: IdentityUnavailable::Gone,
            },
        };
        let memory = Memory::default();
        let mut source = readings(1, &memory);
        let events = [
            start_identity_event(),
            start_identity_event(),
            start_identity_event(),
        ];
        source.events = &events;
        writer
            .publish_with_identity(
                &source,
                None,
                &IdentityPublication {
                    processes: &[],
                    events: &[event_of(&long), event_of(&short), unnamed],
                },
            )
            .unwrap();
    }

    #[test]
    fn a_shorter_program_read_through_reused_buffers_keeps_none_of_the_longer_one() {
        // Goal: recovery keeps one pair of buffers across rows, and a row must save only its own
        // program's bytes, whatever the row before it left there.
        // Method: read a long program, a program with no app, and an event naming no program
        // through one pair of buffers, and compare what each read's lengths select.
        let place = TestPlace::new("idreuse");
        let mut writer = identity_writer(&place, SHAPE, 1);
        let mut reader = RingReader::open(place.lock_path()).unwrap();
        publish_programs_of_decreasing_length(&mut writer);
        let mut name = [0; 4095];
        let mut app = [0; 4095];
        let mut buffers = ProgramBuffers {
            executable_name: &mut name,
            app_path: &mut app,
        };
        let mut identity = IdentityObservation::EMPTY;

        let (_, first) = reader
            .read_event_identity_bytes(&mut identity, &mut buffers)
            .unwrap();
        assert_eq!(
            b"long-helper-name",
            &buffers.executable_name[..first.executable_name]
        );
        assert_eq!(
            b"/Applications/Long.app",
            &buffers.app_path[..first.app_path]
        );
        let (_, second) = reader
            .read_event_identity_bytes(&mut identity, &mut buffers)
            .unwrap();
        let (_, third) = reader
            .read_event_identity_bytes(&mut identity, &mut buffers)
            .unwrap();

        assert_eq!(b"sh", &buffers.executable_name[..2]);
        assert_eq!(
            ProgramLengths {
                executable_name: 2,
                app_path: 0
            },
            second
        );
        assert_eq!(ProgramLengths::default(), third);
    }

    #[test]
    fn dictionary_references_belong_to_the_generation_that_created_them() {
        // Goal: dictionary IDs never silently resolve in a successor generation.
        // Method: intern each generation's first entry and try the old reference in both.
        let place = TestPlace::new("idgener");
        let capacity = DictionaryCapacity {
            entries: 2,
            arena_bytes: 64,
        };
        let mut writer =
            Writer::create_with_identity(&place.place, SHAPE, capacity, &run_identity(1), 1)
                .unwrap();
        let bytes = ProgramBytes {
            executable_name: b"first",
            app_path: None,
        };
        let mut old = None;
        writer.intern_program(&bytes, &mut old).unwrap();
        let old = old.unwrap();
        publish_program(&mut writer, &old);
        let mut retained = RingReader::open(place.lock_path()).unwrap();
        let old = reader_program(&mut retained);
        let guard = spawns();
        drop(writer);
        let mut successor =
            Writer::create_with_identity(&place.place, SHAPE, capacity, &run_identity(2), 2)
                .unwrap();
        drop(guard);
        let mut new = None;
        successor.intern_program(&bytes, &mut new).unwrap();
        let new = new.unwrap();
        publish_program(&mut successor, &new);
        let mut reader = RingReader::open(place.lock_path()).unwrap();
        let new = reader_program(&mut reader);
        let mut name = [0; 4095];
        let mut app = [0; 4095];

        let old_result = reader.copy_program(
            &old,
            &mut ProgramBuffers {
                executable_name: &mut name,
                app_path: &mut app,
            },
        );
        let retained_result = retained
            .copy_program(
                &old,
                &mut ProgramBuffers {
                    executable_name: &mut name,
                    app_path: &mut app,
                },
            )
            .unwrap();

        assert_ne!(old, new);
        assert_eq!(
            std::io::ErrorKind::InvalidData,
            old_result.unwrap_err().kind()
        );
        assert_eq!((5, 0), retained_result);
    }

    #[test]
    fn dictionary_references_cannot_cross_handles_or_duplicate_run_metadata() {
        // Goal: exact handle ownership closes duplicate run/generation identities.
        // Method: open two handles of one ring and a second place with identical metadata.
        let first = TestPlace::new("idowner1");
        let second = TestPlace::new("idowner2");
        let mut one = identity_writer(&first, SHAPE, 1);
        let mut two = identity_writer(&second, SHAPE, 1);
        let bytes = ProgramBytes {
            executable_name: b"first",
            app_path: None,
        };
        let mut program = None;
        one.intern_program(&bytes, &mut program).unwrap();
        let program = program.unwrap();
        publish_program(&mut one, &program);
        let mut program = None;
        two.intern_program(&bytes, &mut program).unwrap();
        let program = program.unwrap();
        publish_program(&mut two, &program);
        let mut original = RingReader::open(first.lock_path()).unwrap();
        let mut reopened = RingReader::open(first.lock_path()).unwrap();
        let mut other_place = RingReader::open(second.lock_path()).unwrap();
        let reference = reader_program(&mut original);
        let reopened_reference = reader_program(&mut reopened);
        let other_reference = reader_program(&mut other_place);
        let mut name = [0; 4095];
        let mut app = [0; 4095];

        let reopened_result = reopened.copy_program(
            &reference,
            &mut ProgramBuffers {
                executable_name: &mut name,
                app_path: &mut app,
            },
        );
        let other_result = other_place.copy_program(
            &reference,
            &mut ProgramBuffers {
                executable_name: &mut name,
                app_path: &mut app,
            },
        );
        let original_result = original
            .copy_program(
                &reference,
                &mut ProgramBuffers {
                    executable_name: &mut name,
                    app_path: &mut app,
                },
            )
            .unwrap();

        assert_eq!(original.identity(), other_place.identity());
        assert_eq!(original.generation(), other_place.generation());
        assert_ne!(reference, reopened_reference);
        assert_ne!(reference, other_reference);
        assert_eq!(
            std::io::ErrorKind::InvalidData,
            reopened_result.unwrap_err().kind()
        );
        assert_eq!(
            std::io::ErrorKind::InvalidData,
            other_result.unwrap_err().kind()
        );
        assert_eq!((5, 0), original_result);
    }

    #[test]
    fn keeps_measured_usage_beside_independently_refused_identity_rows() {
        // Goal: v4 pairs measured numeric rows with their PID and keeps identity-only rows.
        // Method: publish distinct measured/refused members and read the same publication.
        let place = TestPlace::new("idmixed");
        let shape = Shape {
            process_capacity: 2,
            ..SHAPE
        };
        let mut writer = identity_writer(&place, shape, 1);
        let mut program = None;
        writer
            .intern_program(
                &ProgramBytes {
                    executable_name: b"worker",
                    app_path: Some(b"/A.app"),
                },
                &mut program,
            )
            .unwrap();
        let program = program.unwrap();
        let measured = IdentityObservation {
            usage: UsageAvailability::Measured,
            ..program_observation(&program)
        };
        let refused = IdentityObservation {
            pid: 2,
            ..program_observation(&program)
        };
        let processes = [process(1)];
        let memory = Memory::default();
        let mut source = readings(1, &memory);
        source.processes = &processes;
        source.processes_refused = 1;
        let mut reader = RingReader::open(place.lock_path()).unwrap();
        let mut tick = tick_buffer(shape);
        let mut identities = Vec::with_capacity(2);

        writer
            .publish_with_identity(
                &source,
                None,
                &IdentityPublication {
                    processes: &[measured, refused],
                    events: &[],
                },
            )
            .unwrap();
        let found = reader
            .read_identity_into(&mut tick, &mut identities)
            .unwrap();

        assert!(matches!(found, Found::Publication { publication: 1, .. }));
        assert_eq!(1, tick.processes.len());
        assert_eq!(1, tick.processes[0].pid);
        assert_eq!(2, tick.processes[0].usage.user_ns);
        assert_eq!(11, tick.processes[0].usage.resident_bytes);
        assert_eq!(1, tick.processes_refused);
        assert_eq!(2, identities.len());
        assert_eq!(measured.creation(), identities[0].creation());
        assert_eq!(UsageAvailability::Measured, identities[0].usage);
        assert_eq!(2, identities[1].pid);
        assert_eq!(UsageAvailability::Refused, identities[1].usage);
    }

    fn writable_identity_ring(place: &TestPlace) -> Forged {
        let source = place.open_named(O_RDONLY).unwrap();
        let length = usize::try_from(
            File::from(source.try_clone().unwrap())
                .metadata()
                .unwrap()
                .len(),
        )
        .unwrap();
        let name = place.ring_name(5);
        let object = unsafe { shm_open(name.as_ptr(), O_RDWR | O_CREAT | O_EXCL, 0o400) };
        assert!(object >= 0);
        let object = unsafe { OwnedFd::from_raw_fd(object) };
        assert_eq!(0, unsafe {
            ftruncate(object.as_raw_fd(), i64::try_from(length).unwrap())
        });
        let original = unsafe {
            mmap(
                std::ptr::null_mut(),
                length,
                PROT_READ,
                MAP_SHARED,
                source.as_raw_fd(),
                0,
            )
        };
        assert_ne!(-1_isize, original.addr().cast_signed());
        let address = unsafe {
            mmap(
                std::ptr::null_mut(),
                length,
                PROT_READ | PROT_WRITE,
                MAP_SHARED,
                object.as_raw_fd(),
                0,
            )
        };
        assert_ne!(-1_isize, address.addr().cast_signed());
        let mapping = Forged { address, length };
        unsafe {
            std::ptr::copy_nonoverlapping(original.cast::<u8>(), address.cast::<u8>(), length);
            assert_eq!(0, munmap(original, length));
        }
        place.spoil(name.as_bytes());

        mapping
    }

    #[test]
    fn refuses_a_reader_identity_associated_with_another_numeric_pid() {
        // v6 header44 + slot43 + cpu2 + interface10 + gpu1 + core2 + fan1 = PID word103.
        const NUMERIC_PID_WORD: usize = 44 + 43 + 2 + 10 + 1 + 2 + 1;
        // Goal: untrusted measured identities cannot name another numeric process row.
        // Method: publish valid v6 data, replace its numeric PID and read through RingReader.
        let place = TestPlace::new("id_reader_pid");
        let mut writer = identity_writer(&place, SHAPE, 1);
        let mut program = None;
        writer
            .intern_program(
                &ProgramBytes {
                    executable_name: b"worker",
                    app_path: None,
                },
                &mut program,
            )
            .unwrap();
        let program = program.unwrap();
        let measured = IdentityObservation {
            usage: UsageAvailability::Measured,
            ..program_observation(&program)
        };
        let memory = Memory::default();
        let processes = [process(1)];
        let mut source = readings(1, &memory);
        source.processes = &processes;
        writer
            .publish_with_identity(
                &source,
                None,
                &IdentityPublication {
                    processes: &[measured],
                    events: &[],
                },
            )
            .unwrap();
        let mapping = writable_identity_ring(&place);
        assert_eq!(103, NUMERIC_PID_WORD);
        assert!(NUMERIC_PID_WORD < mapping.length / size_of::<u64>());
        assert_eq!(1, unsafe {
            mapping.address.cast::<u64>().add(NUMERIC_PID_WORD).read()
        });
        mapping.write(NUMERIC_PID_WORD, 2);
        let mut reader = RingReader::open(place.lock_path()).unwrap();
        let mut tick = tick_buffer(SHAPE);
        let mut identities = Vec::with_capacity(1);

        let result = reader.read_identity_into(&mut tick, &mut identities);

        assert_eq!(std::io::ErrorKind::InvalidData, result.unwrap_err().kind());
    }

    fn refuses_process_association(case: &str) {
        let place = TestPlace::new(case);
        let shape = Shape {
            process_capacity: 2,
            ..SHAPE
        };
        let mut writer = identity_writer(&place, shape, 1);
        let mut program = None;
        writer
            .intern_program(
                &ProgramBytes {
                    executable_name: b"worker",
                    app_path: None,
                },
                &mut program,
            )
            .unwrap();
        let program = program.unwrap();
        let measured = IdentityObservation {
            usage: UsageAvailability::Measured,
            ..program_observation(&program)
        };
        let refused = IdentityObservation {
            pid: 2,
            ..program_observation(&program)
        };
        let other = IdentityObservation { pid: 3, ..measured };
        let identities = match case {
            "missing" => vec![],
            "wrong" => vec![other],
            "extra" => vec![measured, other],
            "duplicate" => vec![measured, program_observation(&program)],
            "order" => vec![refused, measured],
            "not_applicable" => vec![IdentityObservation {
                usage: UsageAvailability::NotApplicable,
                ..measured
            }],
            _ => panic!("unknown process association case"),
        };
        let processes = [process(1)];
        let memory = Memory::default();
        let mut source = readings(1, &memory);
        source.processes = &processes;
        let reader = RingReader::open(place.lock_path()).unwrap();

        let result = writer.publish_with_identity(
            &source,
            None,
            &IdentityPublication {
                processes: &identities,
                events: &[],
            },
        );

        assert_eq!(std::io::ErrorKind::InvalidData, result.unwrap_err().kind());
        assert_eq!(0, reader.publication_newest().unwrap());
        assert_eq!(1, reader.next_publication());
    }

    macro_rules! invalid_process_association {
        ($name:ident, $case:literal) => {
            #[test]
            fn $name() {
                // Goal: malformed measured/identity association never publishes a tick.
                // Method: offer one invalid pairing through the public v4 writer API.
                refuses_process_association($case);
            }
        };
    }

    invalid_process_association!(refuses_a_measured_process_without_identity, "missing");
    invalid_process_association!(refuses_a_measured_identity_for_a_different_pid, "wrong");
    invalid_process_association!(refuses_a_measured_identity_without_numeric_usage, "extra");
    invalid_process_association!(refuses_duplicate_process_identity_pids, "duplicate");
    invalid_process_association!(refuses_out_of_order_process_identity_pids, "order");
    invalid_process_association!(
        refuses_not_applicable_usage_in_a_process_row,
        "not_applicable"
    );

    #[test]
    fn identity_capacity_refusal_keeps_the_publication_cursor() {
        // Goal: an undersized identity buffer can be replaced without losing the tick.
        // Method: refuse zero capacity, then read the same publication into sufficient storage.
        let place = TestPlace::new("idcapacity");
        let mut writer = identity_writer(&place, SHAPE, 1);
        let mut program = None;
        writer
            .intern_program(
                &ProgramBytes {
                    executable_name: b"first",
                    app_path: None,
                },
                &mut program,
            )
            .unwrap();
        let program = program.unwrap();
        publish_program(&mut writer, &program);
        let mut reader = RingReader::open(place.lock_path()).unwrap();
        let mut tick = tick_buffer(SHAPE);
        let mut small = Vec::new();
        let mut large = Vec::with_capacity(1);

        let refused = reader.read_identity_into(&mut tick, &mut small);
        let next = reader.next_publication();
        let found = reader.read_identity_into(&mut tick, &mut large).unwrap();

        assert_eq!(std::io::ErrorKind::Unsupported, refused.unwrap_err().kind());
        assert_eq!(1, next);
        assert!(matches!(found, Found::Publication { publication: 1, .. }));
        assert_eq!(UsageAvailability::Refused, large[0].usage);
    }

    #[test]
    fn legacy_processes_normalize_identity_to_unsupported() {
        // Goal: optional readers preserve measured legacy usage without inventing identity.
        // Method: publish a legacy numeric process and read through the identity API.
        let place = TestPlace::new("idlegacy");
        let mut writer = Writer::create(&place.place, SHAPE).unwrap();
        let memory = Memory::default();
        let mut source = readings(1, &memory);
        let original = process(1);
        source.processes = std::slice::from_ref(&original);
        writer.publish(&source);
        let mut reader = RingReader::open(place.lock_path()).unwrap();
        let mut tick = tick_buffer(SHAPE);
        let mut identities = Vec::with_capacity(1);

        reader
            .read_identity_into(&mut tick, &mut identities)
            .unwrap();

        assert_eq!(5, reader.source_layout_version());
        assert!(reader.dictionary_capacity().is_none());
        assert_eq!([original], tick.processes[..]);
        assert_eq!(
            IdentityAvailability::Unsupported,
            identities[0].availability()
        );
        assert_eq!(UsageAvailability::Measured, identities[0].usage);
        assert!(identities[0].creation().is_none());
        assert!(identities[0].program().is_none());
    }

    #[test]
    fn recording_identity_and_observed_clocks_survive_backward_wall_time() {
        // Goal: run identity and measured clocks survive publication without wall ordering.
        // Method: publish a backward wall clock with unchanged measured elapsed clocks and read.
        let place = TestPlace::new("clocks");
        let identity = run_identity(1);
        let mut writer = Writer::create_recording(&place.place, SHAPE, &identity, 40).unwrap();
        let mut reader = RingReader::open(place.lock_path()).unwrap();
        assert_eq!(Some(identity), reader.identity());
        assert_eq!(Some(40), reader.run_start_continuous_ns());
        assert!(!reader.completed());
        let mut tick = tick_buffer(SHAPE);
        for wall_ns in [100, 50] {
            let times = ObservationTimes {
                wall_ns,
                continuous_ns: 60,
                awake_ns: 55,
            };
            writer.publish_observed(&readings(3, &Memory::default()), &times);
            assert!(matches!(
                reader.read_into(&mut tick).unwrap(),
                Found::Publication { .. }
            ));
            assert_eq!(Some(times), tick.times);
        }
        writer.finish();
        assert!(reader.completed());
    }

    #[test]
    fn caller_buffers_read_changed_generations_without_allocating() {
        // Goal: capacity changes need only caller allocation, never shared-library growth.
        // Method: map larger generation, refuse old storage, then supply larger storage.
        let place = TestPlace::new("callerbuf");
        let mut first = Writer::create_recording(&place.place, SHAPE, &run_identity(1), 1).unwrap();
        publish(&mut first, 1);
        let old_name = first.name().to_owned();
        let spawns = spawns();
        drop(first);
        let larger = Shape {
            process_capacity: 2,
            ..SHAPE
        };
        let mut second =
            Writer::create_recording(&place.place, larger, &run_identity(2), 2).unwrap();
        drop(spawns);
        publish(&mut second, 2);
        let mut reader = None;
        let calls = allocator_calls_in(|| {
            reader = Some(RingReader::open(place.lock_path()).unwrap());
        });
        assert_eq!(0, calls);
        let mut reader = reader.unwrap();
        let mut small = tick_buffer(SHAPE);
        let calls = allocator_calls_in(|| {
            assert_eq!(
                std::io::ErrorKind::Unsupported,
                reader.read_into(&mut small).unwrap_err().kind()
            );
        });
        assert_eq!(0, calls);
        let mut large = tick_buffer(larger);
        let calls = allocator_calls_in(|| {
            assert_eq!(
                Found::Publication {
                    publication: 2,
                    tick: 2
                },
                reader.read_into(&mut large).unwrap()
            );
            let mut retained = RingReader::open_generation(&old_name).unwrap();
            assert_eq!(
                Found::Publication {
                    publication: 1,
                    tick: 1
                },
                retained.read_into(&mut large).unwrap()
            );
        });
        assert_eq!(0, calls);
    }

    #[test]
    fn recording_restarts_preserve_unreadable_generations_and_refuse_them_without_allocating() {
        // Goal: an unknown old layout remains available for explicit loss accounting.
        // Method: forge its version, restart recording and count the refused reopen.
        let place = TestPlace::new("preservebad");
        let forged = forge(&place, &[]);
        forged.write(HEADER_LAYOUT_VERSION, 999);
        let old_name = std::fs::read_to_string(place.lock_path()).unwrap();
        let spawns = spawns();
        let writer = Writer::create_recording(&place.place, SHAPE, &run_identity(1), 1).unwrap();
        drop(spawns);

        assert!(place.holds(5));
        assert_eq!(6, writer.generation());
        let calls = allocator_calls_in(|| {
            let error = RingReader::open_generation(&old_name).err().unwrap();
            assert_eq!(std::io::ErrorKind::InvalidData, error.kind());
        });
        assert_eq!(0, calls);
    }

    #[test]
    fn caller_reads_report_corruption_without_allocating() {
        // Goal: a corrupt finished slot returns a refusal without allocating a message.
        // Method: break a finished slot's sequence and count read-into allocator calls.
        let place = TestPlace::new("badcaller");
        let forged = forge(&place, &[]);
        forged.write(HEADER_WORDS, 0);
        let mut reader = RingReader::open(place.lock_path()).unwrap();
        let mut tick = tick_buffer(SHAPE);

        let calls = allocator_calls_in(|| {
            assert_eq!(
                std::io::ErrorKind::InvalidData,
                reader.read_into(&mut tick).unwrap_err().kind()
            );
        });

        assert_eq!(0, calls);
    }

    #[test]
    fn a_reopened_mapping_resumes_at_its_saved_publication() {
        // Goal: closing a source during encoding does not force rescanning its old ticks.
        // Method: reopen by retained name and seek to the second publication.
        let place = TestPlace::new("seekcaller");
        let mut writer =
            Writer::create_recording(&place.place, SHAPE, &run_identity(1), 1).unwrap();
        publish(&mut writer, 1);
        publish(&mut writer, 2);
        let mut reader = RingReader::open_generation(writer.name()).unwrap();
        let mut tick = tick_buffer(SHAPE);

        reader.seek_publication(2).unwrap();
        let found = reader.read_into(&mut tick).unwrap();

        assert_eq!(
            Found::Publication {
                publication: 2,
                tick: 2
            },
            found
        );
        assert_eq!(3, reader.next_publication());
        assert_eq!(
            std::io::ErrorKind::InvalidInput,
            reader.seek_publication(0).unwrap_err().kind()
        );
    }

    #[test]
    fn a_reader_opens_a_long_lock_path_without_allocating() {
        // Goal: long home paths do not allocate a temporary CString during ring reopen.
        // Method: open a lock under seven long path components with allocator counting.
        let mut place = TestPlace::new("longlock");
        let root = scratch::directory().join(format!("ring-long-lock-{}", std::process::id()));
        let mut directory = root.clone();
        for _ in 0..7 {
            directory.push("x".repeat(100));
        }
        std::fs::create_dir_all(&directory).unwrap();
        place.place.lock_path = directory.join("ring.lock");
        let writer = Writer::create(&place.place, SHAPE).unwrap();

        let calls = allocator_calls_in(|| {
            drop(RingReader::open(place.lock_path()).unwrap());
        });

        drop(writer);
        drop(place);
        std::fs::remove_dir_all(root).unwrap();
        assert_eq!(0, calls);
    }

    fn process(pid: i32) -> Process {
        Process {
            pid,
            usage: Usage {
                awake_ns_at_start: 1,
                user_ns: 2,
                system_ns: 3,
                energy_nj: 4,
                instructions: 5,
                super_instructions: 6,
                cycles: 7,
                idle_wakeups: 8,
                interrupt_wakeups: 9,
                pageins: 10,
                resident_bytes: 11,
                footprint_bytes: 12,
                disk_read_bytes: 13,
                disk_written_bytes: 14,
            },
            task: Task {
                threads: 1,
                faults: 2,
                context_switches: 3,
                mach_syscalls: 4,
                unix_syscalls: 5,
            },
        }
    }

    fn coalition(id: u64) -> Coalition {
        Coalition {
            id,
            tasks_started: 1,
            tasks_exited: 0,
            cpu_ns: 2,
            interrupt_wakeups: 3,
            idle_wakeups: 4,
            disk_read_bytes: 5,
            disk_written_bytes: 6,
            gpu_ns: 7,
            energy_nj: 8,
        }
    }

    /// The most generations a test makes in one place.
    const TEST_GENERATIONS_MAX: u64 = 8;

    /// The names of the places tests made, since two tests sharing one would share its lock
    /// file and each would remove what the other made.
    static TEST_PLACES: Mutex<Vec<String>> = Mutex::new(Vec::new());

    impl TestPlace {
        fn new(test: &str) -> Self {
            let mut tests = TEST_PLACES.lock().unwrap();
            let shared = tests.iter().any(|named| named == test);
            tests.push(test.to_owned());
            drop(tests);
            assert!(!shared, "two tests share place {test}");

            let pid = std::process::id();
            let lock_path = scratch::directory().join(format!("flightdeck-ring-{pid}-{test}.lock"));
            Self {
                place: Place {
                    lock_path,
                    name_prefix: format!("/fdt{pid}{}.", &test[..test.len().min(6)]),
                },
                tokens_spoiled: Mutex::new(Vec::new()),
            }
        }

        fn lock_path(&self) -> &PathBuf {
            &self.place.lock_path
        }

        /// The name of the ring of `generation`, under the token of the ring the lock file
        /// names.
        fn ring_name(&self, generation: u64) -> CString {
            CString::new(format!("{}.{generation}", self.token_named().unwrap())).unwrap()
        }

        /// The prefix and token of the ring name the lock file holds, if it holds one.
        fn token_named(&self) -> Option<String> {
            let named = match std::fs::read_to_string(self.lock_path()) {
                Ok(named) => named,
                Err(error) => {
                    assert_eq!(std::io::ErrorKind::NotFound, error.kind());
                    return None;
                }
            };
            let (token_named, _) = named.rsplit_once('.')?;
            Some(token_named.to_owned())
        }

        /// Writes `contents` over the lock file, as another program might, after noting the
        /// token of the ring name it held for the place to clean up.
        fn spoil(&self, contents: &[u8]) {
            if let Some(token_named) = self.token_named() {
                self.tokens_spoiled.lock().unwrap().push(token_named);
            }
            std::fs::write(self.lock_path(), contents).unwrap();
        }

        /// Writes into the lock file the name of a ring of generation 0 under `token`, as a
        /// writer that knew the token would leave it, so a test can make objects under the
        /// names the next writer makes.
        fn name_token(&self, token: &str) {
            let name = format!("{}{token}.0", self.place.name_prefix);
            self.spoil(name.as_bytes());
        }

        /// The ring the lock file names, opened with `oflag`, or the error that refused it.
        fn open_named(&self, oflag: c_int) -> Result<OwnedFd, i32> {
            let name = CString::new(std::fs::read(self.lock_path()).unwrap()).unwrap();
            let object = unsafe { shm_open(name.as_ptr(), oflag) };
            if object < 0 {
                return Err(std::io::Error::last_os_error().raw_os_error().unwrap());
            }

            Ok(unsafe { OwnedFd::from_raw_fd(object) })
        }

        /// Whether a ring of `generation` exists in the place.
        fn holds(&self, generation: u64) -> bool {
            let object = unsafe { shm_open(self.ring_name(generation).as_ptr(), O_RDONLY) };
            if object < 0 {
                assert_eq!(Some(ENOENT), std::io::Error::last_os_error().raw_os_error());
                return false;
            }

            drop(unsafe { OwnedFd::from_raw_fd(object) });
            true
        }
    }

    impl Drop for TestPlace {
        fn drop(&mut self) {
            let mut tokens_named = std::mem::take(self.tokens_spoiled.get_mut().unwrap());
            tokens_named.extend(self.token_named());
            for token_named in &tokens_named {
                for generation in 1..=TEST_GENERATIONS_MAX {
                    let name = CString::new(format!("{token_named}.{generation}")).unwrap();
                    // A generation the test never made is no object, so its unlink fails.
                    if unsafe { shm_unlink(name.as_ptr()) } != 0 {
                        assert_eq!(
                            Some(ENOENT),
                            std::io::Error::last_os_error().raw_os_error(),
                            "unlink {name:?}"
                        );
                    }
                }
            }
            if let Err(error) = std::fs::remove_file(&self.place.lock_path) {
                assert_eq!(std::io::ErrorKind::NotFound, error.kind());
            }
        }
    }

    /// Header words the forging tests change, as the ring's layout places them.
    const HEADER_LAYOUT_VERSION: usize = 1;
    const HEADER_WORDS: usize = 44;
    const LAYOUT_VERSION_OBSERVED: u64 = 5;
    const HEADER_PUBLICATION_FIRST: usize = 3;
    const HEADER_PUBLICATION_NEWEST: usize = 4;
    const HEADER_EVENT_NEWEST: usize = 7;

    /// The writable mapping of a forged ring, which its forger keeps to change the ring
    /// under a reader, as the creator of a ring may.
    struct Forged {
        address: *mut c_void,
        length: usize,
    }

    impl Forged {
        fn write(&self, word: usize, value: u64) {
            unsafe { self.address.cast::<u64>().add(word).write(value) };
        }
    }

    impl Drop for Forged {
        fn drop(&mut self) {
            assert_eq!(0, unsafe { munmap(self.address, self.length) });
        }
    }

    /// Leaves in `place` a ring of generation 5 that another program of this user forged: a
    /// copy of a ring that published once, with the header words `edits` changed, which the
    /// lock file names. Only the ring's creator may write it, as with a ring a writer makes.
    fn forge(place: &TestPlace, edits: &[(usize, u64)]) -> Forged {
        let spawns = spawns();
        let mut writer = Writer::create(&place.place, SHAPE).unwrap();
        publish(&mut writer, 1);
        drop(writer);
        drop(spawns);
        let source = place.open_named(O_RDONLY).unwrap();
        let length = usize::try_from(
            File::from(source.try_clone().unwrap())
                .metadata()
                .unwrap()
                .len(),
        )
        .unwrap();
        let name = place.ring_name(5);
        let forged = unsafe { shm_open(name.as_ptr(), O_RDWR | O_CREAT | O_EXCL, 0o400) };
        assert!(forged >= 0);
        let forged = unsafe { OwnedFd::from_raw_fd(forged) };
        assert_eq!(0, unsafe {
            ftruncate(forged.as_raw_fd(), i64::try_from(length).unwrap())
        });

        let map = |fd: &OwnedFd, protection| unsafe {
            mmap(
                std::ptr::null_mut(),
                length,
                protection,
                MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        let from = map(&source, PROT_READ);
        let to = map(&forged, PROT_READ | PROT_WRITE);
        unsafe {
            std::ptr::copy_nonoverlapping(from.cast::<u8>(), to.cast::<u8>(), length);
            assert_eq!(
                LAYOUT_VERSION_OBSERVED,
                to.cast::<u64>().add(HEADER_LAYOUT_VERSION).read()
            );
            // The source published once, so its first slot must start with finished sequence2.
            assert_eq!(2, to.cast::<u64>().add(HEADER_WORDS).read());
            for &(word, value) in edits {
                // A ring that published once numbers its first and newest publication 1, so
                // a layout that moved the word fails here and not as a refusal of another.
                assert_eq!(1, to.cast::<u64>().add(word).read());
                to.cast::<u64>().add(word).write(value);
            }
            assert_eq!(0, munmap(from, length));
        }
        std::fs::write(place.lock_path(), name.as_bytes()).unwrap();
        Forged {
            address: to,
            length,
        }
    }

    #[test]
    fn a_reader_refuses_a_header_naming_a_publication_past_any_a_writer_numbers() {
        // Goal: a ring whose header names a publication number near the largest a word holds
        // is a broken ring, which the reader reports rather than crashing on.
        // Method: forge a ring whose first and newest publication are the largest number,
        // and open and read it.
        let place = TestPlace::new("huge");
        forge(
            &place,
            &[
                (HEADER_PUBLICATION_FIRST, u64::MAX),
                (HEADER_PUBLICATION_NEWEST, u64::MAX),
            ],
        );

        let opened = Reader::open(place.lock_path());

        assert_eq!(
            std::io::ErrorKind::InvalidData,
            opened.err().unwrap().kind()
        );
    }

    #[test]
    fn a_reader_refuses_a_header_whose_numbering_starts_at_0() {
        // Goal: a ring whose header says its publications start at 0, a number no writer
        // hands out, is a broken ring.
        // Method: forge a ring whose first publication is 0, and open it.
        let place = TestPlace::new("zero");
        forge(&place, &[(HEADER_PUBLICATION_FIRST, 0)]);

        let opened = Reader::open(place.lock_path());

        assert_eq!(
            std::io::ErrorKind::InvalidData,
            opened.err().unwrap().kind()
        );
    }

    #[test]
    fn a_reader_refuses_a_newest_publication_past_any_a_writer_numbers() {
        // Goal: a ring whose newest publication is huge, where its first is not, is a broken
        // ring, which the reader refuses to open.
        // Method: forge a ring whose newest publication is the largest number, and open it.
        let place = TestPlace::new("newest");
        forge(&place, &[(HEADER_PUBLICATION_NEWEST, u64::MAX)]);

        let opened = Reader::open(place.lock_path());

        assert_eq!(
            std::io::ErrorKind::InvalidData,
            opened.err().unwrap().kind()
        );
    }

    #[test]
    fn a_reader_refuses_a_newest_publication_that_turns_huge_after_it_opened() {
        // Goal: a ring whose newest publication turns huge after the reader opened it is a
        // broken ring, which the reader reports rather than crashing on.
        // Method: forge a ring, open it, make its newest publication the largest number
        // through the forger's mapping, and read.
        let place = TestPlace::new("turned");
        let forged = forge(&place, &[]);
        let mut reader = Reader::open(place.lock_path()).unwrap();

        forged.write(HEADER_PUBLICATION_NEWEST, u64::MAX);
        let read = reader.read();

        assert_eq!(std::io::ErrorKind::InvalidData, read.err().unwrap().kind());
    }

    #[test]
    fn a_reader_refuses_a_newest_event_that_turns_huge_after_it_opened() {
        // Goal: a ring whose newest event turns huge after the reader opened it is a broken
        // ring, which the reader reports rather than crashing on.
        // Method: forge a ring, open it, make its newest event the largest number through
        // the forger's mapping, and read an event.
        let place = TestPlace::new("evhuge");
        let forged = forge(&place, &[]);
        let mut reader = Reader::open(place.lock_path()).unwrap();

        forged.write(HEADER_EVENT_NEWEST, u64::MAX);
        let read = reader.read_event();

        assert_eq!(std::io::ErrorKind::InvalidData, read.err().unwrap().kind());
    }

    #[test]
    fn a_writer_after_a_ring_naming_a_huge_number_numbers_from_1() {
        // Goal: a writer continuing from a ring whose header names a number near the largest
        // a word holds starts the numbering again, rather than overflowing as it counts on.
        // Method: forge a ring whose newest publication is the largest number, start a writer
        // after it, publish, and read.
        let place = TestPlace::new("cont");
        forge(&place, &[(HEADER_PUBLICATION_NEWEST, u64::MAX)]);

        let spawns = spawns();
        let mut writer = Writer::create(&place.place, SHAPE).unwrap();
        drop(spawns);
        publish(&mut writer, 3);
        let mut reader = Reader::open(place.lock_path()).unwrap();

        assert_eq!(
            Found::Publication {
                publication: 1,
                tick: 3
            },
            reader.read().unwrap()
        );
    }

    fn read_ring(place: &TestPlace, flags: &[&str]) -> Output {
        let _spawns = spawns();
        Command::new(env!("CARGO_BIN_EXE_ring_reader"))
            .arg("--lock")
            .arg(place.lock_path())
            .args(flags)
            .output()
            .unwrap()
    }

    fn stdout(output: &Output) -> &str {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        std::str::from_utf8(&output.stdout).unwrap()
    }

    #[test]
    fn a_reader_in_another_process_reads_the_tick_a_writer_published() {
        // Goal: a process other than the writer reads a tick the writer published, with its tick
        // number and its readings.
        // Method: publish tick 7 with two processes and a coalition in this process, and read
        // one publication with the reader binary.
        let place = TestPlace::new("first");
        let shape = Shape {
            process_capacity: 2,
            ..SHAPE
        };
        let mut writer = Writer::create(&place.place, shape).unwrap();
        let processes = [process(10), process(20)];
        let coalitions = [coalition(4)];

        writer.publish(&Readings {
            processes: &processes,
            coalitions: &coalitions,
            ..readings(7, &Memory::default())
        });
        let output = read_ring(&place, &["--publications", "1"]);

        assert_eq!(
            "publication 1 tick 7 processes 2 coalitions 1\n",
            stdout(&output)
        );
    }

    #[test]
    fn a_reader_behind_the_writer_learns_the_publications_it_missed() {
        // Goal: a reader that falls further behind than the ring holds learns which
        // publications it missed, and reads on from the oldest the ring still holds.
        // Method: open a reader, then publish six ticks into a ring of four slots before it
        // reads.
        let place = TestPlace::new("behind");
        let mut writer = Writer::create(&place.place, SHAPE).unwrap();
        let mut reader = Reader::open(place.lock_path()).unwrap();

        for tick in 1..=6 {
            publish(&mut writer, tick * 10);
        }
        let found: Vec<Found> = (0..6).map(|_| reader.read().unwrap()).collect();

        assert_eq!(
            vec![
                Found::Missed { first: 1, end: 3 },
                Found::Publication {
                    publication: 3,
                    tick: 30
                },
                Found::Publication {
                    publication: 4,
                    tick: 40
                },
                Found::Publication {
                    publication: 5,
                    tick: 50
                },
                Found::Publication {
                    publication: 6,
                    tick: 60
                },
                Found::Nothing,
            ],
            found
        );
    }

    #[test]
    fn a_reader_opened_late_starts_at_the_oldest_publication_held() {
        // Goal: a reader that opens a ring the writer has filled reads from the oldest
        // publication it holds, and reports no publication missed, since it was not there.
        // Method: publish six ticks into a ring of four slots, then open a reader.
        let place = TestPlace::new("late");
        let mut writer = Writer::create(&place.place, SHAPE).unwrap();

        for tick in 1..=6 {
            publish(&mut writer, tick * 10);
        }
        let mut reader = Reader::open(place.lock_path()).unwrap();

        assert_eq!(
            Found::Publication {
                publication: 3,
                tick: 30
            },
            reader.read().unwrap()
        );
    }

    /// Publishes a tick of `run_tick` that drained `events`.
    fn publish_events(writer: &mut Writer, run_tick: u64, events: &[Event]) {
        writer.publish(&Readings {
            events,
            ..readings(run_tick, &Memory::default())
        });
    }

    fn exit(pid: i32) -> Event {
        Event::Exit {
            pid,
            last: Ok(process(pid).usage),
            noticed: Noticed::OnExit,
        }
    }

    fn found(number: u64, tick: u64, event: Event) -> FoundEvent {
        FoundEvent::Event {
            number,
            tick,
            event,
        }
    }

    #[test]
    fn events_reach_a_reader_in_order_under_their_ticks() {
        // Goal: process starts, execs and exits reach a reader in the order the tracker drained
        // them, each under its tick, and each tick names its events.
        // Method: publish a tick with a start and an exec and a tick with an exit, then read
        // each event and the second tick.
        let place = TestPlace::new("events");
        let mut writer = Writer::create(&place.place, SHAPE).unwrap();
        let mut reader = Reader::open(place.lock_path()).unwrap();
        let start = Event::Start {
            pid: 30,
            coalition: Some(5),
        };

        publish_events(&mut writer, 1, &[start, Event::Exec { pid: 30 }]);
        publish_events(&mut writer, 2, &[exit(30)]);
        let events: Vec<FoundEvent> = (0..4).map(|_| reader.read_event().unwrap()).collect();
        reader.read().unwrap();
        reader.read().unwrap();

        assert_eq!(
            vec![
                found(
                    1,
                    1,
                    Event::Start {
                        pid: 30,
                        coalition: Some(5)
                    }
                ),
                found(2, 1, Event::Exec { pid: 30 }),
                found(3, 2, exit(30)),
                FoundEvent::Nothing,
            ],
            events
        );
        assert_eq!(3..4, reader.tick().events.clone());
    }

    #[test]
    fn a_reader_behind_the_event_log_learns_which_events_it_missed() {
        // Goal: events the log overwrote before a reader read them are missed and counted,
        // never read as later events, and they belong to ticks the ring no longer holds.
        // Method: open a reader, then publish into four slots and a log of four a tick of two
        // events, three ticks of none and two ticks of two, so the last overwrites the first
        // tick's events once that tick left the ring, and read the events, with the number the
        // reader reads next before and after, and then the ticks.
        let place = TestPlace::new("evbehind");
        let mut writer = Writer::create(&place.place, SHAPE).unwrap();
        let mut reader = Reader::open(place.lock_path()).unwrap();

        publish_events(&mut writer, 1, &[Event::Exec { pid: 1 }, exit(1)]);
        for tick in 2..=4 {
            publish_events(&mut writer, tick, &[]);
        }
        publish_events(&mut writer, 5, &[Event::Exec { pid: 5 }, exit(5)]);
        publish_events(&mut writer, 6, &[Event::Exec { pid: 6 }, exit(6)]);
        let next_before = reader.next_event();
        let events: Vec<FoundEvent> = (0..6).map(|_| reader.read_event().unwrap()).collect();
        let next_after = reader.next_event();
        let ticks: Vec<Found> = (0..6).map(|_| reader.read().unwrap()).collect();

        assert_eq!(
            vec![
                Found::Missed { first: 1, end: 3 },
                Found::Publication {
                    publication: 3,
                    tick: 3
                },
                Found::Publication {
                    publication: 4,
                    tick: 4
                },
                Found::Publication {
                    publication: 5,
                    tick: 5
                },
                Found::Publication {
                    publication: 6,
                    tick: 6
                },
                Found::Nothing,
            ],
            ticks
        );
        assert_eq!(
            vec![
                FoundEvent::Missed { first: 1, end: 3 },
                found(3, 5, Event::Exec { pid: 5 }),
                found(4, 5, exit(5)),
                found(5, 6, Event::Exec { pid: 6 }),
                found(6, 6, exit(6)),
                FoundEvent::Nothing,
            ],
            events
        );
        assert_eq!((1, 7), (next_before, next_after));
    }

    #[test]
    fn a_tick_carries_the_events_the_tracker_dropped() {
        // Goal: a reader learns how many starts, execs and exits the tracker dropped in a tick,
        // since those never reach the log.
        // Method: publish a tick that dropped one start, two execs and three exits, and read it.
        let place = TestPlace::new("dropped");
        let mut writer = Writer::create(&place.place, SHAPE).unwrap();
        let mut reader = Reader::open(place.lock_path()).unwrap();
        let dropped = Dropped {
            starts: 1,
            execs: 2,
            exits: 3,
        };

        writer.publish(&Readings {
            dropped,
            ..readings(1, &Memory::default())
        });
        reader.read().unwrap();

        assert_eq!(dropped, reader.tick().dropped);
    }

    #[test]
    fn a_new_ring_gives_its_whole_event_log_as_room() {
        // Goal: a ring that holds no tick yet lets the next publication fill its whole log.
        // Method: create a writer and read its room before it publishes.
        let place = TestPlace::new("evroomnew");
        let writer = Writer::create(&place.place, SHAPE).unwrap();

        assert_eq!(
            usize::try_from(SHAPE.event_capacity).unwrap(),
            writer.event_room()
        );
    }

    /// A ring of three slots with a log of six events.
    const SHAPE_THREE_SLOTS: Shape = Shape {
        slot_count: 3,
        event_capacity: 6,
        ..SHAPE
    };

    /// Publishes ticks from run tick 1 on, each of as many execs as `counts` gives it, with the
    /// event's number as its pid.
    fn publish_exec_ticks(writer: &mut Writer, counts: &[usize]) {
        let execs: Vec<Event> = (1..=6).map(|pid| Event::Exec { pid }).collect();
        let mut first = 0;
        for (index, &count) in counts.iter().enumerate() {
            let tick = u64::try_from(index).unwrap() + 1;
            publish_events(writer, tick, &execs[first..first + count]);
            first += count;
        }
    }

    #[test]
    fn a_ring_gives_as_room_the_events_before_one_of_its_oldest_tick() {
        // Goal: the room ends just before the first event of the oldest tick the ring holds,
        // so the next publication overwrites no event of a tick a reader can still read.
        // Method: on three slots and a log of six, publish ticks of two, two and one events,
        // which leaves one record before the oldest tick's first event, and read the room.
        let place = TestPlace::new("evroomold");
        let mut writer = Writer::create(&place.place, SHAPE_THREE_SLOTS).unwrap();

        publish_exec_ticks(&mut writer, &[2, 2, 1]);

        assert_eq!(1, writer.event_room());
    }

    #[test]
    fn a_ring_gives_back_the_room_of_a_tick_it_replaced() {
        // Goal: once a publication replaces the oldest tick, that tick's events are room.
        // Method: on three slots and a log of six, publish ticks of two, two, one and one
        // events, so the oldest tick held is the second, starting at event 3, and read the room.
        let place = TestPlace::new("evroomgone");
        let mut writer = Writer::create(&place.place, SHAPE_THREE_SLOTS).unwrap();

        publish_exec_ticks(&mut writer, &[2, 2, 1, 1]);

        assert_eq!(2, writer.event_room());
    }

    #[test]
    fn a_ring_counts_the_room_of_an_empty_tick_from_where_its_events_would_start() {
        // Goal: an oldest tick with no events bounds the room at the event after the ones
        // before it, so its emptiness never lets the room reach a held event.
        // Method: on three slots and a log of six, publish ticks of two, none, one and one
        // events, so the oldest tick held is empty and would have started at event 3.
        let place = TestPlace::new("evroomnone");
        let mut writer = Writer::create(&place.place, SHAPE_THREE_SLOTS).unwrap();

        publish_exec_ticks(&mut writer, &[2, 0, 1, 1]);

        assert_eq!(4, writer.event_room());
    }

    #[test]
    fn a_restarted_writer_gives_its_new_ring_s_whole_event_log_as_room() {
        // Goal: a restarted writer's new ring holds none of the old ring's ticks, so its whole
        // log is room although its event numbers continue the old ring's.
        // Method: fill the old ring's log to its room, restart the writer and read its room.
        let place = TestPlace::new("evroomrestart");
        let mut writer = Writer::create(&place.place, SHAPE_THREE_SLOTS).unwrap();
        publish_exec_ticks(&mut writer, &[2, 2, 2]);
        let spawns = spawns();
        drop(writer);

        let restarted = Writer::create(&place.place, SHAPE_THREE_SLOTS).unwrap();
        drop(spawns);

        assert_eq!(
            usize::try_from(SHAPE_THREE_SLOTS.event_capacity).unwrap(),
            restarted.event_room()
        );
    }

    #[test]
    #[should_panic(expected = "<= self.event_room()")]
    fn a_writer_stops_at_a_tick_of_more_events_than_its_room() {
        // Goal: no publication overwrites an event of a tick the ring holds, so a reader never
        // misses an event of a tick it can still read.
        // Method: on three slots and a log of six, publish ticks of two, two and one events,
        // which leaves room for one, then publish a tick of two.
        let place = TestPlace::new("evroomover");
        let mut writer = Writer::create(&place.place, SHAPE_THREE_SLOTS).unwrap();
        publish_exec_ticks(&mut writer, &[2, 2, 1]);

        publish_events(
            &mut writer,
            4,
            &[Event::Exec { pid: 6 }, Event::Exec { pid: 7 }],
        );
    }

    #[test]
    fn a_restarted_writer_continues_the_events_of_the_previous_ring() {
        // Goal: event numbers rise across a restart, as publication numbers do.
        // Method: publish two events, drop the writer, make another in the same place, publish
        // one event and read it.
        let place = TestPlace::new("evrestart");
        let mut first = Writer::create(&place.place, SHAPE).unwrap();
        publish_events(
            &mut first,
            1,
            &[Event::Exec { pid: 1 }, Event::Exec { pid: 2 }],
        );
        let spawns = spawns();
        drop(first);
        let mut second = Writer::create(&place.place, SHAPE).unwrap();
        drop(spawns);
        let mut reader = Reader::open(place.lock_path()).unwrap();

        publish_events(&mut second, 0, &[Event::Exec { pid: 3 }]);

        assert_eq!(
            found(3, 0, Event::Exec { pid: 3 }),
            reader.read_event().unwrap()
        );
    }

    #[test]
    fn a_waiting_reader_wakes_when_the_writer_publishes() {
        // Goal: a reader that waits for the next tick learns of it when the writer publishes,
        // rather than when its wait runs out.
        // Method: a thread opens a reader and waits up to 20 seconds on the empty ring, while
        // this thread publishes 100 milliseconds after the reader opened. The thread times its
        // wait.
        let place = TestPlace::new("wake");
        let mut writer = Writer::create(&place.place, SHAPE).unwrap();
        let opened = Barrier::new(2);

        let (waited, found) = std::thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                // A reader maps the ring into its own thread, since a mapping is not Send.
                let mut reader = Reader::open(place.lock_path()).unwrap();
                opened.wait();
                let start = Instant::now();
                reader.wait(Duration::from_secs(20)).unwrap();
                (start.elapsed(), reader.read().unwrap())
            });
            opened.wait();
            std::thread::sleep(Duration::from_millis(100));
            publish(&mut writer, 3);
            waiter.join().unwrap()
        });

        assert!(waited < Duration::from_secs(5), "waited {waited:?}");
        assert_eq!(
            Found::Publication {
                publication: 1,
                tick: 3
            },
            found
        );
    }

    #[test]
    fn a_waiting_ring_reader_wakes_when_the_writer_publishes() {
        // Goal: a reader that keeps no ticks of its own, as the viewer's store does, learns of
        // the next tick when the writer publishes, rather than when its wait runs out.
        // Method: a thread opens a ring reader and waits up to 20 seconds on the empty ring,
        // while this thread publishes 100 milliseconds after the reader opened. The thread
        // times its wait.
        let place = TestPlace::new("ring-wake");
        let mut writer = Writer::create(&place.place, SHAPE).unwrap();
        let opened = Barrier::new(2);

        let (waited, found) = std::thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                // A reader maps the ring into its own thread, since a mapping is not Send.
                let mut reader = RingReader::open(place.lock_path()).unwrap();
                let mut tick = tick_buffer(SHAPE);
                opened.wait();
                let start = Instant::now();
                reader.wait(Duration::from_secs(20)).unwrap();
                (start.elapsed(), reader.read_into(&mut tick).unwrap())
            });
            opened.wait();
            std::thread::sleep(Duration::from_millis(100));
            publish(&mut writer, 3);
            waiter.join().unwrap()
        });

        assert!(waited < Duration::from_secs(5), "waited {waited:?}");
        assert!(matches!(found, Found::Publication { publication: 1, .. }));
    }

    #[test]
    fn a_waiting_reader_returns_when_its_wait_runs_out() {
        // Goal: a reader's wait ends at its timeout when the writer publishes nothing, so a
        // reader can look for a newer ring.
        // Method: wait 200 milliseconds on an empty ring, and time the wait.
        let place = TestPlace::new("timeout");
        let _writer = Writer::create(&place.place, SHAPE).unwrap();
        let reader = Reader::open(place.lock_path()).unwrap();

        let start = Instant::now();
        reader.wait(Duration::from_millis(200)).unwrap();
        let waited = start.elapsed();

        assert!(waited >= Duration::from_millis(150), "waited {waited:?}");
        assert!(waited < Duration::from_secs(5), "waited {waited:?}");
    }

    #[test]
    fn refuses_a_second_writer_while_the_first_writes() {
        // Goal: one writer at a time, so a second collector never touches the live ring.
        // Method: make a writer, try a second in the same place, then publish with the first and
        // read what it published.
        let place = TestPlace::new("second");
        let mut writer = Writer::create(&place.place, SHAPE).unwrap();

        let second = Writer::create(&place.place, SHAPE);
        publish(&mut writer, 5);

        assert_eq!(std::io::ErrorKind::WouldBlock, second.err().unwrap().kind());
        let output = read_ring(&place, &["--publications", "1"]);
        assert_eq!(
            "publication 1 tick 5 processes 0 coalitions 0\n",
            stdout(&output)
        );
    }

    #[test]
    fn a_restarted_writer_continues_the_publications_of_the_previous_ring() {
        // Goal: publication numbers rise across a restart, so a reader tells a new ring's
        // publications from the previous ring's.
        // Method: publish three ticks, drop the writer, make another in the same place and
        // publish once, then read the new ring.
        let place = TestPlace::new("restart");
        let mut first = Writer::create(&place.place, SHAPE).unwrap();
        for tick in 1..=3 {
            publish(&mut first, tick);
        }
        let spawns = spawns();
        drop(first);
        let mut second = Writer::create(&place.place, SHAPE).unwrap();
        drop(spawns);

        publish(&mut second, 1);
        let output = read_ring(&place, &["--publications", "1"]);

        assert_eq!(
            "publication 4 tick 1 processes 0 coalitions 0\n",
            stdout(&output)
        );
    }

    #[test]
    fn a_reader_learns_that_a_restarted_writer_moved_to_a_newer_ring() {
        // Goal: a reader of a ring whose writer restarted learns that the lock file names a
        // newer ring, and reads on there from the publication after the last it read.
        // Method: read the one publication of a ring, ask whether the ring moved, restart the
        // writer and publish once, ask again, then open the newer ring and read.
        let place = TestPlace::new("moved");
        let mut first = Writer::create(&place.place, SHAPE).unwrap();
        publish(&mut first, 1);
        let mut reader = Reader::open(place.lock_path()).unwrap();
        reader.read().unwrap();
        let moved_before = reader.moved(place.lock_path()).unwrap();

        let spawns = spawns();
        drop(first);
        let mut second = Writer::create(&place.place, SHAPE).unwrap();
        drop(spawns);
        publish(&mut second, 1);
        let moved_after = reader.moved(place.lock_path()).unwrap();
        let mut newer = Reader::open(place.lock_path()).unwrap();

        assert!(!moved_before);
        assert!(moved_after);
        assert_eq!(
            Found::Publication {
                publication: 2,
                tick: 1
            },
            newer.read().unwrap()
        );
    }

    /// A ring of four slots with a log of five events, which leaves room for a tick of one
    /// event however many such ticks it holds.
    const SHAPE_FIVE_EVENTS: Shape = Shape {
        event_capacity: 5,
        ..SHAPE
    };

    #[test]
    fn a_reader_that_follows_a_restarted_writer_learns_what_it_missed_in_between() {
        // Goal: a reader that moves to the newer ring learns the publications and events the
        // new writer overwrote before the reader got there, rather than skipping them.
        // Method: read the one publication and event of a ring, restart the writer and publish
        // six ticks of one event each into its four slots and log of five, follow it, and read.
        let place = TestPlace::new("follow");
        let mut first = Writer::create(&place.place, SHAPE_FIVE_EVENTS).unwrap();
        publish_events(&mut first, 1, &[exit(1)]);
        let mut reader = Reader::open(place.lock_path()).unwrap();
        reader.read().unwrap();
        reader.read_event().unwrap();

        let spawns = spawns();
        drop(first);
        let mut second = Writer::create(&place.place, SHAPE_FIVE_EVENTS).unwrap();
        drop(spawns);
        for run_tick in 1..=6 {
            publish_events(&mut second, run_tick, &[exit(2)]);
        }
        assert!(reader.follow(place.lock_path()).unwrap());

        assert_eq!(Found::Missed { first: 2, end: 4 }, reader.read().unwrap());
        assert_eq!(
            Found::Publication {
                publication: 4,
                tick: 3
            },
            reader.read().unwrap()
        );
        assert_eq!(
            FoundEvent::Missed { first: 2, end: 3 },
            reader.read_event().unwrap()
        );
    }

    #[test]
    fn a_reader_that_slept_through_two_restarts_learns_the_ring_it_never_saw() {
        // Goal: a reader that was away while the writer restarted twice learns the
        // publications and events of the ring between, which it never opened, as missed.
        // Method: read the one tick and event of a ring, restart the writer to publish one
        // tick and event and again to publish one more, follow it, and read.
        let place = TestPlace::new("twice");
        let mut first = Writer::create(&place.place, SHAPE).unwrap();
        publish_events(&mut first, 1, &[exit(1)]);
        let mut reader = Reader::open(place.lock_path()).unwrap();
        reader.read().unwrap();
        reader.read_event().unwrap();

        let spawns = spawns();
        drop(first);
        let mut second = Writer::create(&place.place, SHAPE).unwrap();
        publish_events(&mut second, 1, &[exit(2)]);
        drop(second);
        let mut third = Writer::create(&place.place, SHAPE).unwrap();
        drop(spawns);
        publish_events(&mut third, 1, &[exit(3)]);
        assert!(reader.follow(place.lock_path()).unwrap());

        assert_eq!(Found::Missed { first: 2, end: 3 }, reader.read().unwrap());
        assert_eq!(
            FoundEvent::Missed { first: 2, end: 3 },
            reader.read_event().unwrap()
        );
    }

    #[test]
    fn a_reader_follows_a_restarted_writer_only_once_it_read_its_own_ring() {
        // Goal: a reader that finds the writer restarted reads the publications its own ring
        // still holds before it moves, and never stays on a ring the writer left.
        // Method: read a ring to its end, publish once more, restart the writer, follow, read,
        // and follow again.
        let place = TestPlace::new("drain");
        let mut first = Writer::create(&place.place, SHAPE).unwrap();
        publish(&mut first, 1);
        let mut reader = Reader::open(place.lock_path()).unwrap();
        reader.read().unwrap();
        let stays_on_its_writer = reader.follow(place.lock_path()).unwrap();
        publish(&mut first, 2);

        let spawns = spawns();
        drop(first);
        let second = Writer::create(&place.place, SHAPE).unwrap();
        drop(spawns);
        let follows_before_reading = reader.follow(place.lock_path()).unwrap();
        let found = reader.read().unwrap();
        let follows_after_reading = reader.follow(place.lock_path()).unwrap();

        assert!(!stays_on_its_writer);
        assert!(!follows_before_reading);
        assert_eq!(
            Found::Publication {
                publication: 2,
                tick: 2
            },
            found
        );
        assert!(follows_after_reading);
        drop(second);
    }

    #[test]
    fn a_reader_follows_a_restarted_writer_only_once_it_read_its_own_events() {
        // Goal: a reader that finds the writer restarted reads the events its own ring still
        // holds before it moves, rather than learning them as missed.
        // Method: read a ring's publication but not its event, restart the writer, follow,
        // read the event, and follow again.
        let place = TestPlace::new("evdrain");
        let mut first = Writer::create(&place.place, SHAPE).unwrap();
        publish_events(&mut first, 1, &[exit(1)]);
        let mut reader = Reader::open(place.lock_path()).unwrap();
        reader.read().unwrap();
        let spawns = spawns();
        drop(first);
        let second = Writer::create(&place.place, SHAPE).unwrap();
        drop(spawns);

        let follows_before_reading = reader.follow(place.lock_path()).unwrap();
        let found = reader.read_event().unwrap();
        let follows_after_reading = reader.follow(place.lock_path()).unwrap();

        assert!(!follows_before_reading);
        assert!(
            matches!(found, FoundEvent::Event { number: 1, .. }),
            "{found:?}"
        );
        assert!(follows_after_reading);
        drop(second);
    }

    #[test]
    fn a_reader_follows_a_writer_restarted_after_dying_between_a_ticks_events_and_its_slot() {
        // Goal: events a dead writer logged for a tick it never published, which no
        // publication names, do not keep a reader from following the restarted writer.
        // Method: read a ring's publication and its event, let the writer panic in the slot
        // store of a tick whose event it already logged, restart it, and follow.
        let place = TestPlace::new("orphan");
        let mut first = Writer::create(&place.place, SHAPE).unwrap();
        publish_events(&mut first, 1, &[exit(1)]);
        let mut reader = Reader::open(place.lock_path()).unwrap();
        reader.read().unwrap();
        reader.read_event().unwrap();
        let memory = Memory::default();
        let processes = [process(2), process(3)];
        let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            first.publish(&Readings {
                events: &[exit(2)],
                processes: &processes,
                ..readings(2, &memory)
            });
        }));
        let spawns = spawns();
        drop(first);
        let second = Writer::create(&place.place, SHAPE).unwrap();
        drop(spawns);

        let followed = reader.follow(place.lock_path()).unwrap();

        assert!(died.is_err());
        assert!(followed);
        drop(second);
    }

    #[test]
    fn a_reader_stays_put_when_the_ring_the_lock_file_names_is_gone() {
        // Goal: a reader that reads the lock file just before a starting writer removes the
        // ring it names looks again later, rather than failing.
        // Method: read a ring to its end, point the lock file at a ring that does not exist,
        // as a reader sees it in that moment, and follow.
        let place = TestPlace::new("gone");
        let mut writer = Writer::create(&place.place, SHAPE).unwrap();
        publish(&mut writer, 1);
        let mut reader = Reader::open(place.lock_path()).unwrap();
        reader.read().unwrap();
        let named = std::fs::read(place.lock_path()).unwrap();
        std::fs::write(place.lock_path(), place.ring_name(7).as_bytes()).unwrap();

        let followed = reader.follow(place.lock_path()).unwrap();

        std::fs::write(place.lock_path(), named).unwrap();
        assert!(!followed);
        drop(writer);
    }

    #[test]
    fn a_reader_allocates_nothing_to_follow_or_read_a_newer_ring() {
        // Goal: a reader that follows a restarted writer of the same shape allocates nothing.
        // Method: read a ring, restart the writer and publish, then count the allocator calls
        // this thread makes to follow and read the newer ring.
        let place = TestPlace::new("nalloc");
        let mut first = Writer::create(&place.place, SHAPE).unwrap();
        publish_events(&mut first, 1, &[exit(1)]);
        let mut reader = Reader::open(place.lock_path()).unwrap();
        reader.read().unwrap();
        reader.read_event().unwrap();
        let spawns = spawns();
        drop(first);
        let mut second = Writer::create(&place.place, SHAPE).unwrap();
        drop(spawns);
        publish_events(&mut second, 1, &[exit(2)]);
        let lock_path = place.lock_path().clone();
        let mut followed = false;
        let mut found = Found::Nothing;

        let calls = allocator_calls_in(|| {
            followed = reader.follow(&lock_path).unwrap();
            found = reader.read().unwrap();
            reader.read_event().unwrap();
        });

        assert!(followed);
        assert_eq!(
            Found::Publication {
                publication: 2,
                tick: 1
            },
            found
        );
        assert_eq!(0, calls);
    }

    #[test]
    fn a_reader_follows_a_ring_of_other_slot_and_event_counts() {
        // Goal: a reader follows a restarted writer whose ring holds more publications and
        // events, since its room for a tick still fits.
        // Method: read a ring, restart the writer with twice the slots and events, publish,
        // follow, and read.
        let place = TestPlace::new("bigger");
        let mut first = Writer::create(&place.place, SHAPE).unwrap();
        publish(&mut first, 1);
        let mut reader = Reader::open(place.lock_path()).unwrap();
        reader.read().unwrap();
        let spawns = spawns();
        drop(first);
        let shape = Shape {
            slot_count: 8,
            event_capacity: 8,
            ..SHAPE
        };
        let mut second = Writer::create(&place.place, shape).unwrap();
        drop(spawns);
        publish(&mut second, 1);

        let followed = reader.follow(place.lock_path()).unwrap();

        assert!(followed);
        assert_eq!(
            Found::Publication {
                publication: 2,
                tick: 1
            },
            reader.read().unwrap()
        );
    }

    #[test]
    fn a_reader_refuses_to_follow_a_ring_whose_ticks_hold_more() {
        // Goal: a reader whose room for a tick is too small for the newer ring's ticks says so,
        // without allocating, rather than growing its room mid-run or reading past it.
        // Method: read a ring, restart the writer with room for two processes, and count the
        // allocator calls this thread makes to follow.
        let place = TestPlace::new("wider");
        let mut first = Writer::create(&place.place, SHAPE).unwrap();
        publish(&mut first, 1);
        let mut reader = Reader::open(place.lock_path()).unwrap();
        reader.read().unwrap();
        let spawns = spawns();
        drop(first);
        let shape = Shape {
            process_capacity: 2,
            ..SHAPE
        };
        let second = Writer::create(&place.place, shape).unwrap();
        drop(spawns);

        let mut followed = Ok(true);
        let calls = allocator_calls_in(|| followed = reader.follow(place.lock_path()));

        assert_eq!(
            std::io::ErrorKind::Unsupported,
            followed.unwrap_err().kind()
        );
        assert_eq!(0, calls);
        drop(second);
    }

    #[test]
    fn a_reader_that_follows_a_writer_numbering_from_1_learns_what_it_missed() {
        // Goal: a reader that moves to a ring whose numbering started again learns the
        // publications the new writer overwrote before the reader got there.
        // Method: read the three publications of a ring, spoil the lock file so the next
        // writer numbers from 1, publish six ticks of one event each into its four slots and log
        // of five, follow it, and read.
        let place = TestPlace::new("renum");
        let mut first = Writer::create(&place.place, SHAPE_FIVE_EVENTS).unwrap();
        for run_tick in 1..=3 {
            publish_events(&mut first, run_tick, &[exit(1)]);
        }
        let mut reader = Reader::open(place.lock_path()).unwrap();
        for _ in 1..=3 {
            reader.read().unwrap();
            reader.read_event().unwrap();
        }

        let spawns = spawns();
        drop(first);
        place.spoil(&[b'a'; 64]);
        let mut second = Writer::create(&place.place, SHAPE_FIVE_EVENTS).unwrap();
        drop(spawns);
        for run_tick in 1..=6 {
            publish_events(&mut second, run_tick, &[exit(2)]);
        }
        assert!(reader.follow(place.lock_path()).unwrap());

        assert_eq!(Found::Missed { first: 1, end: 3 }, reader.read().unwrap());
        assert_eq!(
            Found::Publication {
                publication: 3,
                tick: 3
            },
            reader.read().unwrap()
        );
        assert_eq!(
            FoundEvent::Missed { first: 1, end: 2 },
            reader.read_event().unwrap()
        );
    }

    #[test]
    fn a_restarted_writer_keeps_the_previous_ring_and_removes_older_ones() {
        // Goal: a restart keeps the ring before it for the persister to seal, and at most two
        // rings exist.
        // Method: make and drop three writers in one place, then look for each generation.
        let place = TestPlace::new("keep");

        let spawns = spawns();
        for run_tick in 1..=3 {
            let mut writer = Writer::create(&place.place, SHAPE).unwrap();
            publish(&mut writer, run_tick);
        }
        drop(spawns);

        assert!(!place.holds(1));
        assert!(place.holds(2));
        assert!(place.holds(3));
    }

    #[test]
    fn a_restart_keeps_the_last_ring_that_holds_publications() {
        // Goal: writers that die before their first publication never cost the ring that
        // holds the last run's publications, and leave no empty ring behind but the newest.
        // Method: make a writer that publishes, then two that publish nothing, as a
        // collector failing at startup under a supervisor would, and look for each generation.
        let place = TestPlace::new("crashes");

        let spawns = spawns();
        let mut writer = Writer::create(&place.place, SHAPE).unwrap();
        publish(&mut writer, 1);
        drop(writer);
        for _ in 0..2 {
            drop(Writer::create(&place.place, SHAPE).unwrap());
        }
        drop(spawns);

        assert!(place.holds(1));
        assert!(!place.holds(2));
        assert!(place.holds(3));
    }

    #[test]
    fn a_restart_removes_the_rings_a_skipped_generation_left_behind() {
        // Goal: a ring stays removed once two newer rings exist, also where a start passed
        // over a generation another object held.
        // Method: make a writer, make an object under generation 2's name, then make three
        // more writers, which take generations 3 to 5, each publishing once, and look for
        // generations 1 and 2.
        let place = TestPlace::new("skip");
        let spawns = spawns();
        let mut writer = Writer::create(&place.place, SHAPE).unwrap();
        publish(&mut writer, 1);
        drop(writer);
        let squatter = unsafe {
            shm_open(
                place.ring_name(2).as_ptr(),
                O_RDWR | O_CREAT | O_EXCL,
                0o600,
            )
        };
        assert!(squatter >= 0);
        drop(unsafe { OwnedFd::from_raw_fd(squatter) });

        for run_tick in 2..=4 {
            let mut writer = Writer::create(&place.place, SHAPE).unwrap();
            publish(&mut writer, run_tick);
        }
        drop(spawns);

        assert!(!place.holds(1));
        assert!(!place.holds(2));
        assert!(place.holds(4));
        assert!(place.holds(5));
    }

    #[test]
    fn a_lock_file_naming_the_last_generation_is_an_error_and_not_a_crash() {
        // Goal: a lock file another program wrote never crashes the writer that reads it.
        // Method: write into the lock file the largest generation a ring name holds, whose
        // next generation makes a name past what macOS takes, then make a writer.
        let place = TestPlace::new("last");
        let named = format!("{}lastlastlast.", place.place.name_prefix);
        let name = format!("{named}{}", "9".repeat(31 - named.len()));
        std::fs::write(place.lock_path(), name).unwrap();

        let created = Writer::create(&place.place, SHAPE);

        let error = created.err().unwrap();
        assert_eq!(std::io::ErrorKind::InvalidInput, error.kind());
        // The token keeps the ring's names from other users, who may read the writer's errors.
        assert!(!error.to_string().contains("lastlastlast"), "{error}");
    }

    #[test]
    fn a_lock_file_longer_than_a_ring_name_starts_the_numbering_again() {
        // Goal: a lock file another program filled past a ring name's length is read only as
        // far as a ring name goes, and the writer numbers from 1 rather than failing.
        // Method: write a kilobyte into the lock file, then make a writer and look for its
        // first generation.
        let place = TestPlace::new("long");
        std::fs::write(place.lock_path(), [b'a'; 1024]).unwrap();

        drop(Writer::create(&place.place, SHAPE).unwrap());

        assert!(place.holds(1));
    }

    #[test]
    fn a_ring_name_that_would_leave_the_users_directory_is_refused() {
        // Goal: a ring's name never puts its lock file outside this user's directory of lock
        // files, where the writer would cut and rewrite a file it does not own.
        // Method: ask for the place of names with a slash, a parent step, a dot and nothing.
        let names = ["../x", "a/b", ".x", ""];

        let directory = scratch::directory();

        for name in names {
            assert!(Place::in_directory(directory, name).is_err(), "{name:?}");
        }
        assert!(Place::in_directory(directory, "flight-deck_2").is_ok());
    }

    #[test]
    fn a_ring_other_than_the_users_own_names_its_directory() {
        // Goal: only the user's own ring keeps its lock file in Application Support, so a run
        // on a ring of its own, a test's or a scratch recording's, leaves nothing there.
        // Method: ask for the place of another ring without a directory, of that ring in a
        // directory of this test's own, and of the user's own ring without a directory.
        let directory = scratch::directory().join(format!("fdnamed{}", std::process::id()));

        let refused = Place::named("fdnamed", None);
        let placed = Place::named("fdnamed", Some(&directory)).unwrap();
        let own = Place::named(DEFAULT_RING, None).unwrap();

        std::fs::remove_dir(&directory).unwrap();
        assert_eq!(
            std::io::ErrorKind::InvalidInput,
            refused.err().unwrap().kind()
        );
        assert_eq!(directory.join("fdnamed.lock"), placed.lock_path);
        assert_eq!(Place::for_user().unwrap().lock_path, own.lock_path);
        assert_eq!(
            Some(std::ffi::OsStr::new("flightdeck.lock")),
            own.lock_path.file_name()
        );
    }

    #[test]
    fn a_process_with_another_home_finds_its_users_lock_file() {
        // Goal: a user's place follows the user, not the environment, so a reader or a second
        // writer started with another HOME meets the same lock file.
        // Method: run this test again as a child under a HOME that holds no Library, have it
        // print the lock file of the user's own ring, and compare that with this process's.
        if std::env::var_os(HOME_CHILD).is_some() {
            println!(
                "{HOME_CHILD} {}",
                Place::for_user().unwrap().lock_path.display()
            );
            return;
        }
        let spawns = spawns();

        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::a_process_with_another_home_finds_its_users_lock_file",
                "--nocapture",
            ])
            .env(HOME_CHILD, "1")
            .env("HOME", "/var/empty")
            .output()
            .unwrap();
        drop(spawns);

        let printed = stdout(&output)
            .lines()
            .find_map(|line| line.strip_prefix(HOME_CHILD))
            .unwrap()
            .trim();
        assert_eq!(
            Place::for_user().unwrap().lock_path,
            std::path::Path::new(printed)
        );
    }

    /// Set in the child of `a_process_with_another_home_finds_its_users_lock_file`, which prints
    /// its lock file after this marker.
    const HOME_CHILD: &str = "FLIGHTDECK_HOME_CHILD";

    #[test]
    fn a_users_lock_file_lives_in_an_owner_only_directory_macos_never_cleans() {
        // Goal: the lock file the single writer holds, and readers find the ring by, is never
        // swept by dirhelper, which removes files under /var/folders and /tmp older than three
        // days, and no other user may enter its directory.
        // Method: ask for a user's place and look at its lock file's directory, against the
        // home the directory service gives this uid, since HOME may name another directory.
        let uid = unsafe { getuid() };
        let spawns = spawns();
        let entry = Command::new("dscacheutil")
            .args(["-q", "user", "-a", "uid", &uid.to_string()])
            .output()
            .unwrap();
        drop(spawns);
        let home = PathBuf::from(
            stdout(&entry)
                .lines()
                .find_map(|line| line.strip_prefix("dir: "))
                .unwrap(),
        );

        let place = Place::for_user().unwrap();

        let directory = place.lock_path.parent().unwrap();
        let metadata = std::fs::metadata(directory).unwrap();
        assert_eq!(
            home.join("Library/Application Support/Flightdeck"),
            directory
        );
        assert_eq!(uid, metadata.uid());
        assert_eq!(0o700, metadata.permissions().mode() & 0o777);
    }

    #[test]
    fn two_places_sharing_a_prefix_take_different_ring_names() {
        // Goal: two places that share a name prefix take different ring names, since each
        // writer names its rings with a token of its own rather than with the prefix alone.
        // Method: make a writer in each of two places that share a name prefix, and compare
        // the names their lock files hold.
        let first = TestPlace::new("unseen");
        let mut second = TestPlace::new("unseen2");
        second
            .place
            .name_prefix
            .clone_from(&first.place.name_prefix);

        let spawns = spawns();
        let _first_writer = Writer::create(&first.place, SHAPE).unwrap();
        let _second_writer = Writer::create(&second.place, SHAPE).unwrap();
        drop(spawns);

        let first_name = std::fs::read_to_string(first.lock_path()).unwrap();
        let second_name = std::fs::read_to_string(second.lock_path()).unwrap();
        assert_ne!(first_name, second_name);
        assert!(first_name.ends_with(".1"), "{first_name}");
        assert!(second_name.ends_with(".1"), "{second_name}");
    }

    #[test]
    fn a_writer_passes_over_a_name_it_did_not_make() {
        // Goal: an object under the next ring's name, which only a program that read the lock
        // file could know, never becomes the ring.
        // Method: make a writer and drop it, make an object under the next generation's name
        // first, then make a writer and read what it publishes.
        let place = TestPlace::new("squat");
        let spawns = spawns();
        drop(Writer::create(&place.place, SHAPE).unwrap());
        let squatter = unsafe {
            shm_open(
                place.ring_name(2).as_ptr(),
                O_RDWR | O_CREAT | O_EXCL,
                0o600,
            )
        };
        assert!(squatter >= 0);
        drop(unsafe { OwnedFd::from_raw_fd(squatter) });

        let mut writer = Writer::create(&place.place, SHAPE).unwrap();
        drop(spawns);
        publish(&mut writer, 9);
        let output = read_ring(&place, &["--publications", "1"]);

        assert!(place.holds(3));
        assert_eq!(
            "publication 1 tick 9 processes 0 coalitions 0\n",
            stdout(&output)
        );
    }

    #[test]
    fn anonymous_fallback_keeps_the_actual_prior_when_an_occupied_name_is_skipped() {
        // Goal: fallback retention preserves the last actual run, not a numeric neighbor.
        // Method: occupy generation two between anonymous runs one and three.
        use collector::recording::{Registration, private};
        let spawns = spawns();
        let place = TestPlace::new("anonoccupied");
        let refused = place.lock_path().with_extension("refused");
        drop(private::open_private_file(&refused, true).unwrap());
        let (mut first, status) = Registration::start(&refused, &place.place, SHAPE, 71)
            .unwrap()
            .into_parts();
        assert!(status.is_err());
        publish(&mut first, 17);
        drop(first);
        let squatter = unsafe {
            shm_open(
                place.ring_name(2).as_ptr(),
                O_RDWR | O_CREAT | O_EXCL,
                0o600,
            )
        };
        assert!(squatter >= 0);
        drop(unsafe { OwnedFd::from_raw_fd(squatter) });

        let (second, status) = Registration::start(&refused, &place.place, SHAPE, 81)
            .unwrap()
            .into_parts();
        drop(spawns);
        std::fs::remove_file(refused).unwrap();

        assert!(status.is_err());
        assert_eq!(3, second.generation());
        assert!(place.holds(1));
        assert!(place.holds(2));
        assert!(place.holds(3));
    }

    #[test]
    fn four_completed_runs_reclaim_old_sources_and_keep_the_latest_two_readable() {
        // Goal: orderly draining cannot orphan one shared-memory source per collector run.
        // Method: complete four real rings, then inspect old names and retained tick values.
        use collector::recording::{Registration, Registry, private};
        let place = TestPlace::new("retiredfour");
        let root = place.lock_path().with_extension("recording");
        private::create_private_dir(&root).unwrap();
        let mut names = Vec::new();
        for run in 1..=4 {
            let (mut writer, status) = Registration::start(&root, &place.place, SHAPE, run)
                .unwrap()
                .into_parts();
            status.unwrap();
            let memory = Memory {
                total_bytes: run * 1_000,
                ..Memory::default()
            };
            writer.publish(&readings(run, &memory));
            names.push(writer.name().to_owned());
            let identity = writer.identity().unwrap();
            writer.finish();
            drop(writer);
            Registry::retire(&root, &identity).unwrap();
        }
        let registry = Registry::read(&root).unwrap();
        std::fs::remove_dir_all(root).unwrap();

        assert_eq!(0, registry.evictions);
        for (index, name) in names.iter().enumerate() {
            if index < 2 {
                assert_eq!(
                    std::io::ErrorKind::NotFound,
                    RingReader::open_generation(name).err().unwrap().kind()
                );
            } else {
                let mut reader = RingReader::open_generation(name).unwrap();
                let mut tick = tick_buffer(SHAPE);
                assert!(matches!(
                    reader.read_into(&mut tick).unwrap(),
                    Found::Publication { .. }
                ));
                let run = u64::try_from(index).unwrap() + 1;
                assert_eq!(run, tick.run_tick);
                assert_eq!(run * 1_000, tick.memory.total_bytes);
            }
        }
        assert_eq!(2, registry.runs.len());
    }

    #[test]
    fn a_writer_names_its_token_in_the_lock_file_before_it_makes_a_ring() {
        // Goal: the lock file names a writer's token before its first ring is in use, so a
        // writer killed after making that ring leaves one the next writers can name.
        // Method: make a writer of a shape too large to map, which fails after it drew its
        // token, and read the name its lock file holds. No shape stops a writer before it
        // makes its ring, so the test pins that the token is named, not that it comes first.
        let place = TestPlace::new("reserve");
        let shape = Shape {
            slot_count: 1 << 24,
            process_capacity: 1 << 20,
            ..SHAPE
        };

        let created = Writer::create(&place.place, shape);

        assert!(created.is_err());
        let named = std::fs::read_to_string(place.lock_path()).unwrap();
        assert!(named.starts_with(&place.place.name_prefix), "{named}");
        assert!(named.ends_with(".0"), "{named}");
    }

    #[test]
    fn a_writer_that_fails_after_making_its_ring_removes_it() {
        // Goal: failed starts never use up the generations a writer may take, so a cause
        // that clears, such as memory too short to map a ring, leaves the next start free.
        // Method: fail one start more than the 16 generations a writer passes over, with a
        // shape too large to map, then make a writer of a shape that maps.
        let place = TestPlace::new("failed");
        let shape = Shape {
            slot_count: 1 << 24,
            process_capacity: 1 << 20,
            ..SHAPE
        };
        let spawns = spawns();
        for _ in 0..17 {
            assert!(Writer::create(&place.place, shape).is_err());
        }

        let writer = Writer::create(&place.place, SHAPE);
        drop(spawns);

        assert!(writer.is_ok(), "{:?}", writer.err());
        assert!(place.holds(1));
    }

    #[test]
    fn a_reader_takes_a_lock_file_naming_generation_0_for_one_naming_no_ring_yet() {
        // Goal: the name a writer writes before it makes its first ring sends no reader to a
        // ring that does not exist.
        // Method: read a ring to its end and follow a lock file naming generation 0 of
        // another token, then open a reader on it.
        let place = TestPlace::new("gen0");
        let mut writer = Writer::create(&place.place, SHAPE).unwrap();
        publish(&mut writer, 1);
        let mut reader = Reader::open(place.lock_path()).unwrap();
        reader.read().unwrap();
        place.name_token("reservedabcd");

        let moved = reader.moved(place.lock_path()).unwrap();
        let followed = reader.follow(place.lock_path()).unwrap();
        let opened = Reader::open(place.lock_path());

        assert!(!moved);
        assert!(!followed);
        assert_eq!(std::io::ErrorKind::NotFound, opened.err().unwrap().kind());
        drop(writer);
    }

    #[test]
    fn a_lock_file_naming_a_token_of_capitals_starts_the_numbering_again() {
        // Goal: a writer takes a token only from the letters it draws tokens from, so a lock
        // file another program wrote never chooses the names of the rings.
        // Method: name a token of capitals in the lock file, then make a writer and read the
        // name its lock file holds.
        let place = TestPlace::new("caps");
        place.name_token("CAPITALSCAPI");

        drop(Writer::create(&place.place, SHAPE).unwrap());

        let named = std::fs::read_to_string(place.lock_path()).unwrap();
        assert!(!named.contains("CAPITALSCAPI"), "{named}");
        assert!(named.ends_with(".1"), "{named}");
        assert!(place.holds(1));
    }

    #[test]
    fn a_lock_file_naming_a_generation_with_a_leading_zero_starts_the_numbering_again() {
        // Goal: a writer reads a generation only as a writer writes it, so it never takes a
        // lock file naming one ring for the name of another.
        // Method: make a writer and drop it, write its generation with a leading zero into
        // the lock file, then make a writer and read the name its lock file holds.
        let place = TestPlace::new("leading");
        let spawns = spawns();
        drop(Writer::create(&place.place, SHAPE).unwrap());
        let token_first = place.token_named().unwrap();
        place.spoil(format!("{token_first}.01").as_bytes());

        drop(Writer::create(&place.place, SHAPE).unwrap());
        drop(spawns);

        let named = std::fs::read_to_string(place.lock_path()).unwrap();
        assert!(!named.starts_with(&token_first), "{named}");
        assert!(named.ends_with(".1"), "{named}");
    }

    #[test]
    fn only_the_writers_user_reads_the_ring_and_nobody_writes_it() {
        // Goal: only the writer's user may read the ring, and no process opens it to write,
        // the writer's own user's included. another_user_cannot_open_the_ring opens it as a
        // second user where one is reachable.
        // Method: make a writer, read the ring's owner and mode, and open it to write.
        let place = TestPlace::new("mode");
        let _writer = Writer::create(&place.place, SHAPE).unwrap();

        let ring = File::from(place.open_named(O_RDONLY).unwrap())
            .metadata()
            .unwrap();
        let lock = std::fs::metadata(place.lock_path()).unwrap();

        assert_eq!(unsafe { getuid() }, ring.uid());
        assert_eq!(0o400, ring.mode() & 0o777);
        assert_eq!(Err(EACCES), place.open_named(O_RDWR).map(drop));
        assert_eq!(0o600, lock.permissions().mode() & 0o777);
    }

    #[test]
    #[ignore = "runs a process as nobody through sudo without a password, which CI's runner allows"]
    fn another_user_cannot_open_the_ring() {
        // Goal: a process of another user is refused the ring, and it is the ring's mode that
        // refuses it.
        // Method: make a writer, copy the ring_open binary where every user may run it, since
        // nobody may be unable to enter the build's directory, and open the ring with it as
        // this user and as nobody.
        let place = TestPlace::new("other");
        let _writer = Writer::create(&place.place, SHAPE).unwrap();
        let name = std::fs::read_to_string(place.lock_path()).unwrap();
        // In /tmp rather than the test process's directory, which no other user may enter.
        let directory = Shared::made(&format!("/tmp/flightdeck-other-{}", std::process::id()));
        let ring_open = directory.0.join("ring_open");
        std::fs::copy(env!("CARGO_BIN_EXE_ring_open"), &ring_open).unwrap();
        std::fs::set_permissions(&ring_open, std::fs::Permissions::from_mode(0o755)).unwrap();

        let spawns = spawns();
        let own = Command::new(&ring_open)
            .args(["--name", &name])
            .output()
            .unwrap();
        let other = Command::new("sudo")
            .args(["-n", "-u", "nobody"])
            .arg(&ring_open)
            .args(["--name", &name])
            .output()
            .unwrap();
        drop(spawns);

        drop(directory);
        assert_eq!("opened\n", stdout(&own));
        assert_eq!(format!("refused with errno {EACCES}\n"), stdout(&other));
    }

    /// A directory every user may enter, removed when dropped, whether the test passed or not.
    struct Shared(PathBuf);

    impl Shared {
        fn made(path: &str) -> Self {
            let directory = Self(PathBuf::from(path));
            std::fs::create_dir(&directory.0).unwrap();
            std::fs::set_permissions(&directory.0, std::fs::Permissions::from_mode(0o755)).unwrap();
            directory
        }
    }

    impl Drop for Shared {
        fn drop(&mut self) {
            let removed = std::fs::remove_dir_all(&self.0);
            if std::thread::panicking() {
                if let Err(error) = removed {
                    eprintln!("{} stayed: {error}", self.0.display());
                }
                return;
            }
            removed.unwrap();
        }
    }

    #[test]
    fn a_reader_cannot_map_the_ring_to_write() {
        // Goal: a reader cannot write the ring through its own mapping.
        // Method: open the ring as a reader does, then map it writable, and map it read-only
        // and ask for write access to the mapping.
        let place = TestPlace::new("rdonly");
        let _writer = Writer::create(&place.place, SHAPE).unwrap();
        let object = place.open_named(O_RDONLY).unwrap();
        let map = |protection| unsafe {
            mmap(
                std::ptr::null_mut(),
                4096,
                protection,
                MAP_SHARED,
                object.as_raw_fd(),
                0,
            )
        };

        let writable = map(PROT_READ | PROT_WRITE);
        let writable_error = std::io::Error::last_os_error().raw_os_error();
        let readable = map(PROT_READ);
        let protect = unsafe { mprotect(readable, 4096, PROT_READ | PROT_WRITE) };
        let protect_error = std::io::Error::last_os_error().raw_os_error();

        assert_eq!(usize::MAX, writable.addr());
        assert_eq!(Some(EPERM), writable_error);
        assert_ne!(usize::MAX, readable.addr());
        assert_eq!(-1, protect);
        assert_eq!(Some(EACCES), protect_error);
        assert_eq!(0, unsafe { munmap(readable, 4096) });
    }

    #[test]
    fn a_reader_refuses_a_ring_that_anyone_may_write() {
        // Goal: a reader never takes an object for the ring that its mode would let another
        // process have written.
        // Method: write the name of an object of mode 600 into a lock file, then open a reader.
        let place = TestPlace::new("refuse");
        place.name_token("refusedrefus");
        let name = place.ring_name(1);
        let object = unsafe { shm_open(name.as_ptr(), O_RDWR | O_CREAT | O_EXCL, 0o600) };
        assert!(object >= 0);
        drop(unsafe { OwnedFd::from_raw_fd(object) });
        std::fs::write(place.lock_path(), name.as_bytes()).unwrap();

        let opened = Reader::open(place.lock_path());

        assert_eq!(
            std::io::ErrorKind::PermissionDenied,
            opened.err().unwrap().kind()
        );
    }

    #[test]
    fn a_reader_never_returns_a_tick_the_writer_overwrote_during_the_copy() {
        // Goal: a slot the writer rewrites while a reader copies it is dropped, never returned
        // with words of two ticks.
        // Method: a thread publishes ticks as fast as it can into two slots, each tick's
        // processes all carrying the tick's number, while this thread reads until it has read
        // many ticks, checking every process of every tick it read. Whether the writer rewrites
        // a slot during a copy depends on how the two threads are paced, so the test asserts
        // nothing about misses, and drops_a_slot_its_writer_rewrote_during_the_load in the ring
        // module holds that rule at any pace.
        const PROCESSES: usize = 64;
        const READS: u64 = 200;
        // A bound on the reads keeps a broken copy from hanging the test: the reader gives up
        // after this many tries rather than waiting forever for a whole tick.
        const ATTEMPTS: u64 = 10_000_000;
        let place = TestPlace::new("torn");
        let shape = Shape {
            slot_count: 2,
            process_capacity: 64,
            ..SHAPE
        };
        let done = std::sync::atomic::AtomicBool::new(false);
        let (created, writer_created) = std::sync::mpsc::channel();

        let read = std::thread::scope(|scope| {
            scope.spawn(|| {
                // A writer maps the ring into its own thread, since a mapping is not Send.
                let mut writer = Writer::create(&place.place, shape).unwrap();
                created.send(()).unwrap();
                let memory = Memory::default();
                let mut run_tick = 0;
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    run_tick += 1;
                    let processes = [process(i32::try_from(run_tick).unwrap()); PROCESSES];
                    writer.publish(&Readings {
                        processes: &processes,
                        ..readings(run_tick, &memory)
                    });
                    // A writer that never pauses rewrites a slot faster than a reader copies
                    // it, and the reader then never finishes a copy.
                    std::thread::yield_now();
                }
            });
            writer_created.recv().unwrap();
            // The guard stops the writer when this thread leaves the scope, a failed assertion
            // included, so a failure ends the test instead of leaving the writer running.
            let _stop = StopOnDrop(&done);
            let mut reader = Reader::open(place.lock_path()).unwrap();
            let mut read = 0;
            for _ in 0..ATTEMPTS {
                if read == READS {
                    break;
                }

                match reader.read().unwrap() {
                    Found::Publication { tick, .. } => {
                        read += 1;
                        for process in &reader.tick().processes {
                            assert_eq!(i64::from(process.pid), i64::try_from(tick).unwrap());
                        }
                    }
                    Found::Missed { .. } => {}
                    // Spinning could spend the attempts before a busy machine runs the writer.
                    Found::Nothing => std::thread::yield_now(),
                }
            }
            read
        });

        assert_eq!(READS, read);
    }

    /// Stops a writer thread when dropped, so a test that fails still ends.
    struct StopOnDrop<'flag>(&'flag std::sync::atomic::AtomicBool);

    impl Drop for StopOnDrop<'_> {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}
