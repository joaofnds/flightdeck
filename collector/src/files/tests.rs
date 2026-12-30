use recording_files::bounds::{RUN_PROGRAMS_MAX, SECOND_COALITIONS_MAX, SECOND_PROCESSES_MAX};
use recording_files::machine::{code, detail};
use recording_files::second::{
    Absence, Attribution, COALITION_CPU_NS, COALITION_FASTEST_NS, COALITION_FOOTPRINT_BYTES,
    FASTEST_NS, PROGRAM_UNREAD, ProgramUnavailable, SOURCE_BATTERY, Second, SecondProcess, USER_NS,
};
use recording_files::steps::{MEMORY_STEP_BYTES, SOME, TIME_STEP_NS};

use super::fill::{CoalitionApp, ProcessesRead};
use super::{FilesDictionary, Room, SecondFill};
use crate::battery::{Battery, BatteryReading, BatterySource, Error, READ_INTERVAL_NS};
use crate::clock::ObservationTimes;
use crate::coalitions::Coalition;
use crate::collector::SweptChunk;
use crate::identity::{
    IdentityAvailability, IdentityObservation, IdentityUnavailable, ProcessCreation,
    ProcessIdentity, ProgramBytes, ProgramReference, UsageAvailability,
};
use crate::processes::{Process, Task, Usage};
use crate::programs::ProgramDictionary;
use crate::tracker::{Event, EventCreation, EventIdentity, Noticed};

mod births;
mod blocks;
mod exits;
mod identity;
mod minimum;
pub(crate) mod overflow;

const BATTERY: BatteryReading = BatteryReading {
    source_continuous_ns: 0,
    registry_id: Some(81),
    charge_current: Some(0),
    charge_maximum: Some(100),
    full_charge_capacity: Some(9000),
    design_capacity: Some(8000),
    cycle_count: Some(11),
    charging: Some(false),
    external_power: Some(true),
    voltage_mv: Some(12000),
    current_ma: Some(-250),
    adapter_watts: None,
};

/// The service disappears at the second refresh and is replaced at the third.
struct StubBattery;

impl BatterySource for StubBattery {
    fn read_into(&mut self, now_ns: u64, reading: &mut BatteryReading) -> Result<bool, Error> {
        if now_ns == READ_INTERVAL_NS {
            return Err(Error::Native(-1));
        }

        *reading = BATTERY;
        if now_ns > READ_INTERVAL_NS {
            reading.registry_id = Some(82);
        }
        reading.source_continuous_ns = now_ns;

        Ok(true)
    }
}

fn intern(dictionary: &mut FilesDictionary, name: &[u8], app: Option<&[u8]>) -> u32 {
    let mut reference = None;
    dictionary
        .intern_program(
            &ProgramBytes {
                executable_name: name,
                app_path: app,
            },
            &mut reference,
        )
        .unwrap();
    reference.unwrap().number()
}

#[test]
fn the_same_program_takes_one_entry_and_another_its_own() {
    // Goal: a run names each program once, so its processes group into one App.
    // Method: intern a helper twice, the same name in another bundle, and a bare tool.
    let mut dictionary = FilesDictionary::new();

    let helper = intern(&mut dictionary, b"Helper", Some(b"/Applications/Brave.app"));
    let again = intern(&mut dictionary, b"Helper", Some(b"/Applications/Brave.app"));
    let other = intern(&mut dictionary, b"Helper", Some(b"/Applications/Zed.app"));
    let tool = intern(&mut dictionary, b"Helper", None);

    assert_eq!(helper, again);
    assert_ne!(helper, other);
    assert_ne!(helper, tool);
    assert_ne!(other, tool);
    assert_eq!(
        dictionary.program(other).app_path,
        Some(&b"/Applications/Zed.app"[..])
    );
    assert_eq!(dictionary.program(tool).app_path, None);
}

/// What `steps` steps of CPU time come to, the step a second keeps it in, and `u64::MAX` for a
/// time that overflowed.
const fn time_ns(steps: u64) -> u64 {
    steps.saturating_mul(TIME_STEP_NS.cast_unsigned())
}

fn usage(user_steps: u64, start: u64) -> Usage {
    Usage {
        awake_ns_at_start: start,
        user_ns: time_ns(user_steps),
        system_ns: 0,
        energy_nj: 0,
        instructions: 0,
        fastest_ns: 0,
        cycles: 0,
        idle_wakeups: 0,
        interrupt_wakeups: 0,
        pageins: 0,
        resident_bytes: 4096,
        footprint_bytes: 4096,
        disk_read_bytes: 0,
        disk_written_bytes: 0,
    }
}

pub(super) fn process(pid: i32, user_steps: u64) -> Process {
    Process {
        pid,
        usage: usage(user_steps, 0),
        task: Task {
            threads: 2,
            faults: 0,
            context_switches: 0,
            mach_syscalls: 0,
            unix_syscalls: 0,
        },
    }
}

fn creation(unique_id: u64, pid_version: i32) -> ProcessCreation {
    ProcessCreation {
        unique_id,
        pid_version,
    }
}

fn measured(creation: ProcessCreation, program: u32) -> ProcessIdentity {
    ProcessIdentity::Measured {
        creation,
        program: ProgramReference::entry(program),
    }
}

fn observed(pid: i32, identity: ProcessIdentity) -> IdentityObservation {
    IdentityObservation {
        pid,
        usage: UsageAvailability::Measured,
        identity,
    }
}

/// One tick of the processes a test reads: live readings with their identities, and events
/// with theirs.
#[derive(Default)]
struct TickRead {
    processes: Vec<Process>,
    identities: Vec<IdentityObservation>,
    events: Vec<Event>,
    event_identities: Vec<EventIdentity>,
    /// The pids the tracker last listed.
    listing: Vec<i32>,
    /// Where each chunk of the sweep ended, none for a tick whose events all came before it.
    swept: Vec<SweptChunk>,
    /// The awake clock of the tick before, none where the tick follows none.
    before_awake_ns: Option<u64>,
}

