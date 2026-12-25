use std::time::Duration;

use super::*;
use crate::clock::Timebase;
use crate::coalitions::programs::{Native, ProcessCalls};
use crate::collector::Collector;
use crate::collector::tests::held_child;
use crate::identity::{IdentityUnavailable, ProcessCreation, ProcessIdentity};
use crate::tracker::{Event, EventCreation, EventIdentity};

#[test]
fn a_child_reaped_during_a_membership_lookup_reaches_the_next_tick() {
    // Sweep only this process so its first coalition lookup waits for the child.
    let timebase = Timebase::read().unwrap();
    let (mut collector, _) = Collector::new_with_identity(timebase).unwrap();
    let mut lookup = HeldLookup::new(&collector, During::Membership);
    let mut pids = vec![crate::processes::own_pid().unwrap()];
    collector
        .identities
        .run(
            timebase,
            &mut collector.processes,
            &mut pids,
            &mut collector.follower,
        )
        .unwrap();

    collector
        .read_coalition_programs(None, &mut lookup)
        .unwrap();

    lookup.check_next_tick(&mut collector);
}

#[test]
fn a_child_reaped_during_a_coalition_path_lookup_reaches_the_next_tick() {
    // Hold the leader's path lookup open for the child's entire lifetime.
    check_leader(During::Path);
}

#[test]
fn a_child_reaped_during_a_leader_identity_check_reaches_the_next_tick() {
    // Start the child after reading the path and reap it before verifying the image.
    check_leader(During::Creation);
}

fn check_leader(during: During) {
    let (mut collector, _) = Collector::new_with_identity(Timebase::read().unwrap()).unwrap();
    let pid = crate::processes::own_pid().unwrap();
    let coalition = Native.coalition(pid).unwrap().unwrap();
    let identity = ProcessIdentity::Unavailable {
        creation: Some(Native.creation(pid).unwrap()),
        reason: IdentityUnavailable::Refused,
    };
    collector.events.push(Event::Start {
        pid,
        coalition: Some(coalition),
    });
    collector.event_identities.push(EventIdentity {
        pid,
        creation: EventCreation::Program(identity, None),
    });
    let mut lookup = HeldLookup::new(&collector, during);

    collector
        .read_coalition_programs(None, &mut lookup)
        .unwrap();

    let program = collector.coalition_program(coalition).unwrap();
    let executable = std::env::current_exe().unwrap();
    collector
        .programs()
        .unwrap()
        .with_program(program.number(), |name| {
            assert_eq!(
                name.executable_name,
                executable.file_name().unwrap().as_encoded_bytes()
            );
        });
    lookup.check_next_tick(&mut collector);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum During {
    Membership,
    Path,
    Creation,
}

struct HeldLookup {
    tracking: Arc<Mutex<Tracking>>,
    during: During,
    child: Option<i32>,
}

impl HeldLookup {
    fn new(collector: &Collector, during: During) -> Self {
        Self {
            tracking: Arc::clone(&collector.follower.shared),
            during,
            child: None,
        }
    }

    fn hold(&mut self, during: During) {
        if self.during != during {
            return;
        }

        let mut child = held_child();
        let started = child.child.id().cast_signed();
        drop(Follower::wait_for(&self.tracking, Some(started)));
        drop(child.child.stdin.take());
        assert!(child.wait(Duration::from_secs(10)).success());
        self.child = Some(started);
    }

    fn check_next_tick(&self, collector: &mut Collector) {
        let child = self.child.unwrap();
        collector.read_last(&mut Meter::default()).unwrap();

        let mut events = collector.events().iter().filter(|event| match event {
            Event::Start { pid, .. } | Event::Exit { pid, .. } => *pid == child,
            Event::Exec { .. } => false,
        });
        assert!(matches!(events.next(), Some(Event::Start { .. })));
        assert!(matches!(events.next(), Some(Event::Exit { .. })));
        assert!(events.next().is_none());
    }
}

impl ProcessCalls for HeldLookup {
    fn coalition(&mut self, pid: i32) -> io::Result<Option<u64>> {
        self.hold(During::Membership);
        Native.coalition(pid)
    }

    fn creation(&mut self, pid: i32) -> Option<ProcessCreation> {
        self.hold(During::Creation);
        Native.creation(pid)
    }

    fn path(&mut self, pid: i32, scratch: &mut [u8; 4096]) -> Option<usize> {
        self.hold(During::Path);
        Native.path(pid, scratch)
    }
}
