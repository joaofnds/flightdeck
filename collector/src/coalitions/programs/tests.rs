use super::*;
use crate::allocator_count::allocator_calls_in;
use crate::processes::{ExitTimeUnavailable, Unreadable, Usage, UsageOverflow};
use crate::programs::test_dictionary::TestDictionary;
use crate::tracker::{ExitSource, Noticed};

const COALITION: u64 = 395;

/// A process of the fake Mac below, and what a sweep makes of its usage.
#[derive(Clone, Copy)]
struct Running {
    pid: i32,
    creation: ProcessCreation,
    coalition: u64,
    path: &'static str,
    usage: UsageAvailability,
}

/// A process whose usage macOS refuses, with a unique id of its pid, so the lowest pid is the
/// oldest.
fn refused(pid: i32, path: &'static str) -> Running {
    Running {
        pid,
        creation: ProcessCreation {
            unique_id: u64::try_from(pid).unwrap(),
            pid_version: 1,
        },
        coalition: COALITION,
        path,
        usage: UsageAvailability::Refused,
    }
}

fn readable(pid: i32, path: &'static str) -> Running {
    Running {
        usage: UsageAvailability::Measured,
        ..refused(pid, path)
    }
}

/// The processes running now, in order of pid.
struct Processes(Vec<Running>);

impl Processes {
    fn find(&self, pid: i32) -> Option<&Running> {
        self.0.iter().find(|process| process.pid == pid)
    }
}

impl ProcessCalls for Processes {
    fn coalition(&mut self, pid: i32) -> io::Result<Option<u64>> {
        Ok(self.find(pid).map(|process| process.coalition))
    }

    fn creation(&mut self, pid: i32) -> Option<ProcessCreation> {
        self.find(pid).map(|process| process.creation)
    }

    fn path(&mut self, pid: i32, scratch: &mut [u8; 4096]) -> Option<usize> {
        let path = self.find(pid)?.path;
        if path.is_empty() {
            return None;
        }
        scratch[..path.len()].copy_from_slice(path.as_bytes());
        Some(path.len())
    }
}

/// A Mac whose ticks sweep the processes running at each.
struct Mac {
    running: Processes,
    programs: CoalitionPrograms,
    dictionary: TestDictionary,
    ticks: u64,
}

impl Mac {
    fn new() -> Self {
        Self {
            running: Processes(Vec::new()),
            programs: CoalitionPrograms::new(8),
            dictionary: TestDictionary::new(8),
            ticks: 0,
        }
    }

    /// Ticks once with `running` listed and `events` drained.
    fn tick(&mut self, running: &[Running], events: Vec<(Event, EventIdentity)>) {
        self.tick_from(running, running, events);
    }

    /// Ticks once with `listed` swept and the processes of `now` running once it was.
    fn tick_from(
        &mut self,
        listed: &[Running],
        now: &[Running],
        events: Vec<(Event, EventIdentity)>,
    ) {
        self.running = Processes(now.to_vec());
        let swept: Vec<_> = listed.iter().map(observed).collect();
        let (events, identities): (Vec<_>, Vec<_>) = events.into_iter().unzip();
        self.ticks += 1;
        self.programs
            .update_with(
                &mut self.running,
                (&swept, Turn::at(self.ticks)),
                (&events, &identities),
                &mut self.dictionary,
            )
            .unwrap();
    }

    fn name(&self) -> Option<&str> {
        self.name_of(COALITION)
    }

    fn name_of(&self, coalition: u64) -> Option<&str> {
        let program = self.programs.program_of(coalition)?;
        Some(self.named(program))
    }

    /// The name of the program that started `process`.
    fn starter(&self, process: &Running) -> Option<&str> {
        let starter = (self.programs).starter_of(process.pid, process.creation.unique_id);
        Some(self.named(starter?))
    }