impl TickRead {
    fn as_read(&self) -> ProcessesRead<'_> {
        ProcessesRead {
            processes: &self.processes,
            identities: &self.identities,
            events: &self.events,
            event_identities: &self.event_identities,
            listing: &self.listing,
            swept: &self.swept,
            before_awake_ns: self.before_awake_ns,
        }
    }

    /// A tick that follows one read at `awake_ns`.
    fn after(awake_ns: u64) -> Self {
        Self {
            before_awake_ns: Some(awake_ns),
            ..Self::default()
        }
    }

    fn live(mut self, read: Process, identity: ProcessIdentity) -> Self {
        self.identities.push(observed(read.pid, identity));
        self.processes.push(read);
        self
    }

    fn exec(mut self, pid: i32, identity: ProcessIdentity) -> Self {
        self.events.push(Event::Exec { pid });
        self.event_identities.push(EventIdentity {
            pid,
            creation: EventCreation::Program(identity, None),
        });
        self
    }

    fn start(mut self, pid: i32, identity: ProcessIdentity) -> Self {
        self.events.push(Event::Start {
            pid,
            coalition: None,
        });
        self.event_identities.push(EventIdentity {
            pid,
            creation: EventCreation::Program(identity, None),
        });
        self
    }

    /// Ends a chunk of the sweep at `last_pid`, so the events added after it were read after
    /// the sweep read the chunk's pids.
    fn swept(mut self, last_pid: i32) -> Self {
        self.swept.push(SweptChunk {
            last_pid,
            events_admitted: self.events.len(),
        });
        self
    }

    fn exit(mut self, pid: i32, ended: ProcessCreation, last: Usage) -> Self {
        self.events.push(Event::Exit {
            pid,
            last: Ok(last),
            noticed: Noticed::OnExit,
        });
        self.event_identities.push(EventIdentity {
            pid,
            creation: EventCreation::Exit(crate::tracker::ExitSource {
                creation: Ok(ended),
                watched_unique_id: Some(ended.unique_id),
                parent: None,
                overflow: crate::processes::UsageOverflow::default(),
                exit_awake_ns: Ok(900_000_000),
            }),
        });
        self
    }
}

/// The pid of a test run's recording process: `PID_MAX`, which macOS gives no process, so no
/// tick reads its row.
const RECORDING_PID: i32 = crate::processes::PID_MAX;

fn fill() -> SecondFill {
    fill_from(RECORDING_PID)
}

/// A fill for a run recording from the process `recording_pid`.
fn fill_from(recording_pid: i32) -> SecondFill {
    SecondFill::with_room(
        Room {
            cpus: 1,
            coalitions: 1,
            processes: SECOND_PROCESSES_MAX,
        },
        recording_pid,
    )
}

/// The second `fill` makes of `read` at tick `tick`.
fn second_of(fill: &mut SecondFill, read: &TickRead, tick: u64) -> Second {
    let mut second = Second::new();
    let read = read.as_read();
    fill.fill_processes(&mut second, &read, tick, &|reference| reference.number());
    second
}

/// The steps of user time `row` holds, or why it holds none.
fn user_time(row: &SecondProcess) -> Result<i64, Option<Absence>> {
    if row.usage.has(0) {
        assert_eq!(row.usage.values[0] % TIME_STEP_NS, 0);
        Ok(row.usage.values[0] / TIME_STEP_NS)
    } else {
        Err(row.usage.absences[0])
    }
}

/// The steps of user time of the one row `fill` pushes for `read` under `identity` at tick `tick`.
fn live_user_time(
    fill: &mut SecondFill,
    read: Process,
    identity: ProcessIdentity,
    tick: u64,
) -> Result<i64, Option<Absence>> {
    let second = second_of(fill, &TickRead::default().live(read, identity), tick);
    user_time(&second.processes[0])
}

#[test]
fn a_counter_is_its_change_since_the_tick_before_of_the_same_creation() {
    // Goal: a second holds each counter's change, and withholds one that would cross a gap, a
    // new creation under the pid, or a counter that went back (docs/recording-format.md, What
    // one second holds).
    // Method: push one pid's rows over ticks 0, 1, 3, 4 with a new creation at 4 and back at 5.
    let mut fill = fill();
    let seven = measured(creation(7, 0), 1);
    let eight = measured(creation(8, 0), 1);

    let first = live_user_time(&mut fill, process(42, 100), seven, 0);
    let next = live_user_time(&mut fill, process(42, 150), seven, 1);
    let after_gap = live_user_time(&mut fill, process(42, 170), seven, 3);
    let new_creation = live_user_time(&mut fill, process(42, 10), eight, 4);
    let went_back = live_user_time(&mut fill, process(42, 5), eight, 5);

    assert_eq!(first, Err(Some(Absence::NoBaseline)));
    assert_eq!(next, Ok(50));
    assert_eq!(after_gap, Err(Some(Absence::NoBaseline)));
    assert_eq!(new_creation, Err(Some(Absence::NoBaseline)));
    assert_eq!(went_back, Err(Some(Absence::WentBack)));
}

/// A counter's total at each of four ticks, in tenths of a step: 1.6 steps, 2.3, 2.9 and 3.
const TOTALS_WITHIN_STEPS: [u64; 4] = [16, 23, 29, 30];

/// The changes a second keeps of `TOTALS_WITHIN_STEPS`, for a counter kept to `step`. Each is
/// between two totals rounded down, so the second one reaches no step and the last one makes up
/// what it left out.
const fn changes_within_steps(step: i64) -> [i64; 3] {
    [step, SOME, step]
}

#[test]
fn a_process_s_change_counts_what_the_second_before_left_out() {
    // Goal: the changes kept of a process's counter add up to its own, so a process that does
    // under a step a second is not lost (docs/recording-format.md, Steps).
    // Method: read one process at four ticks, its user time moving by parts of a step.
    let mut fill = fill();
    let identity = measured(creation(7, 0), 1);

    let changes = [0, 1, 2, 3].map(|tick| {
        let mut read = process(42, 0);
        read.usage.user_ns = TOTALS_WITHIN_STEPS[tick] * time_ns(1) / 10; // exact
        let tick = u64::try_from(tick).unwrap();
        let second = second_of(&mut fill, &TickRead::default().live(read, identity), tick);
        second.processes[0].usage.values[USER_NS]
    });

    assert_eq!(changes[1..], changes_within_steps(TIME_STEP_NS));
}

#[test]
fn a_process_s_footprint_is_kept_in_whole_pages() {
    // Goal: a footprint keeps no digit under the page macOS hands memory out in
    // (docs/recording-format.md, Steps).
    // Method: read a process whose footprint is a page and part of another.
    let read = spending(42, 0, 0, 20_000);

    let second = second_of(
        &mut fill(),
        &TickRead::default().live(read, measured(creation(7, 0), 1)),
        0,
    );

    assert_eq!(
        second.processes[0].usage.values[recording_files::second::FOOTPRINT_BYTES],
        MEMORY_STEP_BYTES
    );
}

