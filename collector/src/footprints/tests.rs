use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::*;
use crate::allocator_count::allocator_calls_in;
use crate::identity::{IdentityUnavailable, ProcessIdentity};

const PROCESS_LIMIT: usize = 4;
const SECOND_NS: u64 = 1_000_000_000;

/// What the program prints above its rows.
const HEADING: &str = "\
Processes: 683 total, 4 running, 679 sleeping, 4304 threads 
2026/12/29 10:45:55
PhysMem: 46G used (5198M wired, 1971M compressor), 1306M unused.

PID    MEM  
";

/// A program that prints what a test gives it, one entry a run, a few bytes at a read.
#[derive(Default)]
struct FakeProgram {
    /// What each run to come prints and how it ends.
    runs: VecDeque<FakeRun>,
    running: Option<FakeRun>,
    /// What the pipe still holds.
    printed: VecDeque<u8>,
    starts: u32,
    stops: u32,
    wait_error: Option<Error>,
}

struct FakeRun {
    output: String,
    /// The status it ends with, none for one that ends only when stopped.
    status: Option<i32>,
}

/// The CPU time each run takes.
const RUN_CPU_NS: u64 = 350_000_000;

#[derive(Clone, Default)]
struct Shared(Rc<RefCell<FakeProgram>>);

impl ListingProgram for Shared {
    fn start(&mut self) -> Result<(), Error> {
        let mut program = self.0.borrow_mut();
        assert!(program.running.is_none());
        let run = program.runs.pop_front().ok_or(Error::Start(2))?;
        program.printed.extend(run.output.bytes());
        program.starts += 1;
        program.running = Some(run);
        Ok(())
    }

    fn ended(&mut self) -> Result<Option<Finished>, Error> {
        let mut program = self.0.borrow_mut();
        if let Some(error) = program.wait_error.take() {
            return Err(error);
        }
        let status = program.running.as_ref().and_then(|run| run.status);
        if status.is_some() {
            program.running = None;
        }
        Ok(status.map(|status| Finished {
            cpu_ns: RUN_CPU_NS,
            status,
        }))
    }

    fn read(&mut self, room: &mut [u8]) -> Result<usize, Error> {
        let mut program = self.0.borrow_mut();
        let length = program.printed.len().min(room.len()).min(7);
        for (to, from) in room.iter_mut().zip(program.printed.drain(..length)) {
            *to = from;
        }
        Ok(length)
    }

    fn stop(&mut self) -> Result<(), Error> {
        let mut program = self.0.borrow_mut();
        program.stops += 1;
        if let Some(run) = &mut program.running {
            run.status = Some(9);
        }
        Ok(())
    }
}

/// A Mac whose program prints the listings a test gives it.
struct Mac {
    program: Shared,
    footprints: Footprints,
}

impl Mac {
    fn new() -> Self {
        let program = Shared::default();
        let footprints = Footprints::from_program(Box::new(program.clone()), PROCESS_LIMIT);
        Self {
            program,
            footprints,
        }
    }

    /// Has the program's next run print `output` and end with `status`, or never where none.
    fn prints(&self, output: &str, status: Option<i32>) {
        self.program.0.borrow_mut().runs.push_back(FakeRun {
            output: output.to_owned(),
            status,
        });
    }

    fn lists(&self, rows: &str) {
        self.prints(&format!("{HEADING}{rows}"), Some(0));
    }

    /// Refreshes at `second` with `swept` swept.
    fn refresh(&mut self, second: u64, swept: &[IdentityObservation]) -> Result<(), Error> {
        self.footprints.refresh(second * SECOND_NS, swept)
    }

    fn footprint(&self, process: &IdentityObservation) -> Option<u64> {
        let creation = *process.creation().unwrap();
        self.footprints.of(process.pid, creation)
    }

    fn starts(&self) -> u32 {
        self.program.0.borrow().starts
    }

    fn stops(&self) -> u32 {
        self.program.0.borrow().stops
    }
}