    /// `noticed` as it reads where the program at `path` was read as it happened.
    fn named_at(
        &mut self,
        (event, mut identity): (Event, EventIdentity),
        path: &str,
    ) -> (Event, EventIdentity) {
        let creation = creation_of(&identity).unwrap();
        let mut bytes = None;
        split_program(path.as_bytes(), &mut bytes).unwrap();
        let mut program = None;
        let bytes = bytes.unwrap();
        (self.dictionary)
            .intern_program(&bytes, &mut program)
            .unwrap();
        let program = program.unwrap();
        identity.creation =
            EventCreation::Program(ProcessIdentity::Measured { creation, program }, None);
        (event, identity)
    }

    fn named(&self, program: ProgramReference) -> &str {
        std::str::from_utf8(self.dictionary.program(program).0).unwrap()
    }
}

/// What a sweep keeps of `process`.
fn observed(process: &Running) -> IdentityObservation {
    IdentityObservation {
        pid: process.pid,
        usage: process.usage,
        identity: unnamed(process.creation),
    }
}

fn unnamed(creation: ProcessCreation) -> ProcessIdentity {
    ProcessIdentity::Unavailable {
        creation: Some(creation),
        reason: crate::identity::IdentityUnavailable::Refused,
    }
}

fn start(process: &Running) -> (Event, EventIdentity) {
    let event = Event::Start {
        pid: process.pid,
        coalition: Some(process.coalition),
    };
    let identity = EventIdentity {
        pid: process.pid,
        creation: EventCreation::Program(unnamed(process.creation), None),
    };
    (event, identity)
}

/// The exec that made `process` run what it does.
fn exec(process: &Running) -> (Event, EventIdentity) {
    let (_, identity) = start(process);
    (Event::Exec { pid: process.pid }, identity)
}

/// The exit of `process`, with its final usage where a sweep reads it.
fn exit(process: &Running) -> (Event, EventIdentity) {
    let last = if process.usage == UsageAvailability::Measured {
        Ok(USAGE)
    } else {
        Err(Unreadable::Refused)
    };
    let event = Event::Exit {
        pid: process.pid,
        last,
        noticed: Noticed::OnExit,
    };
    let identity = EventIdentity {
        pid: process.pid,
        creation: EventCreation::Exit(ExitSource {
            creation: Ok(process.creation),
            parent: None,
            watched_unique_id: Some(process.creation.unique_id),
            exit_awake_ns: Err(ExitTimeUnavailable::Unread),
            overflow: UsageOverflow::default(),
        }),
    };
    (event, identity)
}

/// The final usage of a process, whose readings nothing here looks at.
const USAGE: Usage = Usage {
    awake_ns_at_start: 0,
    user_ns: 0,
    system_ns: 0,
    energy_nj: 0,
    instructions: 0,
    fastest_ns: 0,
    cycles: 0,
    idle_wakeups: 0,
    interrupt_wakeups: 0,
    pageins: 0,
    resident_bytes: 0,
    footprint_bytes: 0,
    disk_read_bytes: 0,
    disk_written_bytes: 0,
};

const WINDOW_SERVER: &str = "/System/Library/WindowServer";
const HELPER: &str = "/usr/libexec/helper";

#[test]
fn a_coalition_macos_reads_no_process_of_runs_its_oldest_process_s_program() {
    // Goal: the totals of a daemon and its helper count for the daemon.
    // Method: sweep two refused processes of one coalition.
    let mut mac = Mac::new();

    mac.tick(&[refused(8, WINDOW_SERVER), refused(9, HELPER)], Vec::new());

    assert_eq!(mac.name(), Some("WindowServer"));
}

#[test]
fn an_older_process_leads_whatever_its_pid() {
    // Goal: macOS reuses low pids, so the oldest process is the one with the lowest unique id.
    let mut mac = Mac::new();
    let mut reused = refused(3, HELPER);
    reused.creation.unique_id = 900;

    mac.tick(&[reused, refused(8, WINDOW_SERVER)], Vec::new());

    assert_eq!(mac.name(), Some("WindowServer"));
}

#[test]
fn the_kernel_s_coalition_runs_kernel_task() {
    // Goal: the kernel's process has no path, and its coalition is named all the same.
    let mut mac = Mac::new();

    mac.tick(&[refused(0, ""), refused(1, "/sbin/launchd")], Vec::new());

    assert_eq!(mac.name(), Some("kernel_task"));
}