#[test]
fn a_process_row_and_a_coalition_row_hold_the_time_on_the_fastest_cores() {
    // Goal: a second says how much of the CPU time ran on the Mac's fastest cores, of a process
    // and of a coalition macOS reads no process of.
    // Method: two ticks of one process and of one coalition, each with 7 steps of its 9 there.
    let mut fill = fill();
    let identity = measured(creation(7, 0), 1);
    let mut next = process(42, 9);
    next.usage.fastest_ns = time_ns(7);
    let later = Coalition {
        cpu_ns: time_ns(9),
        fastest_ns: time_ns(7),
        ..coalition(9)
    };
    let first = TickRead::default().live(process(42, 0), identity);
    let mut before = second_of(&mut fill, &first, 1);
    fill.fill_coalitions(&mut before, &[coalition(9)], 1, |_id| {
        Some(app_of_no_memory())
    });

    let mut second = second_of(&mut fill, &TickRead::default().live(next, identity), 2);
    fill.fill_coalitions(&mut second, &[later], 2, |_id| Some(app_of_no_memory()));

    let process = second.processes[0].usage.values;
    let coalition = second.coalitions[0].usage.values;
    assert_eq!(process[USER_NS], 9 * TIME_STEP_NS);
    assert_eq!(process[FASTEST_NS], 7 * TIME_STEP_NS);
    assert_eq!(coalition[COALITION_CPU_NS], 9 * TIME_STEP_NS);
    assert_eq!(coalition[COALITION_FASTEST_NS], 7 * TIME_STEP_NS);
}

#[test]
fn an_overflow_breaks_only_that_counter_s_baseline_for_the_next_tick() {
    // Keep system time increasing while user time overflows between 40 and 220 steps.
    // Only the following change from 220 to 250 steps has two usable user readings.
    let mut fill = fill();
    let identity = measured(creation(7, 0), 1);
    let mut large = process(42, u64::MAX);
    large.usage.system_ns = time_ns(30);
    let mut next = process(42, 220);
    next.usage.system_ns = time_ns(70);
    live_user_time(&mut fill, process(42, 40), identity, 1).unwrap_err();

    let overflow = live_user_time(&mut fill, large, identity, 2);
    let recovered = second_of(&mut fill, &TickRead::default().live(next, identity), 3);
    next.usage.user_ns = time_ns(250);
    let following = live_user_time(&mut fill, next, identity, 4);

    let row = &recovered.processes[0];
    assert_eq!(overflow, Err(Some(Absence::Overflow)));
    assert_eq!(user_time(row), Err(Some(Absence::NoBaseline)));
    let system_ns = row.usage.values[recording_files::second::SYSTEM_NS];
    assert_eq!(system_ns, 40 * TIME_STEP_NS);
    assert_eq!(following, Ok(30));
}

#[test]
fn the_lowest_signed_task_count_is_a_usable_baseline() {
    // Keep an i32 task counter distinct from a missing baseline at its lower bound.
    let mut fill = fill();
    let identity = measured(creation(7, 0), 1);
    let mut read = process(42, 0);
    read.task.faults = i32::MIN;
    live_user_time(&mut fill, read, identity, 1).unwrap_err();
    read.task.faults += 1;

    let second = second_of(&mut fill, &TickRead::default().live(read, identity), 2);

    let faults = recording_files::second::PROCESS_READING_NAMES
        .iter()
        .position(|name| *name == "faults")
        .unwrap();
    assert_eq!(second.processes[0].usage.values[faults], 1);
}

#[test]
fn an_exit_after_overflow_preserves_only_the_independently_measured_change() {
    // Let the process exit on the first tick with usable user time after an overflow.
    let read = TickRead::default().exit(42, creation(7, 0), usage(220, 0));

    let second = after_user_time_overflow(&read);

    assert_exit_after_overflow(&second.processes[0]);
}

#[test]
fn pid_reuse_keeps_an_overflow_in_the_displaced_exit_baseline() {
    // Replace the process before reading its exit. The saved row must retain the gap.
    let read = TickRead::default()
        .live(process(42, 5), measured(creation(9, 0), 2))
        .exit(42, creation(7, 0), usage(220, 0));

    let second = after_user_time_overflow(&read);

    assert_exit_after_overflow(&second.processes[1]);
}

fn after_user_time_overflow(read: &TickRead) -> Second {
    let mut fill = fill();
    let identity = measured(creation(7, 0), 1);
    live_user_time(&mut fill, process(42, 40), identity, 1).unwrap_err();
    live_user_time(&mut fill, process(42, u64::MAX), identity, 2).unwrap_err();

    second_of(&mut fill, read, 3)
}

fn assert_exit_after_overflow(exit: &SecondProcess) {
    let system = recording_files::second::SYSTEM_NS;
    assert_eq!(exit.identity.unique_id, 7);
    assert_eq!(user_time(exit), Err(Some(Absence::NoBaseline)));
    assert!(exit.usage.has(system));
    assert_eq!(exit.usage.values[system], 0);
}

#[test]
fn a_process_of_another_start_under_the_same_creation_has_no_change() {
    // Goal: a counter's change is taken only since a read of the same process, which its start
    // tells where the creation agrees.
    // Method: read one creation at ticks 1 and 2 with another start at tick 2.
    let mut fill = fill();
    let seven = measured(creation(7, 0), 1);
    let mut restarted = process(42, 150);
    restarted.usage.awake_ns_at_start = 9;

    live_user_time(&mut fill, process(42, 100), seven, 1).unwrap_err();
    let changed = live_user_time(&mut fill, restarted, seven, 2);

    assert_eq!(changed, Err(Some(Absence::OtherCreation)));
}

#[test]
fn an_exec_keeps_the_process_s_change_and_withholds_its_app_s_share() {
    // Goal: across an exec the App rule keeps a process's changes known and gives its App none
    // of them, since they cannot be split between its two programs (model/src/apps.rs).
    // Method: read pid 42 running program 1, then after an exec running program 2.
    let mut fill = fill();
    let before = TickRead::default().live(process(42, 100), measured(creation(7, 0), 1));
    let after = TickRead::default().live(process(42, 150), measured(creation(7, 1), 2));

    second_of(&mut fill, &before, 1);
    let second = second_of(&mut fill, &after, 2);

    let row = &second.processes[0];
    assert_eq!(user_time(row), Ok(50));
    assert_eq!(row.program, 2);
    assert_eq!(row.attribution, Attribution::WithheldAcrossExec);
}