/// A process macOS refuses, the first at its pid.
fn refused(pid: i32) -> IdentityObservation {
    refused_as(pid, u64::try_from(pid).unwrap(), 1)
}

fn refused_as(pid: i32, unique_id: u64, pid_version: i32) -> IdentityObservation {
    IdentityObservation {
        pid,
        usage: UsageAvailability::Refused,
        identity: ProcessIdentity::Unavailable {
            creation: Some(ProcessCreation {
                unique_id,
                pid_version,
            }),
            reason: IdentityUnavailable::Refused,
        },
    }
}

#[test]
fn the_cpu_trial_skips_cuts_until_the_listing_is_reaped() {
    // A listing may already have spent CPU that is absent from the reaped total.
    let mut mac = Mac::new();
    mac.lists("9  1G\n");
    let swept = [refused(9)];

    mac.refresh(1, &swept).unwrap();
    assert_eq!(
        crate::benchmark::reaped_at_cut(Some(&mac.footprints)).unwrap(),
        None
    );
    mac.refresh(2, &swept).unwrap();
    assert!(
        crate::benchmark::reaped_at_cut(Some(&mac.footprints))
            .unwrap()
            .is_some()
    );
}

#[test]
fn a_failed_wait_cannot_certify_the_cpu_of_a_listing() {
    // The collector can carry on after a wait error, but the missing child
    // could have spent CPU that will never appear in the reaped total.
    let mut mac = Mac::new();
    mac.lists("9  1G\n");
    let swept = [refused(9)];
    mac.refresh(1, &swept).unwrap();
    mac.program.0.borrow_mut().wait_error = Some(Error::Wait(Some(4)));

    assert_eq!(mac.refresh(2, &swept), Err(Error::Wait(Some(4))));
    assert!(crate::benchmark::reaped_at_cut(Some(&mac.footprints)).is_err());
}

#[test]
fn gives_a_refused_process_the_memory_the_program_listed_for_it() {
    // Goal: a process macOS refuses gets its footprint once the program ended, in each unit the
    // program prints, and a process it was not started for gets none.
    // Method: list four processes in four units and one nobody asked for, and refresh twice.
    let mut mac = Mac::new();
    let swept = [refused(1), refused(20), refused(357), refused(999)];
    let stranger = refused(5);
    mac.lists("999    0B   \n357    47G  \n20     1804M\n5      12M  \n1      6896K\n");

    mac.refresh(0, &swept).unwrap();
    let during = mac.footprint(&swept[0]);
    mac.refresh(1, &swept).unwrap();

    assert_eq!(during, None);
    assert_eq!(
        swept.map(|process| mac.footprint(&process)),
        [
            Some(6_896 << 10),
            Some(1_804 << 20),
            Some(47 << 30),
            Some(0)
        ]
    );
    assert_eq!(mac.footprint(&stranger), None);
    assert_eq!(mac.footprints.cpu_ns(), RUN_CPU_NS);
}

#[test]
fn starts_the_program_once_a_minute_and_only_for_refused_processes() {
    // Goal: the program's cost is bounded to one run a minute, and there is none on a Mac that
    // refuses no process. The footprints of the minute before stand until the next are read.
    // Method: refresh with a process that answers, then every second of two minutes with one
    // that does not, whose memory grows.
    let mut mac = Mac::new();
    let answers = IdentityObservation {
        usage: UsageAvailability::Measured,
        ..refused(8)
    };
    mac.lists("9  1G\n");
    mac.lists("9  2G\n");

    mac.refresh(0, &[answers]).unwrap();
    let without_refused = mac.starts();
    for second in 1..=60 {
        mac.refresh(second, &[refused(9)]).unwrap();
    }
    let first_minute = (mac.starts(), mac.footprint(&refused(9)));
    mac.refresh(61, &[refused(9)]).unwrap();
    let next_run = (mac.starts(), mac.footprint(&refused(9)));
    mac.refresh(62, &[refused(9)]).unwrap();

    assert_eq!(without_refused, 0);
    assert_eq!(first_minute, (1, Some(1 << 30)));
    assert_eq!(next_run, (2, Some(1 << 30)));
    assert_eq!(mac.footprint(&refused(9)), Some(2 << 30));
}