#[test]
fn a_coalition_goes_by_the_new_path_of_an_app_moved_while_it_runs_within_a_minute() {
    // Goal: the totals of an App macOS refuses to read count for the App where it lies now.
    // Method: name a coalition, change its path without an exec, and tick for a minute.
    let mut mac = Mac::new();
    mac.tick(&[refused(8, WINDOW_SERVER)], Vec::new());

    for _ in 0..60 {
        mac.tick(&[refused(8, HELPER)], Vec::new());
    }

    assert_eq!(mac.name(), Some("helper"));
}

#[test]
fn a_coalition_keeps_its_name_after_the_file_of_its_program_is_deleted() {
    // Goal: the totals of an App macOS refuses to read count for it while it runs without its file.
    // Method: name a coalition, give no path of its process, and tick for a minute.
    let mut mac = Mac::new();
    mac.tick(&[refused(8, WINDOW_SERVER)], Vec::new());

    for second in 1..=60 {
        mac.tick(&[refused(8, "")], Vec::new());

        assert_eq!(mac.name(), Some("WindowServer"), "second {second}");
    }
}

#[test]
fn a_dictionary_keeps_the_program_of_a_coalition_whose_first_process_is_gone() {
    // Goal: a reclaim gives no other program the number the next tick names the coalition by.
    // Method: exit the first process of a coalition, and list the numbers a reclaim must keep.
    let mut mac = Mac::new();
    let (daemon, helper) = (refused(8, WINDOW_SERVER), refused(9, HELPER));
    mac.tick(&[daemon, helper], Vec::new());
    mac.tick(&[helper], vec![exit(&daemon)]);

    mac.tick(&[helper], Vec::new());

    let program = mac.programs.program_of(COALITION).unwrap().number();
    assert_eq!(mac.name(), Some("helper"));
    assert!(mac.programs.retained_programs().any(|kept| kept == program));
}

#[test]
fn a_coalition_keeps_the_path_its_leader_had_when_it_was_first_read() {
    // Goal: a leader's path is not read at every tick.
    // Method: change the path at the second tick without an exec. Renaming a running
    // executable can change its path while its PID version stays the same.
    let mut mac = Mac::new();
    mac.tick(&[refused(8, WINDOW_SERVER)], Vec::new());

    mac.tick(&[refused(8, HELPER)], Vec::new());

    assert_eq!(mac.name(), Some("WindowServer"));
}

#[test]
fn a_leader_that_ran_another_program_gives_the_new_one() {
    // Goal: launchd starts a program through another, so an exec names the coalition again.
    let mut mac = Mac::new();
    mac.tick(&[refused(8, "/usr/libexec/xpcproxy")], Vec::new());
    let mut executed = refused(8, WINDOW_SERVER);
    executed.creation.pid_version = 2;

    mac.tick(&[executed], Vec::new());

    assert_eq!(mac.name(), Some("WindowServer"));
}

#[test]
fn a_path_read_after_another_process_took_the_pid_names_nothing() {
    // Goal: no coalition takes the program of a process outside it.
    // Method: give the swept pid to another process before its path is read.
    let mut mac = Mac::new();
    let mut taken = refused(8, HELPER);
    taken.creation.unique_id = 900;

    mac.tick_from(&[refused(8, WINDOW_SERVER)], &[taken], Vec::new());

    assert_eq!(mac.name(), None);
}

#[test]
fn a_coalition_of_the_last_process_that_exited_keeps_its_program_for_the_tick() {
    // Goal: the totals of the tick a daemon exits in hold what it used until then.
    let mut mac = Mac::new();
    let daemon = refused(8, WINDOW_SERVER);
    mac.tick(&[daemon], Vec::new());

    mac.tick(&[], vec![exit(&daemon)]);
    let exited = mac.name().map(str::to_owned);
    mac.tick(&[], Vec::new());

    assert_eq!(exited.as_deref(), Some("WindowServer"));
    assert_eq!(mac.name(), None);
}