#[test]
fn a_process_running_one_program_gives_its_app_its_changes() {
    // Goal: the App takes the changes of a process that ran one program at both ticks.
    // Method: read pid 42 running program 1 at two ticks.
    let mut fill = fill();
    let read =
        |user_ns| TickRead::default().live(process(42, user_ns), measured(creation(7, 0), 1));

    second_of(&mut fill, &read(100), 1);
    let second = second_of(&mut fill, &read(150), 2);

    assert_eq!(second.processes[0].attribution, Attribution::App);
}

macro_rules! unread_programs {
    ($($name:ident: $read:expr => $kept:expr;)*) => {$(
        #[test]
        fn $name() {
            // Goal: a process whose program was not read belongs to no App, and its row keeps
            // why, never a made-up program.
            // Method: read a process whose identity names no program for one reason.
            let mut fill = fill();
            let identity = ProcessIdentity::Unavailable {
                creation: Some(creation(7, 0)),
                reason: $read,
            };
            let read = TickRead::default().live(process(42, 1), identity);

            let second = second_of(&mut fill, &read, 1);

            let row = &second.processes[0];
            assert_eq!(row.program, PROGRAM_UNREAD);
            assert_eq!(row.attribution, Attribution::ProgramUnread($kept));
        }
    )*};
}

unread_programs! {
    a_refused_program_read_keeps_its_reason:
        IdentityUnavailable::Refused => ProgramUnavailable::Refused;
    a_full_dictionary_keeps_its_reason:
        IdentityUnavailable::Exhausted => ProgramUnavailable::Exhausted;
}

#[test]
fn a_process_whose_creation_was_not_read_has_no_change() {
    // Goal: the App rule finds a process's read at the tick before by its creation, so a process
    // whose creation was not read has none, and its counters are withheld as without a
    // baseline (Baseline in collector/src/files/fill.rs).
    // Method: read pid 42 with no creation at two ticks.
    let mut fill = fill();
    let unread = ProcessIdentity::Unavailable {
        creation: None,
        reason: IdentityUnavailable::Gone,
    };

    live_user_time(&mut fill, process(42, 100), unread, 1).unwrap_err();
    let next = live_user_time(&mut fill, process(42, 150), unread, 2);

    assert_eq!(next, Err(Some(Absence::NoBaseline)));
}

#[test]
fn a_pid_reused_within_a_tick_keeps_the_exited_process_s_change_and_the_new_one_s_baseline() {
    // Goal: where a process exits and macOS gives its pid to a new process within one tick,
    // the exit's change is taken since the old process's read, and the new process's next
    // change since its own.
    // Method: read pid 42 at tick 1; at tick 2 read a new creation at pid 42 and the old one's
    // exit; at tick 3 read the new one again.
    let mut fill = fill();
    let first = TickRead::default().live(process(42, 100), measured(creation(7, 0), 1));
    let reused = TickRead::default()
        .live(process(42, 5), measured(creation(9, 0), 2))
        .exit(42, creation(7, 0), usage(130, 0));
    let again = TickRead::default().live(process(42, 8), measured(creation(9, 0), 2));

    second_of(&mut fill, &first, 1);
    let second = second_of(&mut fill, &reused, 2);
    let third = second_of(&mut fill, &again, 3);

    let exit = &second.processes[1];
    assert_eq!(exit.identity.unique_id, 7);
    assert_eq!(user_time(exit), Ok(30));
    assert_eq!(exit.program, 1);
    assert_eq!(user_time(&third.processes[0]), Ok(3));
}

#[test]
fn a_verified_exit_between_sweeps_has_no_sampled_rate() {
    // Goal: a final CPU total cannot by itself establish a change, where nothing shows that the
    // process started since the tick before.
    // Method: convert the same 300 ms exit with and without a preceding 40 ms sample.
    let id = creation(7, 1);
    let ended = TickRead::default()
        .exec(42, measured(id, 2))
        .exit(42, id, usage(3_000, 0));
    let mut unsampled = fill();
    let alone = second_of(&mut unsampled, &ended, 2);
    let mut sampled = fill();
    let before = TickRead::default().live(process(42, 400), measured(id, 2));
    second_of(&mut sampled, &before, 1);
    let after = second_of(&mut sampled, &ended, 2);

    assert_eq!(alone.processes.len(), 1);
    assert_eq!(alone.processes[0].identity.unique_id, 7);
    assert_eq!(alone.processes[0].program, 2);
    assert_eq!(
        user_time(&alone.processes[0]),
        Err(Some(Absence::NoBaseline))
    );
    assert_eq!(user_time(&after.processes[0]), Ok(2_600));
    let [single] = unsampled.exit_cpu() else {
        panic!("expected exactly one lifetime reading");
    };
    assert_eq!(single.event_number, alone.events[1].number);
    assert_eq!(single.cpu().unwrap().user_ns, Ok(time_ns(3_000)));
    let [with_baseline] = sampled.exit_cpu() else {
        panic!("expected exactly one lifetime reading");
    };
    assert_eq!(single.cpu(), with_baseline.cpu());
    assert_eq!(single.source, with_baseline.source);
    assert_eq!(single.program(), with_baseline.program());
    assert_eq!(single.image.unwrap().first_tick, 2);
    assert_eq!(with_baseline.image.unwrap().first_tick, 1);
}

#[test]
fn an_exit_after_an_exec_in_its_tick_names_the_exec_s_program_and_withholds_its_app_s_share() {
    // Goal: an exit's program is the one an exec of its tick named, as the App rule's exit
    // program reads it, so its App takes none of a change that spans the exec.
    // Method: read pid 42 running program 1, then a tick holding its exec into program 2 and
    // its exit.
    let mut fill = fill();
    let before = TickRead::default().live(process(42, 100), measured(creation(7, 0), 1));
    let ended = TickRead::default()
        .exec(42, measured(creation(7, 1), 2))
        .exit(42, creation(7, 1), usage(150, 0));

    second_of(&mut fill, &before, 1);
    let second = second_of(&mut fill, &ended, 2);

    let exit = &second.processes[0];
    assert_eq!(exit.program, 2);
    assert_eq!(user_time(exit), Ok(50));
    assert_eq!(exit.attribution, Attribution::WithheldAcrossExec);
    assert_eq!(second.events[1].program, 2);
}

/// The program bytes of the `index`th of a run's distinct tools.
fn tool(index: usize) -> Vec<u8> {
    format!("tool-{index:08}").into_bytes()
}

fn intern_result(
    dictionary: &mut FilesDictionary,
    name: &[u8],
) -> Result<u32, IdentityAvailability> {
    let mut reference = None;
    dictionary.intern_program(
        &ProgramBytes {
            executable_name: name,
            app_path: None,
        },
        &mut reference,
    )?;
    Ok(reference.unwrap().number())
}

