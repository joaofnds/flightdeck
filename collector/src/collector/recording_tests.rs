use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use recording_files::open_file::{
    Appended, DecodedFile, OpenFileReader, OpenFileWriter, OpenHeader, Programs,
};
use recording_files::second::EventKind;

use super::*;
use crate::identity::{ProcessCreation, ProcessIdentity, ProgramReference};
use crate::test_process::OwnedChild;
use crate::tracker::stream::{self, Blocks};

#[test]
fn a_quiet_tick_returns_burst_pages_and_the_next_burst_refills_the_same_buffers() {
    // Stop native discovery, then compare every event and identity with the stream.
    // Ask macOS about the last page of each list across the same three cuts.
    const BLOCKS: usize = 8;
    let (capture, mut blocks) = stream::channel(BLOCKS).unwrap();
    let (mut collector, _) =
        Collector::new_with_event_stream(Timebase::read().unwrap(), capture).unwrap();
    collector.stop_following().unwrap();
    let mut meter = Meter::default();
    collector.read_inner_events(&mut meter).unwrap();
    // Native startup can itself overflow the inline sample. Empty its blocks
    // before comparing the controlled intervals, which all fit.
    let mut through = collector.event_interval().unwrap().through;
    for _ in 0..BLOCKS {
        if blocks.try_read(|_, _| ()).unwrap().is_none() {
            break;
        }
    }
    let mut pages = [0; 3];

    let calls = crate::allocator_count::allocator_calls_in(|| {
        for (tick, count) in [EVENTS_PER_TICK_MAX, 3, EVENTS_PER_TICK_MAX]
            .into_iter()
            .enumerate()
        {
            {
                let mut tracking = collector.follower.acquire().unwrap();
                tracking
                    .tracker
                    .replay_history_burst(crate::u64_from_usize(tick), crate::u64_from_usize(count))
                    .unwrap();
                if tick == 0 {
                    pages[0] = last_address(tracking.tracker.observations());
                } else if count == EVENTS_PER_TICK_MAX {
                    assert_eq!(pages[0], last_address(tracking.tracker.observations()));
                }
            }
            collector.read_inner_events(&mut meter).unwrap();
            assert_eq!(collector.events().len(), count);
            through = check_stream(&collector, &mut blocks, through);
            if tick == 0 {
                pages[1] = last_address(collector.events());
                pages[2] = last_address(collector.event_identities());
            }
            assert_eq!(pages.map(page_charged), [count == EVENTS_PER_TICK_MAX; 3]);
        }
    });

    assert_eq!(calls, 0);
    assert_eq!(pages[1], last_address(collector.events()));
    assert_eq!(pages[2], last_address(collector.event_identities()));
}

fn last_address<T>(values: &[T]) -> usize {
    std::ptr::from_ref(values.last().unwrap()).addr()
}

fn page_charged(address: usize) -> bool {
    // <mach/vm_statistics.h> and <mach/mach_vm.h> of the macOS SDK.
    const PRESENT: i32 = 0x0001;
    const PAGED_OUT: i32 = 0x0010;
    const REUSABLE: i32 = 0x0800;
    unsafe extern "C" {
        static mach_task_self_: u32;
        fn mach_vm_page_query(
            task: u32,
            address: u64,
            disposition: *mut i32,
            references: *mut i32,
        ) -> i32;
    }
    let mut flags = 0;
    let mut references = 0;
    // SAFETY: the kernel reads our own page state into the two supplied integers.
    let result = unsafe {
        mach_vm_page_query(
            mach_task_self_,
            u64::try_from(address).unwrap(),
            &raw mut flags,
            &raw mut references,
        )
    };
    assert_eq!(result, 0);
    flags & (PRESENT | PAGED_OUT) != 0 && flags & REUSABLE == 0
}