#[test]
fn a_process_that_took_a_pid_never_gets_the_memory_of_the_one_before() {
    // Goal: memory listed for one process is not given to another that takes its pid, nor to the
    // next program the same process runs.
    // Method: list a process, then ask at its pid for a later process and for it after an exec.
    let mut mac = Mac::new();
    mac.lists("9  47G\n");
    mac.refresh(0, &[refused_as(9, 100, 1)]).unwrap();
    mac.refresh(1, &[]).unwrap();

    let same = mac.footprint(&refused_as(9, 100, 1));
    let another = mac.footprint(&refused_as(9, 200, 1));
    let after_exec = mac.footprint(&refused_as(9, 100, 2));

    assert_eq!([same, another, after_exec], [Some(47 << 30), None, None]);
}

#[test]
fn refuses_a_listing_laid_out_another_way() {
    // Goal: a listing this code does not know gives an error and no footprint, never a wrong one,
    // since a new macOS can print another.
    // Method: end one run with each of several listings, after a run that gave a footprint.
    let listings = [
        "",
        HEADING,
        "PID    COMMAND  MEM\n9  init  12M\n",
        "PID    MEM\n9      12M  extra\n",
        "PID    MEM\n9      12\n",
        "PID    MEM\n9      M\n",
        "PID    MEM\n9      1.5G\n",
        "PID    MEM\nnine   12M\n",
        "PID    MEM\n99999999999  12M\n",
        "PID    MEM\n9      99999999999999T\n",
    ];

    for listing in listings {
        let mut mac = Mac::new();
        mac.lists("9  1G\n");
        mac.prints(listing, Some(0));
        mac.refresh(0, &[refused(9)]).unwrap();
        mac.refresh(1, &[refused(9)]).unwrap();
        assert_eq!(mac.footprint(&refused(9)), Some(1 << 30));
        mac.refresh(60, &[refused(9)]).unwrap();

        let result = mac.refresh(61, &[refused(9)]);

        assert_eq!(result, Err(Error::Layout), "{listing}");
        assert_eq!(mac.footprint(&refused(9)), None, "{listing}");
        assert_eq!(mac.footprints.failed(), Some(Error::Layout), "{listing}");
    }
}

#[test]
fn a_program_that_fails_gives_no_memory_and_runs_again_a_minute_later() {
    // Goal: a run that cannot start, or that ends with an error, forgets the memory held and
    // leaves the next minute's run to recover it.
    // Method: end a run with status 256 after printing a listing, let the run a minute later find
    // no program, and let the one after that list again.
    let mut mac = Mac::new();
    let process = refused(9);
    mac.prints(&format!("{HEADING}9  1G\n"), Some(256));
    mac.refresh(0, &[process]).unwrap();

    let ended = mac.refresh(1, &[process]);
    let after_end = mac.footprint(&process);
    let missing = mac.refresh(60, &[process]);
    mac.lists("9  2G\n");
    mac.refresh(61, &[process]).unwrap();
    let too_early = mac.starts();
    mac.refresh(120, &[process]).unwrap();
    mac.refresh(121, &[process]).unwrap();

    assert_eq!(ended, Err(Error::Ended(256)));
    assert_eq!(after_end, None);
    assert_eq!(missing, Err(Error::Start(2)));
    assert_eq!(too_early, 1);
    assert_eq!(mac.footprint(&process), Some(2 << 30));
    assert_eq!(mac.footprints.failed(), None);
}

