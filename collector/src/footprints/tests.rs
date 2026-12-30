use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::*;
use crate::allocator_count::allocator_calls_in;
use crate::identity::{IdentityUnavailable, ProcessIdentity};

const PROCESS_LIMIT: usize = 6;
const SECOND_NS: u64 = 1_000_000_000;
/// The second the program may list again, where the wait for it began at second zero.
const NEXT_LISTING: u64 = READ_INTERVAL_NS / SECOND_NS;

/// What the program prints above its rows.
const HEADING: &str = "\
Processes: 1 total, 4 running, 679 sleeping, 4304 threads
2026/12/29 10:45:55
PhysMem: 46G used (5198M wired, 1971M compressor), 1306M unused.

PID    MEM TIME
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
const RUN_CPU_NS: u64 = 500_000_000;

#[derive(Clone, Default)]
struct Shared(Rc<RefCell<FakeProgram>>);

impl ListingProgram for Shared {
    fn start(&mut self) -> Result<i32, Error> {
        let mut program = self.0.borrow_mut();
        assert!(program.running.is_none());
        let run = program.runs.pop_front().ok_or(Error::Start(2))?;
        program.printed.extend(run.output.bytes());
        program.starts += 1;
        program.running = Some(run);
        Ok(3)
    }

    fn ended(&mut self) -> Result<Option<Finished>, Error> {
        let mut program = self.0.borrow_mut();
        if let Some(error) = program.wait_error.take() {
            program.running = None;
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
        let mut lines: Vec<_> = rows
            .lines()
            .map(|line| format!("{line} 00:01.00\n"))
            .collect();
        lines.push("3 8M 00:00.33\n".to_owned());
        lines.sort_by_key(|l| {
            std::cmp::Reverse(
                l.split_ascii_whitespace()
                    .next()
                    .unwrap()
                    .parse::<i32>()
                    .unwrap(),
            )
        });
        let mut output = HEADING.replacen("1 total", &format!("{} total", lines.len()), 1);
        for line in lines {
            output.push_str(&line);
        }
        self.prints(&output, Some(0));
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
fn a_second_listing_updates_only_the_process_seen_before_it() {
    // Keep the child alive, change the program at one pid and reuse another.
    let mut mac = Mac::new();
    let first = [refused(1), refused(2), refused(3)];
    mac.prints(
        "Processes: 3 total, 3 sleeping\nPID MEM TIME\n\
        3 7M 00:00.33\n2 1G 00:00.12\n1 8M 00:00.01\n",
        None,
    );
    mac.refresh(0, &first).unwrap();
    mac.refresh(1, &first).unwrap();
    assert_eq!(mac.footprint(&first[1]), Some(1 << 30));

    for second in 2..NEXT_LISTING {
        mac.refresh(second, &first).unwrap();
    }
    let later = [refused_as(1, 4, 1), refused(2), refused_as(3, 3, 2)];
    mac.program.0.borrow_mut().printed.extend(
        b"Processes: 3 total, 3 sleeping\nPID MEM TIME\n\
        3 6M- 00:00.41\n2 2G+ 00:00.12\n1 9M+ 00:00.02\n",
    );
    mac.refresh(NEXT_LISTING + 1, &later).unwrap();

    assert_eq!(
        later.map(|p| mac.footprint(&p)),
        [None, Some(2 << 30), None]
    );
    assert_eq!(mac.starts(), 1);
    assert_eq!(mac.footprints.live_ns(), 410_000_000);
    assert!(matches!(
        crate::benchmark::children_at_cut(Some(&mac.footprints)).unwrap(),
        crate::benchmark::Children::Live {
            pid: 3,
            listed: 410_000_000,
            ..
        }
    ));
}

#[test]
fn a_truncated_update_expires_and_a_new_child_can_publish() {
    // Split the second snapshot in a number and let the writer disappear.
    let mut mac = Mac::new();
    let swept = [refused(9)];
    let frame = "Processes: 2 total, 2 sleeping\nPID MEM TIME\n9 1G 00:11.00\n3 7M 00:00.20\n";
    mac.prints(frame, None);
    for second in 0..NEXT_LISTING {
        mac.refresh(second, &swept).unwrap();
    }
    mac.program
        .0
        .borrow_mut()
        .printed
        .extend(b"Processes: 2 total, 2 sleeping\nPID MEM TIME\n9 2G+ 00:12.00\n3 7");
    mac.refresh(NEXT_LISTING, &swept).unwrap();
    assert_eq!(mac.footprint(&swept[0]), Some(1 << 30));
    mac.program.0.borrow_mut().running.as_mut().unwrap().status = Some(0);
    assert_eq!(mac.refresh(NEXT_LISTING + 1, &swept), Err(Error::Layout));
    assert_eq!(mac.footprint(&swept[0]), None);
    mac.lists("9  3G\n");
    mac.refresh(2 * NEXT_LISTING, &swept).unwrap();
    mac.refresh(2 * NEXT_LISTING + 1, &swept).unwrap();
    assert_eq!(mac.footprint(&swept[0]), Some(3 << 30));
}

#[test]
fn a_delayed_sweep_cannot_claim_an_earlier_listing() {
    // Miss the lead time during sleep and reuse a pid before wake.
    let mut mac = Mac::new();
    let frame = "Processes: 2 total, 2 sleeping\nPID MEM TIME\n9 1G 00:11.00\n3 7M 00:00.20\n";
    mac.prints(frame, None);
    mac.refresh(0, &[refused(9)]).unwrap();
    mac.refresh(1, &[refused(9)]).unwrap();
    mac.program.0.borrow_mut().printed.extend(frame.as_bytes());
    let replacement = refused_as(9, 99, 1);
    assert_eq!(
        mac.refresh(NEXT_LISTING + 1, &[replacement]),
        Err(Error::TimedOut)
    );
    assert_eq!(mac.footprint(&replacement), None);
    assert_eq!(mac.stops(), 1);
}

#[test]
fn one_program_keeps_listing_however_far_its_listings_drift() {
    // Goal: the program's sleep after each listing never adds up to a restart.
    // Method: finish each of thirty listings a second after its wait ends, half a minute of drift
    // in all, and refresh every second.
    let mut mac = Mac::new();
    let process = refused(9);
    mac.prints("", None);
    mac.refresh(0, &[process]).unwrap();
    let mut second = 1;

    for listing in 1..=30 {
        while second < 1 + (listing - 1) * (NEXT_LISTING + 1) {
            mac.refresh(second, &[process]).unwrap();
            second += 1;
        }
        mac.program.0.borrow_mut().printed.extend(
            format!(
                "Processes: 2 total, 2 sleeping\nPID MEM TIME\n9 {listing}G 00:01.00\n\
                3 7M 00:{listing:02}.00\n"
            )
            .bytes(),
        );
        mac.refresh(second, &[process]).unwrap();
        second += 1;
        assert_eq!(mac.footprint(&process), Some(listing << 30));
    }

    assert_eq!((mac.starts(), mac.stops()), (1, 0));
}

#[test]
fn a_listing_finished_when_first_looked_for_starts_the_next_wait() {
    // Goal: a listing no refresh ever found unfinished still moves the wait on.
    // Method: finish one listing at the second it is due, refresh past it, and list again.
    let mut mac = Mac::new();
    let process = refused(9);
    let header = HEADING.replace("1 total", "2 total");
    mac.prints(&format!("{header}9 1G 00:01.00\n3 7M 00:00.20\n"), None);
    for second in 0..NEXT_LISTING {
        mac.refresh(second, &[process]).unwrap();
    }

    for (due, listed) in [
        (NEXT_LISTING, "9 2G 00:01.00\n3 7M 00:00.30\n"),
        (2 * NEXT_LISTING, "9 3G 00:01.00\n3 7M 00:00.40\n"),
    ] {
        mac.program
            .0
            .borrow_mut()
            .printed
            .extend(format!("{header}{listed}").bytes());
        for second in due..due + NEXT_LISTING {
            mac.refresh(second, &[process]).unwrap();
        }
    }

    assert_eq!(mac.footprint(&process), Some(3 << 30));
    assert_eq!((mac.starts(), mac.stops()), (1, 0));
}

#[test]
fn a_sweep_taken_once_the_program_may_list_again_cannot_claim_its_listing() {
    // Goal: the wait for the next listing counts from before the last one was finished, since the
    // program may have finished it at any moment between two refreshes.
    // Method: find a listing unfinished at one second and finished at the next, then give its pid
    // to another process as the wait from the first of the two ends.
    let mut mac = Mac::new();
    let listed = b"Processes: 2 total, 2 sleeping\nPID MEM TIME\n9 1G 00:01.00\n3 7M 00:00.20\n";
    mac.prints("", None);
    for second in 0..4 {
        mac.refresh(second, &[refused(9)]).unwrap();
    }
    mac.program.0.borrow_mut().printed.extend(listed);
    let ended = 3 + NEXT_LISTING;
    for second in 4..ended {
        mac.refresh(second, &[refused(9)]).unwrap();
    }
    let successor = refused_as(9, 99, 1);

    mac.refresh(ended, &[successor]).unwrap();
    mac.program.0.borrow_mut().printed.extend(listed);
    mac.refresh(ended + 1, &[successor]).unwrap();

    assert_eq!(mac.footprint(&refused(9)), Some(1 << 30));
    assert_eq!(mac.footprint(&successor), None);
}

#[test]
fn the_cpu_trial_names_the_listing_until_it_is_reaped() {
    // A listing may already have spent CPU that is absent from the reaped total.
    let mut mac = Mac::new();
    mac.lists("9  1G\n");
    let swept = [refused(9)];

    mac.refresh(1, &swept).unwrap();
    assert!(matches!(
        crate::benchmark::children_at_cut(Some(&mac.footprints)).unwrap(),
        crate::benchmark::Children::Live {
            pid: 3,
            listed: 0,
            ..
        }
    ));
    mac.refresh(2, &swept).unwrap();
    assert!(matches!(
        crate::benchmark::children_at_cut(Some(&mac.footprints)).unwrap(),
        crate::benchmark::Children::Reaped(_)
    ));
}

#[test]
fn the_cpu_trial_finds_a_listing_at_rest_only_until_its_next_list_is_near() {
    // Goal: no burst is freed of a listing's CPU while the listing may be at work.
    // Method: the first list is whole at second one, and the next is due a wait after second zero.
    let mut mac = Mac::new();
    mac.prints(
        "Processes: 2 total, 2 sleeping\nPID MEM TIME\n9 1G 00:11.00\n3 7M 00:00.20\n",
        None,
    );
    let mut resting = Vec::new();

    for second in 0..NEXT_LISTING {
        mac.refresh(second, &[refused(9)]).unwrap();
        let children = crate::benchmark::children_at_cut(Some(&mac.footprints)).unwrap();
        if matches!(
            children,
            crate::benchmark::Children::Live { resting: true, .. }
        ) {
            resting.push(second);
        }
    }

    assert_eq!(
        resting,
        Vec::from_iter(1..NEXT_LISTING - LEAD_NS / SECOND_NS)
    );
}

#[test]
fn the_cpu_trial_locates_nothing_while_a_stopped_listing_ends() {
    // Goal: a listing told to stop is not named, since it can be reaped at any refresh.
    // Method: let a listing run past its limit and cut before it ends.
    let mut mac = Mac::new();
    mac.prints("", None);
    let swept = [refused(9)];
    mac.refresh(0, &swept).unwrap();

    assert_eq!(mac.refresh(10, &swept), Err(Error::TimedOut));

    assert_eq!(
        crate::benchmark::children_at_cut(Some(&mac.footprints)).unwrap(),
        crate::benchmark::Children::Pending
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
    assert!(crate::benchmark::children_at_cut(Some(&mac.footprints)).is_err());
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
fn starts_the_program_once_a_wait_and_only_for_refused_processes() {
    // Goal: the program's cost is bounded to one run a wait, and there is none on a Mac that
    // refuses no process. The footprints of the run before stand until the next are read.
    // Method: refresh with a process that answers, then every second of two waits with one that
    // does not, whose memory grows.
    let mut mac = Mac::new();
    let answers = IdentityObservation {
        usage: UsageAvailability::Measured,
        ..refused(8)
    };
    mac.lists("9  1G\n");
    mac.lists("9  2G\n");

    mac.refresh(0, &[answers]).unwrap();
    let without_refused = mac.starts();
    for second in 1..=NEXT_LISTING {
        mac.refresh(second, &[refused(9)]).unwrap();
    }
    let first_run = (mac.starts(), mac.footprint(&refused(9)));
    mac.refresh(NEXT_LISTING + 1, &[refused(9)]).unwrap();
    let next_run = (mac.starts(), mac.footprint(&refused(9)));
    mac.refresh(NEXT_LISTING + 2, &[refused(9)]).unwrap();

    assert_eq!(without_refused, 0);
    assert_eq!(first_run, (1, Some(1 << 30)));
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
fn a_lost_wait_never_supplies_the_floor_for_the_next_child() {
    // Lose the first child's final CPU and start a cheaper one. Only the
    // accounting stays broken. The new listing can still supply memory.
    let mut mac = Mac::new();
    let swept = [refused(9)];
    let header = HEADING.replace("1 total", "2 total");
    mac.prints(&format!("{header}9 1G 00:01.00\n3 7M 00:00.41\n"), None);
    mac.prints(&format!("{header}9 2G 00:01.00\n3 7M 00:00.33\n"), None);
    mac.refresh(0, &swept).unwrap();
    mac.refresh(1, &swept).unwrap();
    mac.program.0.borrow_mut().wait_error = Some(Error::Wait(Some(ECHILD)));
    assert_eq!(mac.refresh(2, &swept), Err(Error::Wait(Some(ECHILD))));
    assert_eq!(mac.footprints.live_ns(), 0);
    mac.refresh(NEXT_LISTING, &swept).unwrap();
    mac.refresh(NEXT_LISTING + 1, &swept).unwrap();
    assert_eq!(mac.footprint(&swept[0]), Some(2 << 30));
    mac.footprints.finish().unwrap();
    assert!(!mac.footprints.cpu_settled());
}

#[test]
fn the_last_sweep_before_a_listing_can_name_a_new_process() {
    // Replace a process after arming and split the new listing across two ticks.
    let mut mac = Mac::new();
    let header = HEADING.replace("1 total", "2 total");
    mac.prints(&format!("{header}9 1G 00:01.00\n3 7M 00:00.20\n"), None);
    for second in 0..NEXT_LISTING - 1 {
        mac.refresh(second, &[refused(9)]).unwrap();
    }
    let later = refused_as(9, 20, 2);
    mac.refresh(NEXT_LISTING - 1, &[later]).unwrap();
    mac.program
        .0
        .borrow_mut()
        .printed
        .extend(format!("{header}9 4M- 00:02.00\n").bytes());
    mac.refresh(NEXT_LISTING, &[later]).unwrap();
    assert_eq!(mac.footprint(&later), None);
    mac.program
        .0
        .borrow_mut()
        .printed
        .extend(b"3 7M 00:00.25\n");
    let calls = allocator_calls_in(|| mac.refresh(NEXT_LISTING + 1, &[later]).unwrap());
    assert_eq!(calls, 0);
    assert_eq!(mac.footprint(&later), Some(4 << 20));
    assert!(!mac.footprints.cpu_settled());
    mac.footprints.finish().unwrap();
    assert!(mac.footprints.cpu_settled());
    assert_eq!(mac.footprints.cpu_ns(), RUN_CPU_NS);
}

#[test]
fn malformed_rows_are_refused_even_under_a_valid_heading() {
    // Keep a valid child row so accepting the damaged row would publish a listing.
    let header = HEADING.replace("1 total", "2 total");
    for row in [
        "9 12M 00:01.00 extra",
        "9 12 00:01.00",
        "9 M 00:01.00",
        "9 1.5G 00:01.00",
        "9 1G++ 00:01.00",
        "nine 12M 00:01.00",
        "99999999999 12M 00:01.00",
        "9 99999999999999T 00:01.00",
        "3 12M 00:00.01",
        "2 12M 00:00.01",
    ] {
        let listing = format!("{header}{row}\n3 7M 00:00.33\n");
        assert_eq!(
            listing::read(listing.as_bytes(), 3, |_, _| {}),
            Err(Error::Layout),
            "{row}"
        );
    }
    for time in ["00:60.00", "00:00.1", "00:00.0x", "00:00.00+"] {
        let listing = format!("{HEADING}3 7M {time}\n");
        assert_eq!(
            listing::read(listing.as_bytes(), 3, |_, _| {}),
            Err(Error::Layout)
        );
    }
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
        "Processes: 1 total, 1 running\n\
        Processes: 1 total, 1 running\nPID MEM TIME\n3 5M 00:00.20\n",
    ];

    for listing in listings {
        let mut mac = Mac::new();
        mac.lists("9  1G\n");
        mac.prints(listing, Some(0));
        mac.refresh(0, &[refused(9)]).unwrap();
        mac.refresh(1, &[refused(9)]).unwrap();
        assert_eq!(mac.footprint(&refused(9)), Some(1 << 30));
        mac.refresh(NEXT_LISTING, &[refused(9)]).unwrap();

        let result = mac.refresh(NEXT_LISTING + 1, &[refused(9)]);

        assert_eq!(result, Err(Error::Layout), "{listing}");
        assert_eq!(mac.footprint(&refused(9)), None, "{listing}");
        assert_eq!(mac.footprints.failed(), Some(Error::Layout), "{listing}");
    }
}

#[test]
fn a_program_that_fails_gives_no_memory_and_runs_again_a_wait_later() {
    // Goal: a run that cannot start, or that ends with an error, forgets the memory held and
    // leaves the next run to recover it.
    // Method: end a run with status 256 after printing a listing, let the run a wait later find no
    // program, and let the one after that list again.
    let mut mac = Mac::new();
    let process = refused(9);
    mac.prints(&format!("{HEADING}9  1G\n"), Some(256));
    mac.refresh(0, &[process]).unwrap();

    let ended = mac.refresh(1, &[process]);
    let after_end = mac.footprint(&process);
    let missing = mac.refresh(NEXT_LISTING, &[process]);
    mac.lists("9  2G\n");
    mac.refresh(NEXT_LISTING + 1, &[process]).unwrap();
    let too_early = mac.starts();
    mac.refresh(2 * NEXT_LISTING, &[process]).unwrap();
    mac.refresh(2 * NEXT_LISTING + 1, &[process]).unwrap();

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
    // Method: hang a run after half a row, refresh past its limit, and list a wait later.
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
    mac.refresh(NEXT_LISTING, &[process]).unwrap();
    mac.refresh(NEXT_LISTING + 1, &[process]).unwrap();

    assert_eq!(before_limit, 0);
    assert_eq!(limit, Err(Error::TimedOut));
    assert_eq!(mac.stops(), 1);
    assert_eq!(mac.footprint(&process), Some(2 << 30));
}

#[test]
fn stops_a_program_that_prints_more_than_its_room() {
    // Goal: a listing longer than the room taken for it is refused whole.
    // Method: print rows past the room of six processes.
    let mut mac = Mac::new();
    mac.prints(&"9  1G\n".repeat(2_000), Some(0));
    mac.refresh(0, &[refused(9)]).unwrap();

    let result = mac.refresh(1, &[refused(9)]);

    assert_eq!(result, Err(Error::TooLong));
    assert_eq!(mac.footprint(&refused(9)), None);
}

#[test]
fn lists_again_after_a_program_that_ended_past_its_room() {
    // Goal: one listing too long costs one wait of footprints and not the rest of the run.
    // Method: print a little past the room and end, then list as usual a wait later.
    let mut mac = Mac::new();
    mac.prints(&"9  1G\n".repeat(720), Some(0));
    mac.lists("9  1G\n");
    let swept = [refused(9)];
    mac.refresh(0, &swept).unwrap();
    assert_eq!(mac.refresh(1, &swept), Err(Error::TooLong));

    for second in NEXT_LISTING..NEXT_LISTING + 3 {
        mac.refresh(second, &swept).unwrap();
    }

    assert_eq!(mac.footprint(&refused(9)), Some(1 << 30));
}

#[test]
fn a_run_of_the_mac_s_own_program_lists_a_process_macos_refuses_and_allocates_nothing() {
    // Goal: the program this Mac has lists launchd's memory, which macOS refuses this process,
    // in the layout this code reads, and neither its start nor its reading allocates.
    // Method: start it for launchd, refresh until it prints, and count the allocator's calls.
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
    assert!(footprints.live_ns() > 0);
    footprints.finish().unwrap();
    assert!(footprints.cpu_ns() > 0);
    assert_eq!(calls, 0);
}

#[test]
fn the_program_sleeps_as_long_as_the_refreshes_wait_for() {
    // Goal: the program lists when the refreshes expect it, since one that lists earlier or later
    // is taken for a failure.
    // Method: read the seconds it is told to sleep.
    let seconds = native::ARGUMENTS
        .iter()
        .skip_while(|word| **word != c"-s")
        .nth(1)
        .unwrap()
        .to_str()
        .unwrap()
        .parse::<u64>()
        .unwrap();

    assert_eq!(seconds, NEXT_LISTING);
}

#[test]
fn dropping_a_run_under_way_leaves_no_program_behind() {
    // Goal: a collector that ends leaves no program running and none unreaped, though the program
    // runs as root.
    // Method: start it, drop it at once, and ask macOS for the pid as this process's child.
    let mut top = native::Top::open().unwrap();
    let pid = top.start().unwrap();

    drop(top);

    let reaped = crate::recording::child::reap_ended(pid);
    assert_eq!(reaped.unwrap_err().raw_os_error(), Some(ECHILD));
}

/// Says a process has no child of the pid a call named.
const ECHILD: i32 = 10;