#[test]
fn a_coalition_of_a_process_gone_before_the_sweep_read_it_keeps_its_program_for_the_tick() {
    // Goal: the totals hold what a daemon used until it exited, though the sweep missed it.
    // Method: sweep a named daemon as gone, with its exit not drained yet.
    let mut mac = Mac::new();
    mac.tick(&[refused(8, WINDOW_SERVER)], Vec::new());
    let mut gone = refused(8, WINDOW_SERVER);
    gone.usage = UsageAvailability::Gone;

    mac.tick_from(&[gone], &[], Vec::new());

    assert_eq!(mac.name(), Some("WindowServer"));
}

#[test]
fn a_pid_that_changed_hands_names_both_coalitions() {
    // Goal: the new process belongs to its own coalition, and the old one still names the
    // totals of the tick it exited in.
    // Method: exit a daemon unread and give its pid to a process of another coalition.
    let mut mac = Mac::new();
    let daemon = refused(8, WINDOW_SERVER);
    mac.tick(&[daemon], Vec::new());
    let mut next = refused(8, HELPER);
    next.creation.unique_id = 900;
    next.coalition = COALITION + 1;

    mac.tick(&[next], vec![exit(&daemon)]);

    assert_eq!(mac.name(), Some("WindowServer"));
    assert_eq!(mac.name_of(COALITION + 1), Some("helper"));
}

#[test]
fn a_forgotten_program_is_named_again_at_the_next_tick() {
    // Goal: a dictionary's reclaim can give a number to another program, so nothing read
    // before it names a coalition after.
    // Method: forget, then tick with a dictionary that numbers another program first.
    let mut mac = Mac::new();
    mac.tick(&[refused(8, WINDOW_SERVER)], Vec::new());

    mac.programs.clear();
    mac.dictionary = TestDictionary::new(8);
    let mut other = None;
    mac.dictionary.intern_program(&KERNEL, &mut other).unwrap();
    mac.tick(&[refused(8, WINDOW_SERVER)], Vec::new());

    assert_eq!(mac.name(), Some("WindowServer"));
}

mod what_started_a_process {
    use super::*;

    const APP: &str = "/Applications/Editor.app/Contents/MacOS/Editor";
    const SHELL: &str = "/bin/zsh";
    const XPCPROXY: &str = "/usr/libexec/xpcproxy";

    /// The process of pid 8 once it ran `path` in place of the program it started as.
    fn executed(path: &'static str) -> Running {
        let mut executed = readable(8, path);
        executed.creation.pid_version = 2;
        executed
    }

    #[test]
    fn is_the_first_process_of_its_coalition() {
        // Goal: a program counts for the App that started it, through however many between, and
        // an App for itself, whether macOS gives their readings or not.
        // Method: sweep an App, a shell and a tool of one coalition and a daemon of another.
        let mut mac = Mac::new();
        let mut daemon = refused(4, WINDOW_SERVER);
        daemon.coalition = COALITION + 1;
        let [app, shell, tool] =
            [(8, APP), (9, SHELL), (10, HELPER)].map(|(pid, path)| readable(pid, path));

        mac.tick(&[daemon, app, shell, tool], Vec::new());

        for started in [app, shell, tool] {
            assert_eq!(mac.starter(&started), Some("Editor"));
        }
        assert_eq!(mac.starter(&daemon), Some("WindowServer"));
    }

    #[test]
    fn stays_the_same_once_that_process_is_gone() {
        // Goal: a server an App left running still says who started it, past a reclaim of the
        // dictionary, which must keep the App's name since nothing reads it again.
        // Method: quit the App, tick, reclaim, and start another process beside the server.
        let mut mac = Mac::new();
        let (app, server) = (readable(8, APP), readable(9, HELPER));
        mac.tick(&[app, server], Vec::new());
        let program = mac.programs.starter_of(8, 8).unwrap().number();

        mac.tick(&[server], vec![exit(&app)]);
        let quitting = mac.starter(&app).map(str::to_owned);
        let retained: Vec<_> = mac.programs.retained_programs().collect();
        let worker = readable(12, SHELL);
        mac.tick(&[server, worker], vec![start(&worker)]);

        assert_eq!(quitting.as_deref(), Some("Editor"));
        assert_eq!(retained, [program]);
        assert_eq!(mac.starter(&server), Some("Editor"));
        assert_eq!(mac.starter(&worker), Some("Editor"));
        assert_eq!(mac.starter(&app), None);
    }