#[test]
fn a_reclaim_frees_the_programs_no_read_named_since_the_last_and_keeps_the_rest() {
    // Goal: the dictionary holds the programs the run names now, so a program no process ran
    // since the last open file began gives its room back, and one still running keeps its
    // number and its name.
    // Method: intern two programs, reclaim, name one again, reclaim, and intern a third.
    let mut dictionary = FilesDictionary::new();
    let kept = intern(&mut dictionary, b"kept", Some(b"/Applications/Kept.app"));
    intern(&mut dictionary, b"gone", None);
    dictionary.reclaim(&Second::new(), &fill());

    intern(&mut dictionary, b"kept", Some(b"/Applications/Kept.app"));
    dictionary.reclaim(&Second::new(), &fill());
    let kept_name = dictionary.program(kept).executable_name.to_vec();
    let gone_again = intern(&mut dictionary, b"gone", None);
    let kept_again = intern(&mut dictionary, b"kept", Some(b"/Applications/Kept.app"));

    assert_eq!(kept_name, b"kept");
    assert_eq!(kept_again, kept);
    assert_ne!(gone_again, kept);
    assert_eq!(dictionary.program(gone_again).executable_name, b"gone");
}

#[test]
fn a_reclaim_keeps_the_programs_the_new_file_s_first_second_names() {
    // Goal: a freed number is never taken again while the open file's program table names it,
    // so a reclaim keeps every program of the second the new file began with, such as an
    // exit's, named from an earlier read.
    // Method: intern a program, reclaim with a second whose row names it, and intern another.
    let mut dictionary = FilesDictionary::new();
    let named = intern(&mut dictionary, b"exited", None);
    dictionary.reclaim(&Second::new(), &fill());
    let mut second = Second::new();
    second.processes.push(SecondProcess {
        identity: recording_files::second::ProcessIdentity {
            pid: 42,
            unique_id: 7,
            pid_version: 0,
            start_awake_ns: 0,
        },
        program: named,
        usage: recording_files::second::Usage::read([0; recording_files::second::PROCESS_READINGS]),
        attribution: Attribution::App,
    });

    dictionary.reclaim(&second, &fill());
    let other = intern(&mut dictionary, b"other", None);

    assert_ne!(other, named);
    assert_eq!(dictionary.program(named).executable_name, b"exited");
}

#[test]
fn a_reclaim_keeps_the_program_a_coalition_of_the_new_file_s_first_second_names() {
    // Goal: the second a new file starts with keeps the name of a program only a coalition runs.
    // Method: reclaim with a second whose one coalition names it.
    let mut dictionary = FilesDictionary::new();
    let named = intern(&mut dictionary, b"WindowServer", None);
    dictionary.reclaim(&Second::new(), &fill());
    let mut second = Second::new();
    let mut fill = fill();
    fill.fill_coalitions(&mut second, &[coalition(9)], 1, |_coalition| {
        Some(CoalitionApp {
            program: named,
            footprint_bytes: None,
        })
    });

    dictionary.reclaim(&second, &fill);
    let other = intern(&mut dictionary, b"other", None);

    assert_ne!(other, named);
    assert_eq!(dictionary.program(named).executable_name, b"WindowServer");
}

#[test]
fn a_run_naming_many_more_programs_than_the_bound_over_time_never_runs_out() {
    // Goal: a long run that names more distinct programs than the dictionary holds, a few
    // at a time, as test binaries with hashed names do, keeps naming them and never grows its
    // memory (coding-style.md, Memory).
    // Method: intern three times the entry bound of distinct programs, 1,000 a minute with a
    // reclaim at each, and one program that runs throughout.
    let mut dictionary = FilesDictionary::new();
    let arena = dictionary.arena_capacity();
    let fill = fill();
    let throughout = intern(&mut dictionary, b"launchd", None);

    for minute in 0..3 * RUN_PROGRAMS_MAX / 1_000 {
        for index in 0..1_000 {
            intern_result(&mut dictionary, &tool(minute * 1_000 + index)).unwrap();
        }
        assert_eq!(intern(&mut dictionary, b"launchd", None), throughout);
        dictionary.reclaim(&Second::new(), &fill);
    }

    assert_eq!(dictionary.arena_capacity(), arena);
}

#[test]
fn a_dictionary_full_of_programs_still_running_refuses_another_and_grows_nothing() {
    // Goal: past its bound the dictionary refuses a program, which the process's row keeps as
    // its program's reason, rather than growing.
    // Method: intern the entry bound of distinct programs with no reclaim, then one more.
    let mut dictionary = FilesDictionary::new();
    let arena = dictionary.arena_capacity();
    for index in 0..RUN_PROGRAMS_MAX {
        intern_result(&mut dictionary, &tool(index)).unwrap();
    }

    let refused = intern_result(&mut dictionary, b"one-more");

    assert_eq!(refused, Err(IdentityAvailability::Exhausted));
    assert_eq!(dictionary.arena_capacity(), arena);
}

#[test]
fn rows_past_the_second_s_room_are_counted() {
    // Goal: a process row the second has no room for is left out and counted, as the format's
    // bounds say, rather than dropped without a trace.
    // Method: fill a tick of one more live process than a second holds.
    let mut fill = fill();
    let mut read = TickRead::default();
    for index in 0..=SECOND_PROCESSES_MAX {
        let pid = i32::try_from(index + 1).unwrap();
        let creation = creation(u64::try_from(index).unwrap() + 1, 0);
        read = read.live(process(pid, 1), measured(creation, 1));
    }

    let second = second_of(&mut fill, &read, 1);

    assert_eq!(second.processes.len(), SECOND_PROCESSES_MAX);
    assert_eq!(fill.process_rows_left_out(), 1);
}

#[test]
fn coalition_rows_past_the_second_s_room_are_counted() {
    // Goal: a run on a Mac whose process limit gives more coalitions than a second holds fills
    // its seconds, leaving out and counting a coalition the second has no room for, as it does a
    // process row.
    // Method: fill a tick of one more coalition than a second holds, with room for all of them.
    let coalitions = SECOND_COALITIONS_MAX + 1;
    let room = Room {
        cpus: 1,
        coalitions,
        processes: 1,
    };
    let mut fill = SecondFill::with_room(room, RECORDING_PID);
    let readings: Vec<Coalition> = (1..=coalitions)
        .map(|id| coalition(u64::try_from(id).unwrap()))
        .collect();
    let mut second = Second::new();

    fill.fill_coalitions(&mut second, &readings, 1, |_id| Some(app_of_no_memory()));

    assert_eq!(second.coalitions.len(), SECOND_COALITIONS_MAX);
    assert_eq!(fill.coalition_rows_left_out(), 1);
}