#[test]
fn the_journal_can_read_a_program_while_the_sampler_waits() {
    // Goal: a writer resolving a name can recycle blocks before the next tick.
    // Method: hold the blocking call until the writer has read an enrolled name.
    let timebase = Timebase::read().unwrap();
    let (capture, _blocks) = stream::channel(8).unwrap();
    let (mut collector, _) = Collector::new_with_event_stream(timebase, capture).unwrap();
    let name = crate::identity::ProgramBytes {
        executable_name: b"journal-reader",
        app_path: None,
    };
    let mut entry = None;
    {
        let mut tracking = collector.follower.acquire().unwrap();
        let dictionary = tracking.dictionary.as_mut().unwrap();
        dictionary.intern_program(&name, &mut entry).unwrap();
    }
    let number = entry.unwrap().number();
    let programs = collector.shared_programs();
    let (ready, start) = std::sync::mpsc::sync_channel(0);
    let (finished, reply) = std::sync::mpsc::sync_channel(1);
    let writer = std::thread::spawn(move || {
        start.recv().unwrap();
        programs.with_program(number, |program| {
            assert_eq!(program.executable_name, b"journal-reader");
        });
        finished.send(()).unwrap();
    });
    crate::tracker::tests::BEFORE_WAIT.set(Some(Box::new(move |_| {
        ready.send(()).unwrap();
        reply.recv_timeout(Duration::from_secs(2)).unwrap();
    })));

    let mut meter = Meter::default();
    let deadline = crate::clock::now() + timebase.ticks(20_000_000).unwrap();
    collector
        .wait_until(deadline, EVENTS_PER_TICK_MAX, &mut meter)
        .unwrap();

    assert!(crate::clock::now() >= deadline);
    assert!(crate::tracker::tests::BEFORE_WAIT.take().is_none());
    writer.join().unwrap();
    let calls = crate::allocator_count::allocator_calls_in(|| {
        collector
            .wait_until(crate::clock::now(), EVENTS_PER_TICK_MAX, &mut meter)
            .unwrap();
    });
    assert_eq!(calls, 0);
}

#[test]
fn the_final_wait_takes_process_notices_after_discovery_joins() {
    // Goal: a final wait with events to drain still discovers short-lived children.
    // Method: check which queue receives the deadline after the follower stops.
    use std::os::fd::AsRawFd;
    let timebase = Timebase::read().unwrap();
    let (capture, _blocks) = stream::channel(8).unwrap();
    let (mut collector, _) = Collector::new_with_event_stream(timebase, capture).unwrap();
    collector.stop_following().unwrap();
    let queue = collector
        .follower
        .acquire()
        .unwrap()
        .tracker
        .queue()
        .as_raw_fd();
    crate::tracker::tests::BEFORE_WAIT.set(Some(Box::new(move |waiting| {
        assert_eq!(waiting, queue);
    })));

    collector
        .wait_until(
            crate::clock::now(),
            EVENTS_PER_TICK_MAX,
            &mut Meter::default(),
        )
        .unwrap();

    assert!(crate::tracker::tests::BEFORE_WAIT.take().is_none());
}

/// No process from the first sweep can keep this program's name alive for the test.
fn unique_program(path: &Path) {
    std::fs::copy("/bin/cat", path).unwrap();
    let signed = Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-"])
        .arg(path)
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(signed.success());
}

/// The file stalls on the first write after its header until a child has started and exited.
struct HeldWrite<'run> {
    follower: &'run Follower,
    program: &'run Path,
    file: File,
    child: Option<(i32, ProcessCreation)>,
}

impl Write for HeldWrite<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.child.is_none() {
            let mut child = self
                .follower
                .after_exec(|| OwnedChild::spawn(Command::new(self.program).stdin(Stdio::piped())));
            let pid = child.child.id().cast_signed();
            let mut expected = Err(programs::CreationError::NotRead);
            programs::read_creation(pid, false, &mut expected);
            self.follower.wait_for_start(pid);
            drop(child.child.stdin.take());
            assert!(child.wait(Duration::from_secs(10)).success());
            self.child = Some((pid, expected.unwrap()));
        }
        self.file.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