    #[test]
    fn is_the_program_that_process_ran_last() {
        // Goal: launchd starts most programs through another, which is nobody's answer to what
        // started them.
        // Method: exec the first process of a coalition, then quit it, with a child beside it.
        let mut mac = Mac::new();
        let child = readable(9, HELPER);
        mac.tick(&[readable(8, XPCPROXY), child], Vec::new());
        let executed = executed(APP);

        mac.tick(&[executed, child], Vec::new());
        let running = mac.starter(&child).map(str::to_owned);
        mac.tick(&[child], vec![exit(&executed)]);

        assert_eq!(running.as_deref(), Some("Editor"));
        assert_eq!(mac.starter(&child), Some("Editor"));
    }

    #[test]
    fn is_known_of_a_process_in_the_tick_it_exits() {
        // Goal: the last readings of a process count for who started it.
        // Method: exit a tool that ran, and start and exit another between two sweeps.
        let mut mac = Mac::new();
        let (app, tool, brief) = (readable(8, APP), readable(9, HELPER), readable(10, SHELL));
        mac.tick(&[app, tool], Vec::new());

        mac.tick(&[app], vec![start(&brief), exit(&tool), exit(&brief)]);

        assert_eq!(mac.starter(&tool), Some("Editor"));
        assert_eq!(mac.starter(&brief), Some("Editor"));
    }

    #[test]
    fn is_the_oldest_left_where_the_first_was_gone_before_the_run() {
        // Goal: a recorder that starts after an App quit names the oldest process left, and keeps
        // it, since macOS says nothing of the App that is gone.
        // Method: tick first on a server and a worker without their App, then exit the server.
        let mut mac = Mac::new();
        let (server, worker) = (readable(9, HELPER), readable(10, SHELL));

        mac.tick(&[server, worker], Vec::new());
        mac.tick(&[worker], vec![exit(&server)]);

        assert_eq!(mac.starter(&worker), Some("helper"));
    }

    #[test]
    fn is_not_known_where_the_first_exited_before_its_path_was_read() {
        // Goal: what an App started never counts for itself because the App was too quick.
        // Method: start and exit an App between two sweeps, and tick on beside its child.
        let mut mac = Mac::new();
        let (app, child) = (readable(8, APP), readable(9, HELPER));

        let events = vec![start(&app), start(&child), exit(&app)];
        mac.tick(&[child], events);
        let exiting = mac.starter(&child).map(str::to_owned);
        for _tick in 0..3 {
            mac.tick(&[child], Vec::new());
        }

        assert_eq!(exiting, None);
        assert_eq!(mac.starter(&child), None);
    }

    #[test]
    fn is_what_its_start_named_where_it_exited_before_the_sweep() {
        // Goal: the name read as a process started says who started what outlives it.
        // Method: as above, with the App's name read at its start.
        let mut mac = Mac::new();
        let (app, child) = (readable(8, APP), readable(9, HELPER));

        let events = vec![mac.named_at(start(&app), APP), start(&child), exit(&app)];
        mac.tick(&[child], events);
        mac.tick(&[child], Vec::new());

        assert_eq!(mac.starter(&child), Some("Editor"));
    }

    #[test]
    fn is_not_the_program_the_first_ran_before_the_one_it_exited_in() {
        // Goal: what launchd starts a program through never counts as what started its children.
        // Method: sweep the first process before its exec, and exit it as the program after.
        let mut mac = Mac::new();
        let child = readable(9, HELPER);
        mac.tick(&[readable(8, XPCPROXY), child], Vec::new());

        mac.tick(&[child], vec![exit(&executed(APP))]);
        let exiting = mac.starter(&child).map(str::to_owned);
        mac.tick(&[child], Vec::new());

        assert_eq!(exiting, None);
        assert_eq!(mac.starter(&child), None);
    }