#[test]
fn a_coalition_that_counts_for_no_app_takes_no_row_and_keeps_its_baseline() {
    // Goal: a second holds the totals that count for an App and no others, and a coalition that
    // comes to count for one has its change since the tick before, not since it last counted.
    // Method: read two coalitions at three ticks, one of them counting for an App from the third.
    let mut fill = SecondFill::with_room(
        Room {
            cpus: 1,
            coalitions: 2,
            processes: 1,
        },
        RECORDING_PID,
    );
    let named = |tick: u64| {
        move |id: u64| {
            let app = Some(app_of_no_memory());
            app.filter(|_| id == 7 || tick == 3)
        }
    };
    let held = |fill: &mut SecondFill, tick: u64| {
        let readings = [7, 8].map(|id| Coalition {
            cpu_ns: time_ns(10 * tick * id),
            ..coalition(id)
        });
        let mut second = Second::new();
        fill.fill_coalitions(&mut second, &readings, tick, named(tick));
        second
            .coalitions
            .iter()
            .map(|row| {
                (
                    row.coalition,
                    row.usage.values[COALITION_CPU_NS] / TIME_STEP_NS,
                )
            })
            .collect::<Vec<_>>()
    };

    let seconds = [1, 2, 3].map(|tick| held(&mut fill, tick));

    assert_eq!(
        seconds,
        [vec![(7, 0)], vec![(7, 70)], vec![(7, 70), (8, 80)]]
    );
}

#[test]
fn a_coalition_read_again_after_a_tick_without_it_has_no_change() {
    // Goal: what a coalition did over several seconds is never one second's change. A coalition is
    // read only while macOS refuses one of its processes, so it comes and goes between two ticks.
    // Method: read one coalition at every tick and another at every tick but the second, each at
    // ten steps of CPU time a tick.
    let mut fill = SecondFill::with_room(
        Room {
            cpus: 1,
            coalitions: 2,
            processes: 1,
        },
        RECORDING_PID,
    );
    let mut change = |tick: u64, read: &[u64]| {
        let readings: Vec<_> = read
            .iter()
            .map(|&id| Coalition {
                cpu_ns: time_ns(10 * tick),
                ..coalition(id)
            })
            .collect();
        let mut second = Second::new();
        fill.fill_coalitions(&mut second, &readings, tick, |_id| Some(app_of_no_memory()));
        let usage = &second.coalitions.last().unwrap().usage;
        match usage.absences[COALITION_CPU_NS] {
            None => Ok(usage.values[COALITION_CPU_NS] / TIME_STEP_NS),
            Some(absence) => Err(absence),
        }
    };

    change(1, &[7, 8]).unwrap_err();
    change(2, &[7]).unwrap();
    let returned = change(3, &[7, 8]);
    let next = change(4, &[7, 8]);

    assert_eq!(returned, Err(Absence::NoBaseline));
    assert_eq!(next, Ok(10));
}

#[test]
fn a_coalition_s_change_counts_what_the_second_before_left_out() {
    // Goal: the changes kept of a coalition's total add up to its own, as a process's do
    // (docs/recording-format.md, Steps).
    // Method: read one coalition at four ticks, its CPU time moving by parts of a step.
    let mut fill = fill();

    let changes = [0, 1, 2, 3].map(|tick| {
        let read = Coalition {
            cpu_ns: TOTALS_WITHIN_STEPS[tick] * time_ns(1) / 10, // exact
            ..coalition(7)
        };
        let mut second = Second::new();
        let tick = u64::try_from(tick).unwrap();
        fill.fill_coalitions(&mut second, &[read], tick, |_id| Some(app_of_no_memory()));
        second.coalitions[0].usage.values[COALITION_CPU_NS]
    });

    assert_eq!(changes[1..], changes_within_steps(TIME_STEP_NS));
}

#[test]
fn a_coalition_holds_the_memory_listed_for_it_and_says_where_none_was() {
    // Goal: a coalition no process of which was read keeps the memory its processes were listed
    // with, to the step a process's is kept to, from its first tick, and where none was listed it
    // says macOS refused it, never that it holds nothing.
    // Method: fill one second with a coalition listed at three quarters of a page past a
    // gigabyte, one listed at zero, and one that was not listed.
    let mut fill = SecondFill::with_room(
        Room {
            cpus: 1,
            coalitions: 3,
            processes: 1,
        },
        RECORDING_PID,
    );
    let mut second = Second::new();
    let gigabyte = 1 << 30;
    let listed = |id| match id {
        7 => Some(gigabyte + MEMORY_STEP_BYTES.cast_unsigned() * 3 / 4),
        8 => Some(0),
        _ => None,
    };

    let readings = [coalition(7), coalition(8), coalition(9)];
    fill.fill_coalitions(&mut second, &readings, 1, |id| {
        Some(CoalitionApp {
            program: 5,
            footprint_bytes: listed(id),
        })
    });

    let footprints: Vec<_> = second
        .coalitions
        .iter()
        .map(|row| {
            let usage = &row.usage;
            match usage.absences[COALITION_FOOTPRINT_BYTES] {
                None => Ok(usage.values[COALITION_FOOTPRINT_BYTES]),
                Some(absence) => Err(absence),
            }
        })
        .collect();
    assert_eq!(
        footprints,
        [
            Ok(gigabyte.cast_signed() + MEMORY_STEP_BYTES),
            Ok(0),
            Err(Absence::Refused)
        ]
    );
}

/// The App of every coalition, for a test that asks nothing of its memory.
fn app_of_no_memory() -> CoalitionApp {
    CoalitionApp {
        program: 5,
        footprint_bytes: None,
    }
}

/// A coalition `id` that has done nothing.
fn coalition(id: u64) -> Coalition {
    Coalition {
        id,
        tasks_started: 0,
        tasks_exited: 0,
        cpu_ns: 0,
        interrupt_wakeups: 0,
        idle_wakeups: 0,
        disk_read_bytes: 0,
        disk_written_bytes: 0,
        gpu_ns: 0,
        energy_nj: 0,
        fastest_ns: 0,
    }
}