#[test]
fn stops_a_program_that_never_ends_and_starts_the_next_on_time() {
    // Goal: a run that hangs is stopped, and what it printed never reaches the next listing.
    // Method: hang a run after half a row, refresh past its limit, and list a minute later.
    let mut mac = Mac::new();
    let process = refused(9);
    mac.prints(&format!("{HEADING}9  1"), None);
    mac.refresh(0, &[process]).unwrap();
    mac.refresh(9, &[process]).unwrap();
    let before_limit = mac.stops();

    let limit = mac.refresh(10, &[process]);
    mac.program
        .0
        .borrow_mut()
        .printed
        .extend(b"2G\n8  3G\n".iter());
    mac.refresh(11, &[process]).unwrap();
    mac.lists("9  2G\n");
    mac.refresh(60, &[process]).unwrap();
    mac.refresh(61, &[process]).unwrap();

    assert_eq!(before_limit, 0);
    assert_eq!(limit, Err(Error::TimedOut));
    assert_eq!(mac.stops(), 1);
    assert_eq!(mac.footprint(&process), Some(2 << 30));
}

#[test]
fn stops_a_program_that_prints_more_than_its_room() {
    // Goal: a listing longer than the room taken for it is refused whole.
    // Method: print rows past the room of four processes.
    let mut mac = Mac::new();
    mac.lists(&"9  1G\n".repeat(2_000));
    mac.refresh(0, &[refused(9)]).unwrap();

    let result = mac.refresh(1, &[refused(9)]);

    assert_eq!(result, Err(Error::TooLong));
    assert_eq!(mac.footprint(&refused(9)), None);
}

#[test]
fn lists_again_after_a_program_that_ended_past_its_room() {
    // Goal: one listing too long costs one minute of footprints and not the rest of the run.
    // Method: print a little past the room and end, then list as usual a minute later.
    let mut mac = Mac::new();
    mac.lists(&"9  1G\n".repeat(720));
    mac.lists("9  1G\n");
    let swept = [refused(9)];
    mac.refresh(0, &swept).unwrap();
    assert_eq!(mac.refresh(1, &swept), Err(Error::TooLong));

    for second in 60..63 {
        mac.refresh(second, &swept).unwrap();
    }

    assert_eq!(mac.footprint(&refused(9)), Some(1 << 30));
}

#[test]
fn a_run_of_the_mac_s_own_program_lists_a_process_macos_refuses_and_allocates_nothing() {
    // Goal: the program this Mac has lists launchd's memory, which macOS refuses this process,
    // in the layout this code reads, and neither its start nor its reading allocates.
    // Method: start it for launchd, refresh until it ended, and count the allocator's calls.
    let mut footprints = Footprints::open(20_000).unwrap();
    let launchd = refused(1);
    let creation = *launchd.creation().unwrap();
    let began = Instant::now();
    let mut now_ns = 0;
    let mut calls = 0;

    while footprints.of(1, creation).is_none() {
        assert!(began.elapsed() < Duration::from_secs(30));
        calls += allocator_calls_in(|| footprints.refresh(now_ns, &[launchd]).unwrap());
        // The clock stands almost still, so a busy Mac never runs into the limit.
        now_ns += 1;
        std::thread::sleep(Duration::from_millis(10));
    }

    let bytes = footprints.of(1, creation).unwrap();
    assert!(bytes > 1 << 20, "{bytes}");
    assert!(bytes < 1 << 40, "{bytes}");
    assert!(footprints.cpu_ns() > 0);
    assert_eq!(calls, 0);
}

#[test]
fn dropping_a_run_under_way_leaves_no_program_behind() {
    // Goal: a collector that ends leaves no program running and none unreaped, though the program
    // runs as root.
    // Method: start it, drop it at once, and ask macOS for the pid as this process's child.
    let mut top = native::Top::open().unwrap();
    top.start().unwrap();
    let pid = top.pid().unwrap();

    drop(top);

    let reaped = crate::recording::child::reap_ended(pid);
    assert_eq!(reaped.unwrap_err().raw_os_error(), Some(ECHILD));
}

/// Says a process has no child of the pid a call named.
const ECHILD: i32 = 10;