const HEADER: OpenHeader<'static> = OpenHeader {
    run: [3; 16],
    part: 0,
    wall_minute: 0,
    boot: 1,
    retention_offset_ns: 0,
    facts: &[],
};

#[test]
fn the_next_tick_keeps_one_named_start_for_a_child_reaped_during_a_write() {
    // Goal: disk latency cannot hide a child, even across a program reclaim.
    // Method: stall tick one's write for a child's entire life. Reclaim at the first part,
    // join the follower, then match the stream to both samples and check the start on disk.
    let name = format!("held-write-{}", std::process::id());
    let program = scratch::directory().join(&name);
    unique_program(&program);
    let timebase = Timebase::read().unwrap();
    let (capture, mut blocks) = stream::channel(8).unwrap();
    let (mut collector, _) = Collector::new_with_event_stream(timebase, capture).unwrap();
    let mut through = 0;
    let mut meter = Meter::default();
    let mut readings = SecondFill::new(&collector, processes::own_pid().unwrap());
    let mut second = Second::new();
    let mut writer = OpenFileWriter::new();
    let path = scratch::directory().join("held-write.open");
    let mut file = File::create_new(&path).unwrap();
    writer.begin(&HEADER, &mut file).unwrap();
    let mut child = None;

    for tick in 1..=2 {
        let mut times = crate::recording::observation_times(timebase).unwrap();
        times.wall_ns = tick * 1_000_000_000;
        collector.read(&mut meter).unwrap();
        through = check_stream(&collector, &mut blocks, through);
        if tick == 2 {
            assert!(
                !collector.identities.observations().is_empty(),
                "the last sweep lost its identities"
            );
        }
        collector.prepare_process_gpu();
        readings.fill(
            &mut second,
            &collector,
            tick,
            &times,
            ProgramReference::number,
        );
        let mut sink = HeldWrite {
            follower: &collector.follower,
            program: &program,
            file,
            child,
        };
        let appended = writer
            .append_from(&second, collector.programs().unwrap(), &mut sink)
            .unwrap();
        assert!(matches!(appended, Appended::Written));
        file = sink.file;
        child = sink.child;
        if tick == 1 {
            // The child was named after the cut. Its unread block must pin that name
            // even after a reclaim clears the temporary mark on new entries.
            collector.reclaim_programs(&second, &readings).unwrap();
            collector.reclaim_programs(&second, &readings).unwrap();
            assert!(!collector.finish_when_drained().unwrap());
        }
    }

    assert!(collector.finish_when_drained().unwrap());
    drop(file);
    let file = File::open(path).unwrap();
    let mut decoded = DecodedFile::new();
    let recovered = OpenFileReader::new().read(&file, &mut decoded);
    assert!(!recovered.stopped_early);
    assert_eq!(decoded.seconds.len(), 2);
    check_child(&decoded, child.unwrap(), name.as_bytes());
}

fn check_stream(collector: &Collector, blocks: &mut Blocks, before: u64) -> u64 {
    let interval = collector.event_interval().unwrap();
    assert_eq!(interval.before, before);
    assert_eq!(interval.dropped_starts, 0);
    assert_eq!(interval.dropped_execs, 0);
    assert_eq!(interval.dropped_exits, 0);

    let swept = collector.swept_chunks();
    assert_eq!(collector.stream_sweep().len(), swept.len());
    for (&(pid, through), chunk) in collector.stream_sweep().iter().zip(swept) {
        assert_eq!(pid, chunk.last_pid);
        assert_eq!(
            through,
            before + crate::u64_from_usize(chunk.events_admitted)
        );
    }

    let events = collector.events();
    let identities = collector.event_identities();
    assert_eq!(
        interval.through,
        before + crate::u64_from_usize(events.len())
    );

    let mut index = 0;
    for _ in 0..events.len() {
        if index == events.len() {
            break;
        }

        blocks
            .try_read(|first, records| {
                assert_eq!(first, before + crate::u64_from_usize(index) + 1);
                records
                    .visit(|observation| {
                        assert_eq!(observation.event, events[index]);
                        assert_eq!(observation.identity, identities[index]);
                        index += 1;
                    })
                    .unwrap();
            })
            .unwrap()
            .expect("the sample's events must be available when the read returns");
    }

    assert_eq!(index, events.len());
    interval.through
}

