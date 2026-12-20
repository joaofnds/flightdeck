use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use recording_files::open_file::{
    Appended, DecodedFile, OpenFileReader, OpenFileWriter, OpenHeader,
};
use recording_files::second::EventKind;

use super::*;
use crate::identity::{ProcessCreation, ProgramReference};
use crate::test_process::OwnedChild;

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
    // join the follower, then check the next sweep and the child's start on disk.
    let name = format!("held-write-{}", std::process::id());
    let program = scratch::directory().join(&name);
    unique_program(&program);
    let timebase = Timebase::read().unwrap();
    let (mut collector, _) = Collector::new_with_identity(timebase).unwrap();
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