#[test]
fn a_second_holds_the_battery_s_reading_while_it_is_fresh_and_names_it_only_where_read() {
    // Goal: every second holds the battery's reading while it is fresh, so a
    // hold of any second finds it in that second's own file, and only the second whose tick read
    // it names the battery among its sources (docs/recording-format.md, The battery).
    // Method: hold a sample until just before refresh, fail the refresh and replace
    // the battery. Read back the source flag, age and identity for all four ticks.
    let timebase = crate::clock::Timebase::read().unwrap();
    let mut collector =
        crate::collector::Collector::new(timebase, std::time::Duration::ZERO).unwrap();
    collector.battery = Some(Battery::from_source(Box::new(StubBattery)));
    let mut meter = crate::cost::Meter::default();
    let mut fill = SecondFill::new(&collector, crate::processes::own_pid().unwrap());
    let mut second = Second::new();

    let mut seconds = Vec::new();
    for (tick, continuous_ns) in [
        (0, 0),
        (1, READ_INTERVAL_NS - 1),
        (2, READ_INTERVAL_NS),
        (3, 2 * READ_INTERVAL_NS),
    ] {
        collector.read_battery(continuous_ns, &mut meter).unwrap();
        let times = ObservationTimes {
            wall_ns: continuous_ns,
            continuous_ns,
            awake_ns: continuous_ns,
        };
        fill.fill(&mut second, &collector, tick, &times, |_| {
            unreachable!("no process is read")
        });
        let value = |reading| {
            second
                .machine
                .iter()
                .find(|value| value.series.reading == reading)
                .map(|value| value.value)
        };
        seconds.push((
            value(code("battery_cycle_count")),
            second.tick.sources & SOURCE_BATTERY != 0,
            value(detail::BATTERY_AGE_NS),
            value(detail::BATTERY_REGISTRY_ID),
        ));
    }

    assert_eq!(
        seconds,
        [
            (Some(11), true, Some(0), Some(81)),
            (Some(11), false, Some(59_999_999_999), Some(81)),
            (None, false, None, None),
            (Some(11), true, Some(0), Some(82))
        ]
    );
}

#[test]
fn a_tick_s_fill_allocates_nothing() {
    // Goal: filling a tick's second allocates nothing, so every tick costs the same
    // (coding-style.md, Memory).
    // Method: read this Mac with every source and identity, then count the allocator calls
    // while the second tick fills its second.
    let timebase = crate::clock::Timebase::read().unwrap();
    let mut collector =
        crate::collector::Collector::new(timebase, std::time::Duration::ZERO).unwrap();
    let mut meter = crate::cost::Meter::default();
    let mut dictionary = FilesDictionary::new();
    let mut fill = SecondFill::new(&collector, crate::processes::own_pid().unwrap());
    let mut second = Second::new();
    let mut calls = 0;
    for tick in 1..=2 {
        let times = crate::recording::observation_times(timebase).unwrap();
        collector
            .read_battery(times.continuous_ns, &mut meter)
            .unwrap();
        collector
            .read_disks(times.continuous_ns, &mut meter)
            .unwrap();
        collector.read_system(&mut meter).unwrap();
        collector
            .read_with_identity(&mut meter, &mut dictionary)
            .unwrap();
        calls = crate::allocator_count::allocator_calls_in(|| {
            fill.fill(&mut second, &collector, tick, &times, |reference| {
                reference.number()
            });
        });
    }

    assert!(second.processes.len() > 1);
    assert_eq!(calls, 0);
}

#[test]
fn interning_and_a_reclaim_allocate_nothing() {
    // Goal: naming a program, new or met before, and reclaiming the dictionary allocate
    // nothing, since identity capture interns at every tick (coding-style.md, Memory).
    // Method: intern a program, then count the allocator calls of a new program, the first
    // again, and a reclaim.
    let mut dictionary = FilesDictionary::new();
    let second = Second::new();
    let fill = fill();
    intern(&mut dictionary, b"first", None);

    let calls = crate::allocator_count::allocator_calls_in(|| {
        intern(
            &mut dictionary,
            b"second",
            Some(b"/Applications/Second.app"),
        );
        intern(&mut dictionary, b"first", None);
        dictionary.reclaim(&second, &fill);
    });

    assert_eq!(calls, 0);
}

#[test]
fn a_run_reusing_pids_keeps_the_state_of_those_alive() {
    // Goal: a long run reuses entries without losing the readings of live processes.
    // Method: cycle through 90,000 PIDs twice, four replacements per tick,
    // alongside the same long-running process.
    let mut fill = SecondFill::with_room(
        Room {
            cpus: 1,
            coalitions: 1,
            processes: 10,
        },
        RECORDING_PID,
    );
    let ticks = 45_000;
    let alive = measured(creation(1, 0), 1);
    let mut left_out = 0;
    let mut last = Err(None);

    for tick in 0..ticks {
        let user_steps = 100 * tick;
        let mut read = TickRead::default().live(process(1, user_steps), alive);
        read.listing.push(1);
        for new in 0..4 {
            let pid = i32::try_from(2 + (tick * 4 + new) % 90_000).unwrap();
            let unique_id = 2 + tick * 4 + new;
            read = read.live(process(pid, 1), measured(creation(unique_id, 0), 1));
            read.listing.push(pid);
        }
        let second = second_of(&mut fill, &read, tick);
        left_out += fill.process_rows_left_out();
        last = user_time(&second.processes[0]);
    }

    assert_eq!(left_out, 0);
    assert_eq!(last, Ok(100));
}

#[test]
fn a_process_whose_slot_follows_a_gone_process_s_keeps_its_state() {
    // Goal: freeing a gone process's entry leaves the process alive whose probe passes its slot
    // findable, so it keeps the read its next change is taken from.
    // Method: read pid 1,000 and then a pid whose probe starts at the same slot, so it takes the
    // slot after, list only the second at the next tick, so the first is freed, and read the
    // second's change at the tick after.
    let mut fill = fill();
    let gone = 1_000;
    let alive = (gone + 1..100_000)
        .find(|&pid| fill.process_home(pid) == fill.process_home(gone))
        .unwrap();
    let identity = measured(creation(2, 0), 1);
    let both = TickRead::default()
        .live(process(gone, 1), measured(creation(1, 0), 1))
        .live(process(alive, 0), identity);
    second_of(&mut fill, &both, 0);
    let mut only_alive = TickRead::default().live(process(alive, 100), identity);
    only_alive.listing.push(alive);
    second_of(&mut fill, &only_alive, 1);

    let change = live_user_time(&mut fill, process(alive, 300), identity, 2);

    assert_eq!(change, Ok(200));
}

/// The pid of the recording process in a test that reads the recording process's own row.
const OWN_PID: i32 = 42;