    #[test]
    fn is_what_its_exec_named_where_it_exited_before_the_sweep() {
        // Goal: the name read at an exec says who started what outlives the process.
        // Method: as above, with the exec drained in the tick of the exit.
        let mut mac = Mac::new();
        let child = readable(9, HELPER);
        mac.tick(&[readable(8, XPCPROXY), child], Vec::new());

        let executed = executed(APP);
        let exec = mac.named_at(exec(&executed), APP);
        mac.tick(&[child], vec![exec, exit(&executed)]);
        mac.tick(&[child], Vec::new());

        assert_eq!(mac.starter(&child), Some("Editor"));
    }

    #[test]
    fn is_not_known_after_an_exec_until_its_new_path_is() {
        // Goal: a path macOS does not give after an exec leaves nobody named, not the program
        // before it.
        // Method: exec the first process, first without a path and then with one.
        let mut mac = Mac::new();
        let child = readable(9, HELPER);
        mac.tick(&[readable(8, XPCPROXY), child], Vec::new());

        mac.tick(&[executed(""), child], Vec::new());
        let unread = mac.starter(&child).map(str::to_owned);
        mac.tick(&[executed(APP), child], Vec::new());

        assert_eq!(unread, None);
        assert_eq!(mac.starter(&child), Some("Editor"));
    }

    #[test]
    fn is_not_known_while_its_path_is_not() {
        // Goal: a path macOS does not give names nobody, and is asked for again.
        // Method: sweep an App whose path fails, then one whose path reads.
        let mut mac = Mac::new();
        let child = readable(9, HELPER);

        mac.tick(&[readable(8, ""), child], Vec::new());
        let unread = mac.starter(&child).map(str::to_owned);
        mac.tick(&[readable(8, APP), child], Vec::new());

        assert_eq!(unread, None);
        assert_eq!(mac.starter(&child), Some("Editor"));
    }

    #[test]
    fn is_not_another_process_s_that_took_the_pid() {
        // Goal: a pid macOS gave again does not carry who started the process before.
        // Method: ask by the pid of a process met and the unique ID of another.
        let mut mac = Mac::new();
        mac.tick(&[readable(8, APP)], Vec::new());

        assert!(mac.programs.starter_of(8, 900).is_none());
    }
}

#[test]
fn only_a_coalition_macos_refused_a_process_of_needs_its_totals() {
    // Goal: a tick reads the totals of the coalitions they can count for an App of, now or once
    // the last process macOS gives a reading of is gone, and of no other.
    // Method: sweep a coalition of readable processes, one of refused ones and one of both.
    let mut mac = Mac::new();
    let in_coalition = |process: Running, coalition| Running {
        coalition,
        ..process
    };

    mac.tick(
        &[
            in_coalition(readable(6, HELPER), 1),
            in_coalition(refused(7, HELPER), 2),
            in_coalition(readable(8, HELPER), 3),
            in_coalition(refused(9, HELPER), 3),
        ],
        Vec::new(),
    );

    let refused: Vec<_> = mac.programs.coalitions_refused().collect();
    assert_eq!(refused, [2, 3]);
}

#[test]
fn a_coalition_of_a_refused_process_needs_its_totals_until_the_tick_it_ended_in() {
    // Goal: what a daemon used in its last second counts, and nothing is read of it after.
    // Method: exit a refused process, then tick once more.
    let mut mac = Mac::new();
    let daemon = refused(8, WINDOW_SERVER);
    mac.tick(&[daemon], Vec::new());

    let ticks = [vec![exit(&daemon)], Vec::new()].map(|events| {
        mac.tick(&[], events);
        mac.programs.coalitions_refused().collect::<Vec<_>>()
    });

    assert_eq!(ticks, [vec![COALITION], Vec::new()]);
}