#[test]
fn a_recording_names_the_coalition_of_the_kernel_and_leaves_its_own_to_its_processes() {
    // Goal: a second names the program of a coalition whose processes macOS refuses to read,
    // before and after the dictionary reclaims, and holds none of one it read a process of.
    // Method: record two ticks with a reclaim between them. launchd's coalition holds only
    // launchd and the kernel, and this test process reads its own.
    let timebase = Timebase::read().unwrap();
    let (mut collector, _) = Collector::new_with_identity(timebase).unwrap();
    let own = processes::own_pid().unwrap();
    let coalitions = [1, own].map(|pid| coalitions::coalition_of(pid).unwrap().unwrap());
    let mut readings = SecondFill::new(&collector, own);
    let mut second = Second::new();
    let mut tick_of = |collector: &mut Collector, tick| {
        let times = crate::recording::observation_times(timebase).unwrap();
        collector.read(&mut Meter::default()).unwrap();
        readings.fill(
            &mut second,
            collector,
            tick,
            &times,
            ProgramReference::number,
        );
        collector.reclaim_programs(&second, &readings).unwrap();
        coalitions.map(|coalition| {
            let mut rows = second.coalitions.iter();
            let row = rows.find(|row| row.coalition == coalition)?;
            let programs = collector.programs().unwrap();
            Some(programs.with_program(row.program, |program| program.executable_name.to_vec()))
        })
    };

    let first = tick_of(&mut collector, 1);
    let second = tick_of(&mut collector, 2);

    let expected = [Some(b"kernel_task".to_vec()), None];
    assert_eq!(first, expected);
    assert_eq!(second, expected);
}

#[test]
fn a_recording_names_what_started_each_process_before_and_after_a_reclaim() {
    // Goal: every row of a second says who started its process where the Mac can tell, and
    // a process counts for the same App as what it starts.
    // Method: record two ticks of a child of this test with a reclaim between them.
    let timebase = Timebase::read().unwrap();
    let child = OwnedChild::spawn(Command::new("/bin/sleep").arg("60"));
    let pids = [
        processes::own_pid().unwrap(),
        child.child.id().cast_signed(),
    ];
    let (mut collector, _) = Collector::new_with_identity(timebase).unwrap();
    let mut readings = SecondFill::new(&collector, pids[0]);
    let mut second = Second::new();

    let named = [1, 2].map(|tick| {
        let times = crate::recording::observation_times(timebase).unwrap();
        collector.read(&mut Meter::default()).unwrap();
        readings.fill(
            &mut second,
            &collector,
            tick,
            &times,
            ProgramReference::number,
        );
        collector.reclaim_programs(&second, &readings).unwrap();
        assert_eq!(second.starters.len(), second.processes.len());
        let programs = collector.programs().unwrap();
        pids.map(|pid| {
            let mut rows = second.processes.iter().zip(&second.starters);
            let (_, &starter) = rows.find(|(row, _)| row.identity.pid == pid)?;
            Some(programs.with_program(starter, |program| program.executable_name.to_vec()))
        })
    });

    let [[own, started], after] = &named;
    assert!(own.as_ref().is_some_and(|name| !name.is_empty()));
    assert_eq!(started, own);
    assert_eq!(after, &named[0]);
}