/// The read of process `pid` that has spent `user_ns` and `system_ns` on the CPU and holds a
/// footprint of `footprint_bytes`.
fn spending(pid: i32, user_steps: u64, system_steps: u64, footprint_bytes: u64) -> Process {
    let mut read = process(pid, user_steps);
    read.usage.system_ns = time_ns(system_steps);
    read.usage.footprint_bytes = footprint_bytes;
    read
}

/// The second `fill` makes of `read` at tick `tick`, with what the recording process cost.
fn recording_second_of(fill: &mut SecondFill, read: &TickRead, tick: u64) -> Second {
    let mut second = second_of(fill, read, tick);
    fill.fill_recording(&mut second, tick);
    second
}

/// The value of the whole-Mac reading `name` in `second`, none where absent.
fn machine_value(second: &Second, name: &str) -> Option<i64> {
    second
        .machine
        .iter()
        .find(|value| value.series.reading == code(name))
        .map(|value| value.value)
}

#[test]
fn a_second_holds_the_cpu_time_the_recording_process_spent_since_the_tick_before() {
    // Goal: each second holds what the recording process itself spent on the CPU, its user
    // and system time together, so the Self page draws its cost from the files
    // (docs/recording-format.md, What one second holds).
    // Method: read the recording process at two ticks, 200 steps more user time and 50 more
    // system time at the second.
    let mut fill = fill_from(OWN_PID);
    let identity = measured(creation(7, 0), 1);
    let before = TickRead::default().live(spending(OWN_PID, 100, 20, 8_192), identity);
    recording_second_of(&mut fill, &before, 0);
    let now = TickRead::default().live(spending(OWN_PID, 300, 70, 12_288), identity);

    let second = recording_second_of(&mut fill, &now, 1);

    assert_eq!(
        machine_value(&second, "recording_cpu_ns"),
        Some(250 * TIME_STEP_NS)
    );
}

#[test]
fn a_second_holds_the_footprint_of_the_recording_process() {
    // Goal: each second holds the recording process's own memory footprint in pages, so the
    // Self page draws its cost from the files (docs/recording-format.md, What one second
    // holds).
    // Method: read the recording process at one tick.
    let mut fill = fill_from(OWN_PID);
    let read = TickRead::default().live(
        spending(OWN_PID, 100, 20, 49_152),
        measured(creation(7, 0), 1),
    );

    let second = recording_second_of(&mut fill, &read, 0);

    assert_eq!(
        machine_value(&second, "recording_footprint_bytes"),
        Some(49_152)
    );
}

#[test]
fn the_run_s_first_second_holds_no_cpu_time_of_the_recording_process() {
    // Goal: a second whose own row has no change since a tick before holds no recording CPU,
    // so the chart breaks its line rather than draw a made-up reading.
    // Method: read the recording process at the run's first tick.
    let mut fill = fill_from(OWN_PID);
    let read = TickRead::default().live(
        spending(OWN_PID, 100, 20, 8_192),
        measured(creation(7, 0), 1),
    );

    let second = recording_second_of(&mut fill, &read, 0);

    assert_eq!(machine_value(&second, "recording_cpu_ns"), None);
}

#[test]
fn a_second_without_the_recording_process_s_row_holds_none_of_its_readings() {
    // Goal: a tick that pushed no row for the recording process leaves its readings out, so the
    // recording shows a gap rather than the cost of the row an earlier tick pushed for it, or
    // of another process.
    // Method: read the recording process at one tick, then at the next tick read another
    // process in the row it took, with the recording process still listed.
    let mut fill = fill_from(OWN_PID);
    let before = TickRead::default().live(
        spending(OWN_PID, 100, 20, 8_192),
        measured(creation(7, 0), 1),
    );
    recording_second_of(&mut fill, &before, 0);
    let mut other =
        TickRead::default().live(spending(43, 300, 70, 12_288), measured(creation(8, 0), 1));
    other.listing.extend([OWN_PID, 43]);

    let second = recording_second_of(&mut fill, &other, 1);

    let readings = (
        machine_value(&second, "recording_cpu_ns"),
        machine_value(&second, "recording_footprint_bytes"),
    );
    assert_eq!(readings, (None, None));
}

#[test]
fn a_row_withholding_the_recording_process_s_system_time_gives_no_cpu_time() {
    // Goal: the recording CPU is the user and system time together, so a row that withholds
    // either gives none rather than a part of it.
    // Method: read the recording process at two ticks, its system time going back at the
    // second, so the row withholds it and holds the user time.
    let mut fill = fill_from(OWN_PID);
    let identity = measured(creation(7, 0), 1);
    let before = TickRead::default().live(spending(OWN_PID, 100, 70, 8_192), identity);
    recording_second_of(&mut fill, &before, 0);
    let now = TickRead::default().live(spending(OWN_PID, 300, 20, 8_192), identity);

    let second = recording_second_of(&mut fill, &now, 1);

    assert_eq!(machine_value(&second, "recording_cpu_ns"), None);
}

#[test]
fn a_row_withholding_the_recording_process_s_footprint_gives_no_footprint() {
    // Goal: a footprint the row withholds is left out rather than recorded as a made-up value.
    // Method: read the recording process with a footprint past an `i64`, which its row
    // withholds.
    let mut fill = fill_from(OWN_PID);
    let read = TickRead::default().live(
        spending(OWN_PID, 100, 20, u64::MAX),
        measured(creation(7, 0), 1),
    );

    let second = recording_second_of(&mut fill, &read, 0);

    assert_eq!(machine_value(&second, "recording_footprint_bytes"), None);
}

#[test]
fn a_recording_cpu_time_past_an_i64_is_left_out_and_counted() {
    // Goal: user and system time that add up past an `i64` give no recording CPU and count as
    // a value left out, so the second shows the loss rather than a wrapped reading.
    // Method: read the recording process at two ticks, the most user time a row holds and two
    // more steps of system time at the second.
    let mut fill = fill_from(OWN_PID);
    let identity = measured(creation(7, 0), 1);
    let before = TickRead::default().live(spending(OWN_PID, 0, 0, 8_192), identity);
    recording_second_of(&mut fill, &before, 0);
    let most = u64::try_from(i64::MAX / TIME_STEP_NS).unwrap();
    let now = TickRead::default().live(spending(OWN_PID, most, 2, 8_192), identity);
    let mut second = second_of(&mut fill, &now, 1);

    let left_out = fill.fill_recording(&mut second, 1);

    let cpu_ns = machine_value(&second, "recording_cpu_ns");
    assert_eq!((cpu_ns, left_out), (None, 1));
}