#[test]
fn naming_allocates_nothing_after_startup() {
    // Goal: every tick costs the same (coding-style.md, Memory).
    // Method: count the allocator's calls over two ticks that name, exec, start and exit.
    let mut programs = CoalitionPrograms::new(8);
    let mut dictionary = TestDictionary::new(8);
    let mut running = Processes(vec![refused(8, WINDOW_SERVER), readable(9, HELPER)]);
    let swept: Vec<_> = running.0.iter().map(observed).collect();
    let (events, identities): (Vec<_>, Vec<_>) = [start(&running.0[0]), exit(&running.0[1])]
        .into_iter()
        .unzip();

    let calls = allocator_calls_in(|| {
        for _tick in 0..2 {
            programs
                .update_with(
                    &mut running,
                    (&swept, Turn::at(1)),
                    (&events, &identities),
                    &mut dictionary,
                )
                .unwrap();
        }
    });

    assert_eq!(calls, 0);
}

mod when_the_tick_read_one_of_its_processes {
    use super::*;

    #[test]
    fn a_coalition_names_no_program() {
        // Goal: a process's row and its coalition's totals never both count its usage.
        // Method: sweep a readable process beside the refused one that would lead.
        let mut mac = Mac::new();

        mac.tick(
            &[refused(8, WINDOW_SERVER), readable(9, HELPER)],
            Vec::new(),
        );

        assert_eq!(mac.name(), None);
    }

    #[test]
    fn only_that_process_s_coalition_loses_its_program() {
        // Goal: a readable process elsewhere leaves a refused coalition its program.
        // Method: sweep a refused process and a readable one of another coalition.
        let mut mac = Mac::new();
        let mut elsewhere = readable(9, HELPER);
        elsewhere.coalition = COALITION + 1;

        mac.tick(&[refused(8, WINDOW_SERVER), elsewhere], Vec::new());

        assert_eq!(mac.name(), Some("WindowServer"));
        assert_eq!(mac.name_of(COALITION + 1), None);
    }

    #[test]
    fn a_coalition_names_no_program_in_the_tick_that_process_exits() {
        // Goal: a process's last row holds what it used since the tick before.
        let mut mac = Mac::new();
        let child = readable(9, HELPER);
        mac.tick(&[refused(8, WINDOW_SERVER), child], Vec::new());

        mac.tick(&[refused(8, WINDOW_SERVER)], vec![exit(&child)]);
        let exited = mac.name().map(str::to_owned);
        mac.tick(&[refused(8, WINDOW_SERVER)], Vec::new());

        assert_eq!(exited, None);
        assert_eq!(mac.name(), Some("WindowServer"));
    }

    #[test]
    fn a_coalition_names_no_program_where_no_sweep_met_that_process() {
        // Goal: a process that starts and exits between two sweeps still has a row.
        let mut mac = Mac::new();
        let child = readable(9, HELPER);
        mac.tick(&[refused(8, WINDOW_SERVER)], Vec::new());

        mac.tick(
            &[refused(8, WINDOW_SERVER)],
            vec![start(&child), exit(&child)],
        );

        assert_eq!(mac.name(), None);
    }

    #[test]
    fn a_coalition_names_no_program_where_the_sweep_lost_that_process_before_its_exit() {
        // Goal: the tick that drains an exit counts the process from its start, though the sweep
        // before listed it and could not read it.
        // Method: sweep a child as gone in the tick that saw it start, then drain its exit.
        let mut mac = Mac::new();
        let daemon = refused(8, WINDOW_SERVER);
        let child = readable(9, HELPER);
        let gone = Running {
            usage: UsageAvailability::Gone,
            ..child
        };
        mac.tick_from(&[daemon, gone], &[daemon], vec![start(&child)]);

        mac.tick(&[daemon], vec![exit(&child)]);

        assert_eq!(mac.name(), None);
    }