#[test]
fn a_coalition_is_named_again_after_a_reclaim_gave_its_program_s_number_away() {
    // Goal: a number the dictionary freed never names a coalition again.
    // Method: name launchd's coalition, which holds only launchd and the kernel, then reclaim
    // twice with a second and a history that name nothing, which frees every program.
    let (mut collector, _) = Collector::new_with_identity(Timebase::read().unwrap()).unwrap();
    let launchd = coalitions::coalition_of(1).unwrap().unwrap();
    collector.read(&mut Meter::default()).unwrap();
    assert!(collector.coalition_program(launchd).is_some());
    for _reclaim in 0..2 {
        let history = SecondFill::new(&collector, processes::own_pid().unwrap());
        collector
            .reclaim_programs(&Second::new(), &history)
            .unwrap();
    }

    collector.read(&mut Meter::default()).unwrap();

    let program = collector.coalition_program(launchd).unwrap().number();
    let programs = collector.programs().unwrap();
    let name = programs.with_program(program, |program| program.executable_name.to_vec());
    assert_eq!(name, b"kernel_task");
}

#[test]
fn a_process_is_named_again_after_a_reclaim_gave_its_program_s_number_away() {
    // Goal: a number the dictionary freed never names a process that runs the same program on.
    // Method: read every process until its program is kept, then reclaim twice with a second and a
    // history that name nothing, which frees all but a few programs, and read them once more.
    let own = processes::own_pid().unwrap();
    let (mut collector, _) = Collector::new_with_identity(Timebase::read().unwrap()).unwrap();
    for _read in 0..3 {
        collector.read(&mut Meter::default()).unwrap();
    }
    let before = names_of(&collector);
    for _reclaim in 0..2 {
        let history = SecondFill::new(&collector, own);
        collector
            .reclaim_programs(&Second::new(), &history)
            .unwrap();
    }

    collector.read(&mut Meter::default()).unwrap();

    let after = names_of(&collector);
    let mut own_names = after.iter().filter(|((pid, _), _)| *pid == own);
    let executable = std::env::current_exe().unwrap();
    let own_name = executable.file_name().unwrap().as_encoded_bytes();
    assert_eq!(own_names.next().unwrap().1, own_name);
    for (process, name) in &after {
        let was = before.iter().find(|(earlier, _)| earlier == process);
        assert!(was.is_none_or(|(_, was)| was == name));
    }
}

/// The processes the last read named, by pid and creation, each with its executable's name.
fn names_of(collector: &Collector) -> Vec<((i32, ProcessCreation), Vec<u8>)> {
    let programs = collector.programs().unwrap();
    let observations = collector.identities.observations().iter();
    let names = observations.filter_map(|observed| {
        let ProcessIdentity::Measured { creation, program } = observed.identity else {
            return None;
        };
        let name =
            programs.with_program(program.number(), |program| program.executable_name.to_vec());
        Some(((observed.pid, creation), name))
    });
    names.collect()
}

fn check_child(decoded: &DecodedFile, (pid, expected): (i32, ProcessCreation), executable: &[u8]) {
    let start = EventKind::Start { coalition: 0 }.code();
    let mut starts = decoded.events.iter().enumerate().filter(|(_, event)| {
        let process = &decoded.tables.processes[crate::usize_from_u32(event.process)];
        event.kind == start && process.identity.pid == pid
    });
    let (index, event) = starts.next().expect("missing start on disk");
    assert!(starts.next().is_none());
    assert!(
        decoded.seconds[1]
            .events
            .contains(&u32::try_from(index).unwrap())
    );
    let process = &decoded.tables.processes[crate::usize_from_u32(event.process)];
    assert_eq!(process.identity.unique_id, expected.unique_id);
    assert_eq!(process.identity.pid_version, expected.pid_version);
    let program = &decoded.tables.programs[crate::usize_from_u32(process.program.unwrap())];
    let name = &program.executable_name;
    let range = crate::usize_from_u32(name.start)..crate::usize_from_u32(name.end);
    assert_eq!(&decoded.tables.program_text[range], executable);
}