    #[test]
    fn a_coalition_names_no_program_where_that_process_ran_another_and_is_gone_since() {
        // Goal: an exec changes a process's creation and not whose totals hold what it used.
        // Method: sweep a child under another PID version than its start gave, and end it
        // before its coalition can be asked again.
        let mut mac = Mac::new();
        let daemon = refused(8, WINDOW_SERVER);
        let child = readable(9, HELPER);
        let mut executed = child;
        executed.creation.pid_version = 2;
        mac.tick(&[daemon], Vec::new());

        mac.tick_from(&[daemon, executed], &[daemon], vec![start(&child)]);

        assert_eq!(mac.name(), None);
    }

    #[test]
    fn a_coalition_names_no_program_where_that_process_started_after_the_sweep_before() {
        // Goal: a start the tick before drained after its sweep still says whose exit this is.
        let mut mac = Mac::new();
        let child = readable(9, HELPER);
        mac.tick(&[refused(8, WINDOW_SERVER)], vec![start(&child)]);

        mac.tick(&[refused(8, WINDOW_SERVER)], vec![exit(&child)]);

        assert_eq!(mac.name(), None);
    }

    #[test]
    fn a_coalition_names_no_program_where_that_process_is_gone_since() {
        // Goal: a process read just before it exited has a row, and macOS no longer says its
        // coalition.
        // Method: sweep a child whose start this tick saw, on a pid below one met before, and
        // end it before its coalition can be asked.
        let mut mac = Mac::new();
        mac.tick(&[refused(8, WINDOW_SERVER)], Vec::new());
        let mut child = readable(7, HELPER);
        child.creation.unique_id = 900;

        mac.tick_from(
            &[child, refused(8, WINDOW_SERVER)],
            &[refused(8, WINDOW_SERVER)],
            vec![start(&child)],
        );

        assert_eq!(mac.name(), None);
    }

    #[test]
    fn a_coalition_names_no_program_where_that_process_gave_up_root_before_it_exited() {
        // Goal: macOS can refuse a process to the sweep and give its final usage, which has a row.
        let mut mac = Mac::new();
        let child = refused(9, HELPER);
        mac.tick(&[refused(8, WINDOW_SERVER), child], Vec::new());

        mac.tick(
            &[refused(8, WINDOW_SERVER), child],
            vec![exit(&readable(9, HELPER))],
        );

        assert_eq!(mac.name(), None);
    }

    #[test]
    fn a_child_that_started_after_the_sweep_changes_nothing() {
        // Goal: a daemon keeps the tick in which it starts a process macOS lets the next one read.
        // Method: drain the start of a readable child the sweep did not list while it runs.
        let mut mac = Mac::new();
        let daemon = refused(8, WINDOW_SERVER);
        let child = readable(9, HELPER);

        mac.tick_from(&[daemon], &[daemon, child], vec![start(&child)]);

        assert_eq!(mac.name(), Some("WindowServer"));
    }

    #[test]
    fn a_child_whose_usage_macos_refused_at_its_exit_changes_nothing() {
        // Goal: a process macOS never gave a reading of has no row that counts it twice.
        // Method: exit a refused child with its final usage refused too.
        let mut mac = Mac::new();
        let child = refused(9, HELPER);
        mac.tick(&[refused(8, WINDOW_SERVER), child], Vec::new());

        mac.tick(&[refused(8, WINDOW_SERVER)], vec![exit(&child)]);

        assert_eq!(mac.name(), Some("WindowServer"));
    }
}

#[test]
fn gives_the_refused_processes_a_coalition_still_has() {
    // Goal: a coalition's memory is that of the processes it has now, so one that exited since
    // the tick before is left out, though it counts among those that name the coalition, and so
    // is one of another coalition.
    // Method: run three processes of one coalition and one of another, and end one of the three.
    let mut mac = Mac::new();
    let other = Running {
        coalition: COALITION + 1,
        ..refused(4, "/usr/libexec/other")
    };
    let [first, second, third] = [1, 2, 3].map(|pid| refused(pid, "/usr/libexec/logd"));
    mac.tick(&[first, second, third, other], vec![]);

    mac.tick(&[first, third, other], vec![exit(&second)]);

    let of_coalition: Vec<_> = mac.programs.refused_of(COALITION).collect();
    assert_eq!(of_coalition, [(1, first.creation), (3, third.creation)]);
}
