use crate::programs::ProgramDictionary;
use recording_files::open_file::Rows;
use std::ffi::{c_int, c_void};
use std::io;
use std::mem::offset_of;
use std::num::NonZeroU64;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::Duration;

use crate::clock::{self, Timebase};
use crate::coalitions;
use crate::cost::{Meter, Source};
use crate::identity::{IdentityObservation, IdentityUnavailable, ProcessCreation, ProcessIdentity};
use crate::kernel::{EPERM, ESRCH, Timespec};
use crate::processes::{self, ExitTimeUnavailable, Unreadable, Usage};
use crate::programs::{ExitAcquisition, Parent, Sighting, acquire_exit};
use crate::push_without_growing;

mod discovery_wait;
pub(crate) use discovery_wait::{Batch as DiscoveryBatch, DiscoveryWait, Next as DiscoveryNext};
pub mod staging;
pub mod stream;
mod walk;
mod watches;
mod young;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Start {
        pid: i32,
        coalition: Option<u64>,
    },
    Exec {
        pid: i32,
    },
    Exit {
        pid: i32,
        last: Result<Usage, Unreadable>,
        noticed: Noticed,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EventObservation {
    pub event: Event,
    pub identity: EventIdentity,
}

// A caller that stops reading early still consumes the whole sample.
struct ObservationsDrain<'a>(&'a mut Rows<EventObservation>);

impl Drop for ObservationsDrain<'_> {
    fn drop(&mut self) {
        self.0.clear();
    }
}

impl EventObservation {
    fn program_number(&self) -> Option<u32> {
        match self.identity.creation {
            EventCreation::Program(ProcessIdentity::Measured { program, .. }, _) => {
                Some(program.number())
            }
            _ => None,
        }
    }

    const EMPTY: Self = Self {
        event: Event::Exec { pid: 0 },
        identity: EventIdentity {
            pid: 0,
            creation: EventCreation::NotApplicable,
        },
    };
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EventKind {
    Start,
    Exec,
    Exit,
}

impl EventKind {
    fn of(event: &Event) -> Self {
        match event {
            Event::Start { .. } => Self::Start,
            Event::Exec { .. } => Self::Exec,
            Event::Exit { .. } => Self::Exit,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventIdentity {
    pub pid: i32,
    pub creation: EventCreation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventCreation {
    NotApplicable,
    /// The program observed while handling Start or Exec, not an exact exec target or time.
    /// An Exec observation is associated with the watched process creation before publication.
    Program(ProcessIdentity, Option<Parent>),
    Exit(ExitSource),
}

/// The creation bracketing the final read can differ from the one the kernel watched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitSource {
    pub creation: Result<ProcessCreation, IdentityUnavailable>,
    pub parent: Option<Parent>,
    pub watched_unique_id: Option<u64>,
    pub exit_awake_ns: Result<u64, ExitTimeUnavailable>,
    pub overflow: processes::UsageOverflow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FinalCPUUnavailable {
    Usage(Unreadable),
    Creation(IdentityUnavailable),
    NoExitWitness,
    UnverifiedWatch,
    DifferentCreation,
}

impl ExitSource {
    /// Registration verifies a lifetime across execs, even after the parent reaps it.
    pub(crate) fn watched_lifetime(&self) -> Option<NonZeroU64> {
        self.watched_unique_id.and_then(NonZeroU64::new)
    }

    /// The final image also needs a creation read after the usage read, and one before it too where
    /// the first names another process than the watch.
    pub(crate) fn watched_creation(&self) -> Result<ProcessCreation, IdentityUnavailable> {
        self.check_watch().map_err(Self::identity_reason)
    }

    fn check_watch(&self) -> Result<ProcessCreation, FinalCPUUnavailable> {
        let creation = self.creation.map_err(FinalCPUUnavailable::Creation)?;
        if creation.unique_id == 0 {
            return Err(FinalCPUUnavailable::Creation(IdentityUnavailable::Invalid));
        }

        let watched = self
            .watched_lifetime()
            .ok_or(FinalCPUUnavailable::UnverifiedWatch)?;
        if creation.unique_id != watched.get() {
            return Err(FinalCPUUnavailable::DifferentCreation);
        }

        Ok(creation)
    }

    pub fn verified(&self) -> Result<ProcessCreation, FinalCPUUnavailable> {
        let creation = self.check_watch()?;
        if processes::exit_witness(self.exit_awake_ns) != Some(true) {
            return Err(FinalCPUUnavailable::NoExitWitness);
        }

        Ok(creation)
    }

    /// The process whose usage the exit gives, for the resource row. One read while it still ran
    /// used at least that much by then, so the row needs no witnessed exit, only a reading.
    pub fn identity(&self) -> Result<ProcessCreation, IdentityUnavailable> {
        let creation = self.watched_creation()?;
        match self.exit_awake_ns {
            Err(ExitTimeUnavailable::Unread) => Err(IdentityUnavailable::Unsupported),
            Ok(_) | Err(ExitTimeUnavailable::Live | ExitTimeUnavailable::Overflow) => Ok(creation),
        }
    }

    fn identity_reason(reason: FinalCPUUnavailable) -> IdentityUnavailable {
        match reason {
            FinalCPUUnavailable::Creation(error) => error,
            FinalCPUUnavailable::DifferentCreation => IdentityUnavailable::Changed,
            _ => IdentityUnavailable::Unsupported,
        }
    }

    #[must_use]
    pub fn unwatched(creation: Result<ProcessCreation, IdentityUnavailable>) -> Self {
        Self {
            creation,
            parent: None,
            watched_unique_id: None,
            exit_awake_ns: Err(ExitTimeUnavailable::Unread),
            overflow: processes::UsageOverflow::default(),
        }
    }
}

#[derive(Debug, Default)]
pub struct ExitDiagnostics {
    pub attempted: u64,
    pub verified: u64,
    pub unavailable: u64,
    pub last_failure: Option<ExitFailure>,
}

#[derive(Debug)]
pub struct ExitFailure {
    pub pid: i32,
    pub acquisition: ExitAcquisition,
}

#[derive(Debug, Default)]
pub struct WatchDiagnostics {
    pub reads: u64,
    pub unavailable: u64,
    pub last_failure: Option<WatchFailure>,
}

#[derive(Debug, Clone, Copy)]
pub struct WatchFailure {
    pub pid: i32,
    pub error: crate::programs::CreationError,
}

const _: () = {
    assert!(size_of::<EventObservation>() == 216);
    assert!(size_of::<EventIdentity>() == 88);
    assert!(size_of::<EventObservation>() == size_of::<Event>() + size_of::<EventIdentity>());
    assert!(size_of::<WatchFailure>() <= 16);
    assert!(size_of::<WatchDiagnostics>() == 32);
};

impl From<Event> for EventObservation {
    fn from(event: Event) -> Self {
        let (pid, creation) = match &event {
            Event::Start { pid, .. } | Event::Exec { pid } => (*pid, EventCreation::NotApplicable),
            Event::Exit { pid, .. } => (
                *pid,
                EventCreation::Exit(ExitSource::unwatched(Err(IdentityUnavailable::Unsupported))),
            ),
        };

        Self {
            event,
            identity: EventIdentity { pid, creation },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Noticed {
    OnExit,
    AlreadyExited,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub forks: u64,
    pub refused_watches: u64,
    /// The walks a fork brought at once.
    pub leading_walks: u64,
    /// The walks a fork brought an interval after the last look.
    pub trailing_walks: u64,
    /// The rescans after a walk that accounted for fewer pids than the forks since the last look.
    pub short_walk_rescans: u64,
    /// The listings each tick takes, which the tracker compares as a rescan.
    pub listing_rescans: u64,
    pub dropped_starts: u64,
    pub dropped_execs: u64,
    pub dropped_exits: u64,
}

impl Counts {
    /// The rescans counted, whatever their cause.
    #[must_use]
    pub fn rescans(&self) -> u64 {
        self.short_walk_rescans + self.listing_rescans
    }

    /// The walks counted, whatever their cause.
    #[must_use]
    pub fn walks(&self) -> u64 {
        self.leading_walks + self.trailing_walks
    }

    #[must_use]
    pub fn since(&self, earlier: &Counts) -> Counts {
        assert!(earlier.forks <= self.forks);
        assert!(earlier.refused_watches <= self.refused_watches);
        assert!(earlier.leading_walks <= self.leading_walks);
        assert!(earlier.trailing_walks <= self.trailing_walks);
        assert!(earlier.short_walk_rescans <= self.short_walk_rescans);
        assert!(earlier.listing_rescans <= self.listing_rescans);
        assert!(earlier.dropped_starts <= self.dropped_starts);
        assert!(earlier.dropped_execs <= self.dropped_execs);
        assert!(earlier.dropped_exits <= self.dropped_exits);

        Counts {
            forks: self.forks - earlier.forks,
            refused_watches: self.refused_watches - earlier.refused_watches,
            leading_walks: self.leading_walks - earlier.leading_walks,
            trailing_walks: self.trailing_walks - earlier.trailing_walks,
            short_walk_rescans: self.short_walk_rescans - earlier.short_walk_rescans,
            listing_rescans: self.listing_rescans - earlier.listing_rescans,
            dropped_starts: self.dropped_starts - earlier.dropped_starts,
            dropped_execs: self.dropped_execs - earlier.dropped_execs,
            dropped_exits: self.dropped_exits - earlier.dropped_exits,
        }
    }
}

/// Admit as many events as the recording can keep. Count any excess by kind.
pub const EVENTS_PER_TICK_MAX: usize = recording_files::bounds::SECOND_EVENTS_MAX;

const _: () = assert!(EVENTS_PER_TICK_MAX > 0);

/// The room a tracker takes once, when it starts.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// The most pids a listing holds.
    pub process_limit: usize,
    /// The most process events a tick holds.
    pub events_per_tick_max: usize,
}

pub struct Tracker {
    queue: OwnedFd,
    timebase: Timebase,
    listing: Vec<i32>,
    known: Vec<Known>,
    watch_generation: u64,
    watch_diagnostics: WatchDiagnostics,
    // One walk plus one fallback listing may precede the same drain.
    discoveries: Vec<Discovery>,
    scans: u64,
    throttle: Throttle,
    timers: Vec<Kevent>,
    changes: Vec<Kevent>,
    eventlist: Vec<Kevent>,
    starts: Vec<Discovery>,
    /// Indices into this batch's eventlist, drained before the next wait or registration.
    exits: Vec<usize>,
    events: Rows<EventObservation>,
    /// The most events the tick admits, at most the capacity of `events`.
    event_room: usize,
    sample_max: usize,
    stream: Option<Box<stream::Capture>>,
    exit_diagnostics: ExitDiagnostics,
    young: young::Young,
    counts: Counts,
    /// The newest pid the tracker knows macOS handed out, which a walk starts past.
    newest: i32,
    /// The forks counted when the tracker last looked for new processes, by a walk or a listing.
    forks_looked: u64,
    /// Set for the length of every call that can fail and cleared as it succeeds, or as a signal
    /// ends its wait, so it holds after a call that returned any other error. That call left the
    /// lists and the kqueue part-way through a change, so no call follows it.
    failed: bool,
}

// The startup thread borrows the tracker while the acquisition thread opens the sources.
const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<Tracker>();
};

struct ProgramCapture<'a> {
    identities: &'a mut crate::programs::sweep::Sweep,
    dictionary: &'a mut dyn ProgramDictionary,
}

#[derive(Clone, Copy, Default)]
struct Known {
    /// The scan whose listing, subsequent walk or exit last found a process at this pid,
    /// so the next listing takes a process a walk found as one it knew.
    found_in: u64,
    watch: watches::Watch,
    /// The unique ID of the process a start already reported at this pid, zero for none, until a
    /// watch follows it. The watch needs no identity read before it then, and where an older
    /// owner's watch still holds the pid, the listing after that owner's exit watches the process
    /// without starting it again.
    started_unique_id: u64,
}

#[derive(Clone, Copy)]
struct Discovery {
    pid: i32,
    report: bool,
    /// The process a walk found there. A listing gives only its pid.
    seen: Option<Sighting>,
}

impl Known {
    // Resolve duplicates while the PID is held. A later exec read may outlive it.
    fn discover(
        &mut self,
        (pid, seen): (i32, Option<Sighting>),
        reporting: bool,
        diagnostics: &mut WatchDiagnostics,
    ) -> Discovery {
        let report = reporting && !self.follows(pid, diagnostics);
        self.watch.exited = false;
        Discovery { pid, report, seen }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Wake {
    due: bool,
    look_timer_fired: bool,
    forked: bool,
}

struct Throttle {
    interval_ticks: u64,
    looked_ticks_last: u64,
    pending: bool,
    deferred: bool,
    armed: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Look(Cause),
    ArmAt(u64),
    Wait,
}

#[derive(Debug, PartialEq, Eq)]
enum Cause {
    Leading,
    Trailing,
}

impl Throttle {
    fn new(interval_ticks: u64) -> Self {
        Self {
            interval_ticks,
            looked_ticks_last: 0,
            pending: false,
            deferred: false,
            armed: false,
        }
    }

    fn woke(&mut self, wake: Wake) {
        // A look is deferred only while one is pending.
        if self.deferred {
            assert!(self.pending);
        }

        if wake.look_timer_fired {
            self.armed = false;
        }
        if wake.forked {
            self.pending = true;
        }
    }

    fn looked(&mut self, now_ticks: u64) {
        // A look is deferred only while one is pending.
        if self.deferred {
            assert!(self.pending);
        }

        self.looked_ticks_last = now_ticks;
        self.pending = false;
        self.deferred = false;
    }

    fn step(&mut self, now_ticks: u64) -> Step {
        if self.deferred {
            assert!(self.pending);
        }

        if !self.pending {
            return Step::Wait;
        }

        if now_ticks.saturating_sub(self.looked_ticks_last) >= self.interval_ticks {
            return Step::Look(if self.deferred {
                Cause::Trailing
            } else {
                Cause::Leading
            });
        }

        self.deferred = true;
        if self.armed {
            Step::Wait
        } else {
            self.armed = true;
            let at_ticks = self.looked_ticks_last.saturating_add(self.interval_ticks);
            assert!(now_ticks <= at_ticks);
            Step::ArmAt(at_ticks)
        }
    }
}

const DEADLINE_TIMER: usize = 1;
const LOOK_TIMER: usize = 2;
/// The timers a wait arms at most, the deadline and the deferred look, each once.
const TIMER_COUNT_MAX: usize = 2;
const EVENTS_PER_WAIT_MAX: usize = 64;
/// A normal stop sends one or two signals. Bound retries even if signals keep arriving
/// faster than the kernel can return the deadline event.
const INTERRUPTS_PER_WAIT_MAX: u32 = 256;

const _: () = assert!(DEADLINE_TIMER != LOOK_TIMER);
const _: () = assert!(EVENTS_PER_WAIT_MAX > 0);
const _: () = assert!(INTERRUPTS_PER_WAIT_MAX > 0);

/// One change to a kqueue, or one event it reports, as `struct kevent` declares it.
#[repr(C)]
#[derive(Clone, Copy)]
struct Kevent {
    ident: usize,
    filter: i16,
    flags: u16,
    fflags: u32,
    data: isize,
    /// The header's `void *udata`. The tracker stores only a watch's generation in it, zero
    /// for none, and never dereferences it, so a pointer-wide integer keeps the ABI and leaves
    /// the tracker free to move to another thread.
    udata: usize,
}

const _: () = assert!(size_of::<usize>() == size_of::<*mut c_void>());
const _: () = assert!(size_of::<Kevent>() == 32);
const _: () = assert!(offset_of!(Kevent, ident) == 0);
const _: () = assert!(offset_of!(Kevent, filter) == 8);
const _: () = assert!(offset_of!(Kevent, flags) == 10);
const _: () = assert!(offset_of!(Kevent, fflags) == 12);
const _: () = assert!(offset_of!(Kevent, data) == 16);
const _: () = assert!(offset_of!(Kevent, udata) == 24);

impl Kevent {
    fn new(ident: usize, filter: i16, flags: u16, filter_flags: u32, data: isize) -> Self {
        Self {
            ident,
            filter,
            flags,
            fflags: filter_flags,
            data,
            udata: 0,
        }
    }
}

const EVFILT_PROC: i16 = -5;
const EVFILT_TIMER: i16 = -7;
const EV_ADD: u16 = 0x1;
const EV_ONESHOT: u16 = 0x10;
const EV_RECEIPT: u16 = 0x40;
const EV_ERROR: u16 = 0x4000;
const NOTE_EXIT: u32 = 0x8000_0000;
const NOTE_FORK: u32 = 0x4000_0000;
const NOTE_EXEC: u32 = 0x2000_0000;
const NOTE_ABSOLUTE: u32 = 0x8;
const NOTE_MACHTIME: u32 = 0x100;
const NOTE_MACH_CONTINUOUS_TIME: u32 = 0x80;

unsafe extern "C" {
    fn kqueue() -> c_int;
    fn kevent(
        queue: c_int,
        changes: *const Kevent,
        change_count: c_int,
        events: *mut Kevent,
        event_capacity: c_int,
        timeout: *const Timespec,
    ) -> c_int;
}

fn event_queue() -> io::Result<OwnedFd> {
    let queue = unsafe { kqueue() };
    if queue < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful kqueue call returns a fresh descriptor owned by the caller.
    Ok(unsafe { OwnedFd::from_raw_fd(queue) })
}

/// Only the sampler can take this wake. The follower has its own process queue.
pub(crate) struct SampleTimer(OwnedFd);

impl SampleTimer {
    pub(crate) fn new() -> io::Result<Self> {
        event_queue().map(Self)
    }

    /// False means an interrupted, drained wait. Charge its time before reporting the signal.
    pub(crate) fn wait(
        &mut self,
        deadline: u64,
        mut drained: impl FnMut() -> io::Result<bool>,
    ) -> io::Result<bool> {
        let timer = follow_until_timer(DEADLINE_TIMER, deadline)?;
        let mut wake = [timer];
        // As in the tracker wait, an interruption can end a drained run immediately.
        // Otherwise rearm the same absolute deadline to finish the pending sample.
        for _attempt in 0..INTERRUPTS_PER_WAIT_MAX {
            match take_events(self.0.as_raw_fd(), &[timer], &mut wake, None) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                    if drained()? {
                        return Ok(false);
                    }
                }
                Err(error) => return Err(error),
                Ok(1) if wake[0].flags & EV_ERROR != 0 => {
                    return Err(io::Error::from_raw_os_error(errno_of(wake[0].data)?));
                }
                Ok(1) if wake[0].filter == EVFILT_TIMER && wake[0].ident == DEADLINE_TIMER => {
                    return Ok(true);
                }
                Ok(_) => return Err(io::ErrorKind::InvalidData.into()),
            }
        }
        Err(io::Error::other(
            "signals repeatedly interrupted the sample timer",
        ))
    }
}

impl Tracker {
    /// The follower borrows the queue until join. Watch changes and handling
    /// each returned batch still require the tracker lock.
    pub(crate) fn queue(&self) -> &OwnedFd {
        &self.queue
    }

    /// A failed batch may have left a partial update. No thread may resume it.
    pub(crate) fn failed(&self) -> bool {
        self.failed
    }

    pub fn new(timebase: Timebase, look_interval: Duration, limits: Limits) -> io::Result<Self> {
        Self::new_following(timebase, look_interval, limits, None)
    }

    pub(crate) fn new_following(
        timebase: Timebase,
        look_interval: Duration,
        limits: Limits,
        stream: Option<stream::Capture>,
    ) -> io::Result<Self> {
        let mut tracker = Self::allocate(timebase, look_interval, limits, stream)?;
        tracker.rescan()?;
        tracker.look_end(&mut Meter::default(), None)?;
        tracker.newest = walk::newest_listed(timebase, &tracker.listing)?;

        assert_eq!(1, tracker.scans);
        assert!(tracker.timers.is_empty());
        assert!(tracker.starts.is_empty());
        assert!(tracker.exits.is_empty());
        assert!(EVENTS_PER_WAIT_MAX <= tracker.eventlist.len());
        Ok(tracker)
    }

    fn allocate(
        timebase: Timebase,
        look_interval: Duration,
        limits: Limits,
        stream: Option<stream::Capture>,
    ) -> io::Result<Self> {
        assert!(limits.process_limit > 0);
        assert!(limits.events_per_tick_max > 0);

        let Ok(interval_ns) = u64::try_from(look_interval.as_nanos()) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("a look interval of {look_interval:?} passes u64 nanoseconds"),
            ));
        };

        // Each registration fits one listing. The same receipt buffer also
        // takes up to EVENTS_PER_WAIT_MAX notices per wait.
        let listing = processes::pid_list(limits.process_limit);
        let capacity = listing.capacity();
        let known_count = usize::try_from(processes::PID_MAX).map_err(io::Error::other)? + 1;

        let queue = event_queue()?;

        let mut tracker = Self {
            queue,
            timebase,
            listing,
            known: vec![Known::default(); known_count],
            watch_generation: 0,
            watch_diagnostics: WatchDiagnostics::default(),
            discoveries: Vec::with_capacity(2 * capacity),
            scans: 0,
            throttle: Throttle::new(timebase.ticks(interval_ns)?),
            timers: Vec::with_capacity(TIMER_COUNT_MAX),
            changes: Vec::with_capacity(capacity),
            eventlist: vec![Kevent::new(0, 0, 0, 0, 0); capacity.max(EVENTS_PER_WAIT_MAX)],
            starts: Vec::with_capacity(capacity),
            exits: Vec::with_capacity(capacity),
            events: Rows::new(),
            sample_max: limits.events_per_tick_max,
            stream: None,
            event_room: limits.events_per_tick_max,
            exit_diagnostics: ExitDiagnostics::default(),
            young: young::Young::new(timebase)?,
            counts: Counts::default(),
            newest: 0,
            forks_looked: 0,
            failed: false,
        };
        if let Some(stream) = stream {
            tracker.attach(stream)?;
        } else {
            tracker.events = Rows::with_capacity(limits.events_per_tick_max);
        }
        Ok(tracker)
    }

    pub fn follow_until(&mut self, deadline_ticks: u64, meter: &mut Meter) -> io::Result<()> {
        self.follow_until_inner(deadline_ticks, meter, None)
    }

    pub fn follow_until_with_identity(
        &mut self,
        deadline_ticks: u64,
        meter: &mut Meter,
        identities: &mut crate::programs::sweep::Sweep,
        dictionary: &mut dyn ProgramDictionary,
    ) -> io::Result<()> {
        self.follow_until_inner(
            deadline_ticks,
            meter,
            Some(&mut ProgramCapture {
                identities,
                dictionary,
            }),
        )
    }

    fn follow_until_inner(
        &mut self,
        deadline_ticks: u64,
        meter: &mut Meter,
        mut capture: Option<&mut ProgramCapture<'_>>,
    ) -> io::Result<()> {
        assert!(!self.failed, "a call to the tracker failed before");
        assert!(self.timers.len() < TIMER_COUNT_MAX);
        self.failed = true;
        push_without_growing(
            &mut self.timers,
            follow_until_timer(DEADLINE_TIMER, deadline_ticks)?,
        );

        loop {
            let Some(woke) =
                self.follow_until_wake(meter, capture.as_deref_mut(), Self::follow_until_wait)?
            else {
                // Only an interruption of the wait itself leaves the tracker resumable.
                assert!(self.timers.is_empty());
                self.failed = false;
                return Err(io::ErrorKind::Interrupted.into());
            };
            assert!(self.timers.len() < TIMER_COUNT_MAX);

            if woke.due {
                assert!(self.starts.is_empty());
                assert!(self.exits.is_empty());
                // The tracker scans once as it starts, and counts each rescan since.
                assert_eq!(self.scans, 1 + self.counts.rescans());
                self.failed = false;
                return Ok(());
            }
        }
    }

    pub fn poll_with_identity(
        &mut self,
        meter: &mut Meter,
        identities: &mut crate::programs::sweep::Sweep,
        dictionary: &mut dyn ProgramDictionary,
    ) -> io::Result<()> {
        self.poll_inner(
            meter,
            Some(&mut ProgramCapture {
                identities,
                dictionary,
            }),
            Self::poll_wait,
        )
    }

    pub(crate) fn accept_batch(
        &mut self,
        meter: &mut Meter,
        identities: &mut crate::programs::sweep::Sweep,
        dictionary: &mut dyn ProgramDictionary,
        batch: &DiscoveryBatch,
    ) -> io::Result<()> {
        self.poll_inner(
            meter,
            Some(&mut ProgramCapture {
                identities,
                dictionary,
            }),
            |tracker| Ok(batch.put(&mut tracker.eventlist)),
        )
    }

    /// Handles the one batch `wait` takes as `follow_until_inner` handles a wake, but arms no
    /// deadline and leaves the timers still to arm for the next wait. A deadline's wake ends
    /// nothing here, since only a wait that an earlier signal ended left a deadline armed.
    fn poll_inner(
        &mut self,
        meter: &mut Meter,
        capture: Option<&mut ProgramCapture<'_>>,
        wait: impl FnMut(&mut Self) -> io::Result<usize>,
    ) -> io::Result<()> {
        assert!(!self.failed, "a call to the tracker failed before");
        assert!(self.timers.len() < TIMER_COUNT_MAX);
        self.failed = true;

        // A poll has no deadline to reach. If the wait was interrupted the next poll can
        // take the batch, and either way acquisition continues.
        self.follow_until_wake(meter, capture, wait)?;

        assert!(self.starts.is_empty());
        assert!(self.exits.is_empty());
        // The next wait adds its deadline to the timers left to arm.
        assert!(self.timers.len() < TIMER_COUNT_MAX);
        self.failed = false;
        Ok(())
    }

    /// Reads the processes that started lately and are due, so that one whose parent reaps it at
    /// once still counts what it used.
    pub(crate) fn read_young(&mut self, meter: &mut Meter) -> io::Result<()> {
        assert!(!self.failed, "a call to the tracker failed before");
        self.failed = true;

        let now = clock::now();
        if self.young.due().is_some_and(|due| due <= now) {
            meter.measure(Source::ExitReads, || self.young.read(now))?;
        }

        self.failed = false;
        Ok(())
    }

    /// How long a wait for the next notices may last before `read_young` has a process to read,
    /// none where it has none.
    pub(crate) fn wait_limit(&self) -> io::Result<Option<Timespec>> {
        let Some(due) = self.young.due() else {
            return Ok(None);
        };
        let wait = self
            .timebase
            .nanoseconds(due.saturating_sub(clock::now()))?;
        let wait = Duration::from_nanos(wait);
        Ok(Some(Timespec {
            tv_sec: i64::try_from(wait.as_secs()).map_err(io::Error::other)?,
            tv_nsec: i64::from(wait.subsec_nanos()),
        }))
    }

    /// The last usage `read_young` read of the process of `pid`.
    #[cfg(test)]
    pub(crate) fn young_usage(&self, pid: i32) -> Option<Usage> {
        self.young.usage_of(pid)
    }

    /// Takes the events the queue holds now, waiting for none and arming no timer.
    fn poll_wait(&mut self) -> io::Result<usize> {
        self.poll_from(0)
    }

    fn poll_from(&mut self, first: usize) -> io::Result<usize> {
        let none_pending = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let notices = &mut self.eventlist[first..EVENTS_PER_WAIT_MAX];
        let count = take_events(self.queue.as_raw_fd(), &[], notices, Some(&none_pending))?;
        // A sampler request can race the extra poll before a fallback listing.
        // The only read filter is level triggered and stays ready for the follower.
        if let Some(index) = notices[..count].iter().position(|event| {
            event.filter == discovery_wait::EVFILT_READ && event.flags & EV_ERROR == 0
        }) {
            notices.copy_within(index + 1..count, index);
            return Ok(count - 1);
        }
        Ok(count)
    }

    pub fn observe(&mut self, listing: &[i32], meter: &mut Meter) -> io::Result<()> {
        self.observe_inner(listing, meter, None)
    }

    fn observe_inner(
        &mut self,
        listing: &[i32],
        meter: &mut Meter,
        capture: Option<&mut ProgramCapture<'_>>,
    ) -> io::Result<()> {
        assert!(!self.failed, "a call to the tracker failed before");
        self.failed = true;

        meter.measure(Source::Scans, || self.compare(listing))?;
        self.counts.listing_rescans += 1;
        self.look_end(meter, capture)?;

        assert!(self.starts.is_empty());
        assert!(self.exits.is_empty());
        // The tracker scans once as it starts, and counts each rescan since.
        assert_eq!(self.scans, 1 + self.counts.rescans());
        self.failed = false;
        Ok(())
    }

    pub fn observe_with_identity(
        &mut self,
        listing: &[i32],
        meter: &mut Meter,
        identities: &mut crate::programs::sweep::Sweep,
        dictionary: &mut dyn ProgramDictionary,
    ) -> io::Result<()> {
        self.observe_inner(
            listing,
            meter,
            Some(&mut ProgramCapture {
                identities,
                dictionary,
            }),
        )
    }

    // A rescan or a wait can arrive with the sample already full. Reserve
    // scratch for one such batch, including execs still awaiting identity.
    fn attach(&mut self, stream: stream::Capture) -> io::Result<()> {
        assert!(self.events.is_empty());
        assert!(self.stream.is_none());
        let batch = self
            .starts
            .capacity()
            .max(self.exits.capacity())
            .max(EVENTS_PER_WAIT_MAX);
        self.events = Rows::mapped(self.sample_max + batch)?;
        self.stream = Some(Box::new(stream));
        Ok(())
    }

    fn batch_room(&self) -> usize {
        if self.stream.is_some() {
            self.events.capacity()
        } else {
            self.event_room
        }
    }

    // Only the ordinary sample discards the suffix. Its drop counts must
    // continue to describe the bytes that the existing appender can write.
    fn batch_complete(&mut self, first: usize) -> io::Result<()> {
        if let Some(stream) = &mut self.stream {
            for observation in &self.events[first..] {
                stream.observe(observation)?;
            }
            if self.events.len() > self.event_room {
                self.set_event_room(self.event_room);
            }
        }
        Ok(())
    }

    #[cfg(any(test, feature = "incident-probe"))]
    pub(crate) fn fill_history_burst(&mut self, tick: u64, target: u64) -> io::Result<u64> {
        let stream = self.stream.as_ref().ok_or(io::ErrorKind::InvalidInput)?;
        // Every observation consumes one sequence number even if either sink dropped it.
        let count = target
            .checked_sub(stream.observed())
            .ok_or_else(|| io::Error::other("native events exceeded the burst target"))?;
        self.replay_history_burst(tick, count)?;
        Ok(count)
    }

    #[cfg(any(test, feature = "incident-probe"))]
    pub(crate) fn replay_history_burst(&mut self, tick: u64, count: u64) -> io::Result<()> {
        // Each tick owns a disjoint range of creation IDs, even when PIDs wrap.
        const GROUPS: u64 = 100_000;
        assert!(u32::try_from(tick).is_ok());
        assert!(count <= GROUPS * 3);
        for index in 0..count.div_ceil(3) {
            let pid = 70_000 + i32::try_from(index % 30_000).unwrap_or_else(|_| unreachable!());
            let unique_id = (1_u64 << 60) + tick * GROUPS + index;
            let creation = |pid_version| ProcessCreation {
                unique_id,
                pid_version,
            };
            let program = |version| {
                EventCreation::Program(
                    ProcessIdentity::Unavailable {
                        creation: Some(creation(version)),
                        reason: IdentityUnavailable::Unsupported,
                    },
                    None,
                )
            };
            let mut admit = |event, creation| {
                self.replay_observation(EventObservation {
                    event,
                    identity: EventIdentity { pid, creation },
                })
            };

            admit(
                Event::Start {
                    pid,
                    coalition: None,
                },
                program(1),
            )?;
            if index * 3 + 1 == count {
                break;
            }
            admit(Event::Exec { pid }, program(2))?;
            if index * 3 + 2 == count {
                break;
            }
            admit(
                Event::Exit {
                    pid,
                    last: Ok(Self::replay_usage()),
                    noticed: Noticed::OnExit,
                },
                EventCreation::Exit(ExitSource {
                    exit_awake_ns: Ok(1),
                    watched_unique_id: Some(unique_id),
                    ..ExitSource::unwatched(Ok(creation(2)))
                }),
            )?;
        }

        Ok(())
    }

    #[cfg(any(test, feature = "incident-probe"))]
    fn replay_usage() -> Usage {
        Usage {
            awake_ns_at_start: 0,
            user_ns: 1,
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
        }
    }

    #[cfg(any(test, feature = "incident-probe"))]
    fn replay_observation(&mut self, input: EventObservation) -> io::Result<()> {
        let first = self.events.len();
        let room = self.batch_room();
        let kind = EventKind::of(&input.event);

        record(&mut self.events, room, &mut self.counts, kind, |event| {
            *event = input;
            Ok(())
        })?;

        self.batch_complete(first)
    }

    pub(crate) fn end_interval(&mut self) -> io::Result<Option<stream::Interval>> {
        self.stream
            .as_deref_mut()
            .map(stream::Capture::cut)
            .transpose()
    }

    pub(crate) fn drained(&self) -> bool {
        self.events.is_empty() && self.stream.as_deref().is_none_or(stream::Capture::drained)
    }

    pub(crate) fn stream_position(&self) -> Option<u64> {
        self.stream.as_deref().map(stream::Capture::through)
    }

    pub(crate) fn unread_programs(&self) -> impl Iterator<Item = u32> + '_ {
        // The stream can lose an observation or finish reading it before
        // the next sample. Neither releases the sample's reference.
        self.stream
            .as_deref()
            .into_iter()
            .flat_map(stream::Capture::unread_programs)
            .chain(
                self.events
                    .iter()
                    .filter_map(EventObservation::program_number),
            )
    }

    /// Admits at most `room` events in the tick, and never more than the tick's capacity. The
    /// tracker's start admits the exit of a process that ends before its watch before any room is
    /// given, so a room below the events already admitted drops the newest of them and counts
    /// them by kind.
    pub fn set_event_room(&mut self, room: usize) {
        self.event_room = room.min(self.sample_max);

        let kept = self.events.len().min(self.event_room);
        for dropped in &self.events[kept..] {
            count_dropped(&mut self.counts, EventKind::of(&dropped.event));
        }
        self.events.truncate(kept);
    }

    pub fn drain_observations(
        &mut self,
    ) -> impl ExactSizeIterator<Item = EventObservation> + DoubleEndedIterator + '_ {
        assert!(!self.failed, "a call to the tracker failed before");
        assert!(self.starts.is_empty());
        assert!(self.exits.is_empty());
        if let Err(error) = self.events.release_spare() {
            crate::diagnostics::error(format_args!(
                "collector: releasing observation pages: {:?}",
                error.kind()
            ));
        }
        let count = self.events.len();
        let drain = ObservationsDrain(&mut self.events);
        (0..count).map(move |index| drain.0[index])
    }

    /// The count of events admitted since the last drain, each at its place in the next drain.
    #[must_use]
    pub(crate) fn events_admitted(&self) -> usize {
        assert!(!self.failed, "a call to the tracker failed before");
        self.events.len()
    }

    /// The events admitted since the last drain, which a test reads without draining them.
    #[cfg(test)]
    pub(crate) fn observations(&self) -> &[EventObservation] {
        &self.events
    }

    #[cfg(test)]
    pub(crate) fn drain_events(&mut self) -> impl ExactSizeIterator<Item = Event> + '_ {
        self.drain_observations()
            .map(|observation| observation.event)
    }

    #[must_use]
    pub fn exit_diagnostics(&self) -> &ExitDiagnostics {
        &self.exit_diagnostics
    }

    #[must_use]
    pub fn watch_diagnostics(&self) -> &WatchDiagnostics {
        &self.watch_diagnostics
    }

    /// What the tracker has counted since it started.
    #[must_use]
    pub fn counts(&self) -> Counts {
        assert!(!self.failed, "a call to the tracker failed before");
        self.counts
    }

    #[must_use]
    pub fn last_listing(&self) -> &[i32] {
        assert!(!self.failed, "a call to the tracker failed before");
        assert!(self.listing.capacity() > 0);
        &self.listing
    }

    fn rescan(&mut self) -> io::Result<()> {
        let scans = self.scans;
        let capacity = self.listing.capacity();
        processes::list_pids(&mut self.listing)?;
        let listing = std::mem::take(&mut self.listing);
        let scanned = self.compare(&listing);
        self.listing = listing;
        assert_eq!(capacity, self.listing.capacity());
        scanned?;
        assert_eq!(scans + 1, self.scans);
        Ok(())
    }

    /// Ends a look, a walk or a listing compared: starts the interval to the next, reads the
    /// starts it queued and submits the watches it queued.
    fn look_end(
        &mut self,
        meter: &mut Meter,
        mut capture: Option<&mut ProgramCapture<'_>>,
    ) -> io::Result<()> {
        self.throttle.looked(clock::now());
        // A short walk and its listing can find disjoint sets of children. Register
        // at most one listing's worth at once, as the receipt and stream buffers require.
        for _ in 0..2 {
            self.read_starts(meter, capture.as_deref_mut())?;
            self.submit_watches(meter)?;
            if self.discoveries.is_empty() {
                return Ok(());
            }
        }
        unreachable!("one walk and one listing fit two registrations")
    }

    fn compare(&mut self, listing: &[i32]) -> io::Result<()> {
        assert!(listing.len() < self.changes.capacity());
        assert!(self.discoveries.len() <= self.changes.capacity());
        let previous = self.scans;
        self.scans += 1;
        let reporting = previous > 0;
        for &pid in listing {
            let index = known_index(pid, self.known.len())?;
            let known = &mut self.known[index];
            if known.found_in == self.scans {
                continue;
            }

            assert!(known.found_in <= previous);
            let listed_before = reporting && known.found_in == previous;
            known.found_in = self.scans;
            if listed_before {
                // A zombie holds the PID until reap. Only a live replacement can
                // start at a PID whose previous owner we saw exit.
                if !known.watch.exited || !processes::is_alive(pid)? {
                    continue;
                }
            }
            let discovery = known.discover((pid, None), reporting, &mut self.watch_diagnostics);
            push_without_growing(&mut self.discoveries, discovery);
        }
        self.forks_looked = self.counts.forks;
        Ok(())
    }

    /// Discover children first. The old notices still own the event buffer and their
    /// watches until the execs and exits have been read and published.
    fn follow_until_wake_end(
        &mut self,
        first: usize,
        (mut woke, mut count): (Wake, usize),
        meter: &mut Meter,
        mut capture: Option<&mut ProgramCapture<'_>>,
    ) -> io::Result<Wake> {
        self.throttle.woke(woke);
        let looked = match self.throttle.step(clock::now()) {
            Step::Look(cause) => {
                match cause {
                    Cause::Leading => self.counts.leading_walks += 1,
                    Cause::Trailing => self.counts.trailing_walks += 1,
                }
                if self.walk_fell_short(meter)? {
                    if !woke.due && self.discoveries.is_empty() && count < EVENTS_PER_WAIT_MAX {
                        self.before_listing(&mut woke, &mut count, meter)?;
                    }
                    self.counts.short_walk_rescans += 1;
                    meter.measure(Source::Scans, || self.rescan())?;
                }
                true
            }
            Step::ArmAt(at_ticks) => {
                push_without_growing(&mut self.timers, follow_until_timer(LOOK_TIMER, at_ticks)?);
                false
            }
            Step::Wait => false,
        };
        self.follow_until_read_execs(
            first..self.events.len(),
            count,
            meter,
            capture.as_deref_mut(),
        )?;
        let now = clock::now();
        for notice in &self.eventlist[..count] {
            if notice.filter == EVFILT_PROC && notice.fflags & NOTE_EXEC != 0 {
                self.young.exec(pid_of(notice.ident)?, now);
            }
        }
        for observation in &self.events[first..] {
            self.young.start(observation, now);
        }
        if self.stream.is_some() && self.events.len() > first {
            meter.measure(Source::Events, || self.batch_complete(first))?;
        }
        self.read_exits(meter, Noticed::OnExit)?;
        if looked {
            self.look_end(meter, capture)?;
        }
        Ok(woke)
    }

    /// Never extend a batch past a deadline it already holds. Once a walk has
    /// queued owners, a later exit could select the same PID again in the listing.
    /// Only take notices already waiting, so a later fork still gets its own look.
    fn before_listing(
        &mut self,
        woke: &mut Wake,
        count: &mut usize,
        meter: &mut Meter,
    ) -> io::Result<()> {
        assert!(!woke.due);
        assert!(self.discoveries.is_empty());
        assert!(*count < EVENTS_PER_WAIT_MAX);
        meter.measure(Source::Events, || {
            let first = *count;
            match self.poll_from(first) {
                Ok(0) => return Ok(()),
                Ok(more) => *count += more,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => return Ok(()),
                Err(error) => return Err(error),
            }
            let pending = self.handle_notices(first, *count)?;
            self.throttle.woke(pending);
            woke.due |= pending.due;
            woke.look_timer_fired |= pending.look_timer_fired;
            woke.forked |= pending.forked;
            Ok(())
        })
    }

    fn follow_until_read_execs(
        &mut self,
        retained: std::ops::Range<usize>,
        returned: usize,
        meter: &mut Meter,
        capture: Option<&mut ProgramCapture<'_>>,
    ) -> io::Result<()> {
        assert!(retained.end <= self.events.len());
        assert!(retained.len() <= EVENTS_PER_WAIT_MAX);
        assert!(returned <= EVENTS_PER_WAIT_MAX);
        let Some(capture) = capture else {
            return Ok(());
        };

        if !self.events[retained.clone()]
            .iter()
            .any(|observation| matches!(observation.event, Event::Exec { .. }))
        {
            return Ok(());
        }

        meter.measure(Source::ExecReads, || {
            follow_until_read_execs_capture(
                &mut self.events[retained],
                &self.eventlist[..returned],
                &self.known,
                capture,
            )
        })
    }

    fn read_starts(
        &mut self,
        meter: &mut Meter,
        mut capture: Option<&mut ProgramCapture<'_>>,
    ) -> io::Result<()> {
        assert!(self.starts.is_empty());
        self.changes.clear();
        if self.discoveries.is_empty() {
            return Ok(());
        }

        let first = self.events.len();
        let room = self.batch_room();
        meter.measure(Source::StartReads, || {
            let count = self.discoveries.len().min(self.changes.capacity());
            for discovery in self.discoveries.drain(..count) {
                let index = known_index(discovery.pid, self.known.len())?;
                push_without_growing(&mut self.changes, watch(index));
                if discovery.report {
                    push_without_growing(&mut self.starts, discovery);
                }
            }
            let pids = self.starts.iter().map(|start| start.pid);
            self.newest = walk::newest_after(self.newest, pids);

            for Discovery { pid, seen, .. } in self.starts.drain(..) {
                assert!(pid >= 0);
                record(
                    &mut self.events,
                    room,
                    &mut self.counts,
                    EventKind::Start,
                    |observation| {
                        observation.event = Event::Start {
                            pid,
                            coalition: None,
                        };
                        observation.identity.pid = pid;
                        observation.identity.creation = EventCreation::NotApplicable;
                        read_start(observation, seen, capture.as_deref_mut())?;
                        if let Some(unique_id) = started_unique_id(observation) {
                            let index = known_index(pid, self.known.len())?;
                            self.known[index].started_unique_id = unique_id;
                        }
                        self.young.start(observation, clock::now());
                        Ok(())
                    },
                )?;
            }

            self.batch_complete(first)
        })?;

        assert!(self.starts.is_empty());
        Ok(())
    }

    fn read_exits(&mut self, meter: &mut Meter, noticed: Noticed) -> io::Result<()> {
        // The starts are read first, so a process's start reaches the events before its exit.
        assert!(self.starts.is_empty());
        if self.exits.is_empty() {
            return Ok(());
        }

        let first = self.events.len();
        let room = self.batch_room();
        meter.measure(Source::ExitReads, || {
            for position in self.exits.drain(..) {
                let notice = &self.eventlist[position];
                let pid = pid_of(notice.ident)?;
                let index = known_index(pid, self.known.len())?;
                let known = &mut self.known[index];
                let watched = match noticed {
                    Noticed::OnExit => {
                        let generation = u64::try_from(notice.udata).map_err(io::Error::other)?;
                        known.take_exit(generation)
                    }
                    Noticed::AlreadyExited => {
                        known.watch.exited = true;
                        None
                    }
                };

                record(
                    &mut self.events,
                    room,
                    &mut self.counts,
                    EventKind::Exit,
                    |observation| {
                        read_exits_acquire(
                            self.timebase,
                            (pid, noticed),
                            watched,
                            observation,
                            &mut self.exit_diagnostics,
                        )?;
                        self.young.exit(observation);
                        Ok(())
                    },
                )?;
            }

            self.batch_complete(first)
        })?;

        assert!(self.exits.is_empty());
        Ok(())
    }

    fn submit_watches(&mut self, meter: &mut Meter) -> io::Result<()> {
        if self.changes.is_empty() {
            return Ok(());
        }

        assert!(self.exits.is_empty());
        meter.measure(Source::Watches, || {
            self.submit_watches_prepare()?;
            if self.changes.is_empty() {
                return Ok(());
            }
            let receipts = self.submit_watches_register()?;
            submit_watches_receipts(
                &self.eventlist[..receipts],
                &mut self.counts,
                &mut self.exits,
            )?;
            self.submit_watches_verify(receipts)
        })?;
        self.read_exits(meter, Noticed::AlreadyExited)?;

        assert!(self.exits.is_empty());
        Ok(())
    }

    fn submit_watches_register(&mut self) -> io::Result<usize> {
        assert!(!self.changes.is_empty());
        assert!(self.changes.len() <= self.eventlist.len());
        let count = c_int::try_from(self.changes.len()).map_err(io::Error::other)?;
        let none_pending = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let receipts = unsafe {
            kevent(
                self.queue.as_raw_fd(),
                self.changes.as_ptr(),
                count,
                self.eventlist.as_mut_ptr(),
                count,
                &raw const none_pending,
            )
        };

        let Ok(receipts) = usize::try_from(receipts) else {
            return Err(io::Error::last_os_error());
        };
        if receipts <= self.changes.len() {
            assert!(receipts <= self.eventlist.len());
            Ok(receipts)
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("kevent returned {receipts} receipts for {count} changes"),
            ))
        }
    }

    /// Takes and handles one batch. Only a signal before the wait returned a batch gives
    /// `None`. After that point even an interruption can leave partial work in the tracker.
    fn follow_until_wake(
        &mut self,
        meter: &mut Meter,
        capture: Option<&mut ProgramCapture<'_>>,
        wait: impl FnMut(&mut Self) -> io::Result<usize>,
    ) -> io::Result<Option<Wake>> {
        let first = self.events.len();
        let batch = meter
            .measure(Source::Events, || {
                let count = match self.follow_until_wake_through_signals(wait) {
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => return Ok(None),
                    result => result?,
                };
                let woke = self.handle_notices(0, count)?;
                Ok(Some((woke, count)))
            })
            .map_err(wake_failure)?;
        let Some((woke, count)) = batch else {
            return Ok(None);
        };
        self.follow_until_wake_end(first, (woke, count), meter, capture)
            .map(Some)
            .map_err(wake_failure)
    }

    fn handle_notices(&mut self, first: usize, count: usize) -> io::Result<Wake> {
        let room = self.batch_room();
        follow_until_handle(
            (&self.eventlist[..count], first),
            &mut self.events,
            room,
            &mut self.counts,
            &mut self.exits,
            |pid, notice| {
                let index = known_index(pid, self.known.len())?;
                self.known[index].note_exit(notice, self.scans);
                Ok(())
            },
        )
    }

    /// An interrupted wait can end the run before the tick drains its events. When any are
    /// pending, resume the same wait with the original timers still armed. At the retry limit
    /// return a distinct error because the recorder treats an interruption on Quit as success.
    fn follow_until_wake_through_signals(
        &mut self,
        mut wait: impl FnMut(&mut Self) -> io::Result<usize>,
    ) -> io::Result<usize> {
        for _interrupt in 0..INTERRUPTS_PER_WAIT_MAX {
            match wait(self) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted && !self.drained() => {}
                waited => return waited,
            }
        }
        // The error ends the run, so its message may allocate.
        Err(io::Error::other(format!(
            "{INTERRUPTS_PER_WAIT_MAX} signals ended one wait while the tracker held observations"
        )))
    }

    /// Arms the timers and waits for events, giving how many the list holds, or `Interrupted`
    /// where a signal ended the wait first. macOS applies the timers before it waits, so they are
    /// armed either way.
    fn follow_until_wait(&mut self) -> io::Result<usize> {
        assert!(self.timers.len() <= TIMER_COUNT_MAX);
        let taken = take_events(
            self.queue.as_raw_fd(),
            &self.timers,
            &mut self.eventlist,
            None,
        );
        match &taken {
            Err(error) if error.kind() != io::ErrorKind::Interrupted => {}
            _ => self.timers.clear(),
        }
        taken
    }
}

/// Reserve Interrupted for a resumable wait. A failure ends the run, so its message may
/// allocate. Preserve the underlying error for the recording report.
fn wake_failure(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::Interrupted {
        io::Error::other(format!(
            "processing a tracker wake was interrupted: {error}"
        ))
    } else {
        error
    }
}

/// Applies `changes` to `queue` and takes up to `EVENTS_PER_WAIT_MAX` of its events into
/// `eventlist`, waiting for the first up to `wait_limit`, giving how many it took, or
/// `Interrupted` where a signal ended the wait first.
fn take_events(
    queue: c_int,
    changes: &[Kevent],
    eventlist: &mut [Kevent],
    wait_limit: Option<&Timespec>,
) -> io::Result<usize> {
    assert!(changes.len() <= TIMER_COUNT_MAX);
    assert!(!eventlist.is_empty());
    let room = EVENTS_PER_WAIT_MAX.min(eventlist.len());
    let change_count = c_int::try_from(changes.len()).map_err(io::Error::other)?;
    let event_count_max = c_int::try_from(room).map_err(io::Error::other)?;

    #[cfg(test)]
    if wait_limit.is_none()
        && let Some(check) = tests::BEFORE_WAIT.take()
    {
        check(queue);
    }
    let count = unsafe {
        kevent(
            queue,
            changes.as_ptr(),
            change_count,
            eventlist.as_mut_ptr(),
            event_count_max,
            wait_limit.map_or(std::ptr::null(), std::ptr::from_ref),
        )
    };
    let Ok(count) = usize::try_from(count) else {
        return Err(io::Error::last_os_error());
    };

    if count <= room {
        // The caller reads the events up to `count`, which the list holds.
        assert!(count <= eventlist.len());
        Ok(count)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("kevent returned {count} events for room of {room}"),
        ))
    }
}

fn follow_until_read_execs_capture(
    observations: &mut [EventObservation],
    notices: &[Kevent],
    known: &[Known],
    capture: &mut ProgramCapture<'_>,
) -> io::Result<()> {
    assert!(observations.len() <= notices.len());
    assert!(notices.len() <= EVENTS_PER_WAIT_MAX);
    let mut notices = notices.iter().filter(|event| {
        if event.filter == EVFILT_PROC {
            event.fflags & NOTE_EXEC != 0
        } else {
            false
        }
    });
    for observation in observations {
        assert!(matches!(observation.event, Event::Exec { .. }));
        let Some(notice) = notices.next() else {
            unreachable!("each retained Exec came from this wait's notice prefix");
        };

        assert_eq!(observation.identity.pid, pid_of(notice.ident)?);
        assert_eq!(observation.identity.creation, EventCreation::NotApplicable);
        let watched = watches::notice_creation(known, notice)?;
        let mut identity = IdentityObservation {
            pid: observation.identity.pid,
            ..IdentityObservation::EMPTY
        };
        let parent = if watched.is_some() {
            capture
                .identities
                .capture(&mut identity, None, capture.dictionary, || {})
        } else {
            None
        };
        exec_identity(watched, &mut identity.identity);
        observation.identity.creation =
            EventCreation::Program(identity.identity, identity.creation().and(parent));
    }

    Ok(())
}

fn exec_identity(watched: Option<u64>, identity: &mut ProcessIdentity) {
    let creation = match &*identity {
        ProcessIdentity::Measured { creation, .. } => Some(*creation),
        ProcessIdentity::Unavailable { creation, .. } => *creation,
    };
    if let Some(watched) = watched.filter(|id| *id != 0) {
        if let Some(creation) = creation {
            if creation.unique_id == watched {
                return;
            }
        } else {
            return;
        }
    }

    *identity = ProcessIdentity::Unavailable {
        creation: None,
        reason: IdentityUnavailable::Changed,
    };
}

/// Handles the events one wait returned in its `eventlist`: records each exec among the tick's
/// `events`, up to `room` of them, queues each exit among the `exits` to read, counts each
/// fork, and returns what the wait woke for. An event that reports an error is that error.
fn follow_until_handle(
    (eventlist, first): (&[Kevent], usize),
    events: &mut Rows<EventObservation>,
    room: usize,
    counts: &mut Counts,
    exits: &mut Vec<usize>,
    mut note_exit: impl FnMut(i32, &Kevent) -> io::Result<()>,
) -> io::Result<Wake> {
    assert!(eventlist.len() <= EVENTS_PER_WAIT_MAX);
    assert!(first <= eventlist.len());
    assert!(exits.len() <= first);

    let mut wake = Wake::default();
    for (position, event) in eventlist.iter().enumerate().skip(first) {
        if event.flags & EV_ERROR != 0 {
            return Err(io::Error::from_raw_os_error(errno_of(event.data)?));
        }

        if event.filter == EVFILT_TIMER {
            if event.ident == DEADLINE_TIMER {
                wake.due = true;
            } else {
                wake.look_timer_fired = true;
            }
        } else {
            if event.filter != EVFILT_PROC {
                return Err(io::Error::other(
                    "kevent returned an unregistered process filter",
                ));
            }

            let pid = pid_of(event.ident)?;
            if event.fflags & NOTE_EXEC != 0 {
                record(events, room, counts, EventKind::Exec, |observation| {
                    observation.event = Event::Exec { pid };
                    observation.identity.pid = pid;
                    observation.identity.creation = EventCreation::NotApplicable;
                    Ok(())
                })?;
            }
            if event.fflags & NOTE_EXIT != 0 {
                note_exit(pid, event)?;
                push_without_growing(exits, position);
            }
            if event.fflags & NOTE_FORK != 0 {
                counts.forks += 1;
                wake.forked = true;
            }
        }
    }

    assert!(exits.len() <= eventlist.len());
    Ok(wake)
}

/// Reads the `receipts` one registration of watches returned: counts each watch the kernel
/// refused, and queues each process already gone among the `exits` to read. A receipt that
/// reports any other error is that error, and one without `EV_ERROR` holds no errno to read.
fn submit_watches_receipts(
    receipts: &[Kevent],
    counts: &mut Counts,
    exits: &mut Vec<usize>,
) -> io::Result<()> {
    assert!(exits.is_empty());

    for (position, receipt) in receipts.iter().enumerate() {
        let pid = pid_of(receipt.ident)?;
        if receipt.flags & EV_ERROR != 0 {
            match errno_of(receipt.data)? {
                0 => {}
                EPERM => counts.refused_watches += 1,
                ESRCH => push_without_growing(exits, position),
                error => return Err(io::Error::from_raw_os_error(error)),
            }
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the kevent receipt for pid {pid} carries no error code"),
            ));
        }
    }

    assert!(exits.len() <= receipts.len());
    Ok(())
}

/// Fill the reserved slot in place and discard it if acquisition fails, so the caller
/// never sees a partial observation.
fn record(
    events: &mut Rows<EventObservation>,
    room: usize,
    counts: &mut Counts,
    kind: EventKind,
    acquire: impl FnOnce(&mut EventObservation) -> io::Result<()>,
) -> io::Result<()> {
    assert!(room <= events.capacity());
    assert!(events.len() <= room);

    if events.len() == room {
        count_dropped(counts, kind);
        return Ok(());
    }

    let retained = events.len();
    events.prepare(retained.strict_add(1))?;
    events.push(EventObservation::EMPTY);
    let observation = &mut events[retained];
    if let Err(error) = acquire(observation) {
        events.truncate(retained);
        return Err(error);
    }

    record_assert_alignment(observation);
    assert!(EventKind::of(&observation.event) == kind);

    Ok(())
}

/// Counts an event of `kind` that the tick had no room for.
fn count_dropped(counts: &mut Counts, kind: EventKind) {
    match kind {
        EventKind::Start => counts.dropped_starts += 1,
        EventKind::Exec => counts.dropped_execs += 1,
        EventKind::Exit => counts.dropped_exits += 1,
    }
}

fn record_assert_alignment(observation: &EventObservation) {
    let pid = match &observation.event {
        Event::Start { pid, .. } | Event::Exec { pid } => {
            assert!(matches!(
                observation.identity.creation,
                EventCreation::NotApplicable | EventCreation::Program(..)
            ));
            *pid
        }
        Event::Exit { pid, .. } => {
            assert!(matches!(
                observation.identity.creation,
                EventCreation::Exit(_)
            ));
            *pid
        }
    };
    assert_eq!(observation.identity.pid, pid);
}

fn read_start(
    observation: &mut EventObservation,
    seen: Option<Sighting>,
    capture: Option<&mut ProgramCapture<'_>>,
) -> io::Result<()> {
    let pid = observation.identity.pid;
    assert!(matches!(observation.event, Event::Start { .. }));

    if let Some(capture) = capture {
        let mut identity = IdentityObservation {
            pid,
            ..IdentityObservation::EMPTY
        };
        let mut coalition = None;
        let parent = capture
            .identities
            .capture(&mut identity, seen, capture.dictionary, || {
                coalition = Some(coalitions::coalition_of(pid));
            });
        let coalition = match coalition {
            Some(coalition) => coalition?,
            None => unreachable!("acquisition always reads the coalition once"),
        };

        observation.event = Event::Start { pid, coalition };
        observation.identity.creation = EventCreation::Program(identity.identity, parent);
    } else {
        observation.event = Event::Start {
            pid,
            coalition: coalitions::coalition_of(pid)?,
        };
    }

    Ok(())
}

/// The unique ID a start read, none where macOS gave none or nothing asked for it.
fn started_unique_id(start: &EventObservation) -> Option<u64> {
    match start.identity.creation {
        EventCreation::Program(
            ProcessIdentity::Measured { creation, .. }
            | ProcessIdentity::Unavailable {
                creation: Some(creation),
                ..
            },
            _,
        ) => Some(creation.unique_id),
        _ => None,
    }
}

fn read_exits_acquire(
    timebase: Timebase,
    exit: (i32, Noticed),
    watched: Option<u64>,
    observation: &mut EventObservation,
    diagnostics: &mut ExitDiagnostics,
) -> io::Result<()> {
    let (pid, noticed) = exit;
    let ((last, mut source), acquired) = acquire_usage(timebase, pid, watched)?;
    source.watched_unique_id = watched;
    if source.watched_creation().is_err() {
        source.parent = None;
    }

    diagnostics.attempted += 1;
    if source.verified().is_ok() {
        diagnostics.verified += 1;
    } else {
        diagnostics.unavailable += 1;
        diagnostics.last_failure = Some(ExitFailure {
            pid,
            acquisition: acquired,
        });
    }
    observation.event = Event::Exit { pid, last, noticed };
    observation.identity.pid = pid;
    observation.identity.creation = EventCreation::Exit(source);

    Ok(())
}

/// A usage and what vouches for the process it belongs to, which no watch has confirmed yet.
type SourcedUsage = (Result<Usage, Unreadable>, ExitSource);

/// Reads the usage of `pid` between two readings of its creation, or before one alone where it is
/// the exited process that `watched` identifies.
fn acquire_usage(
    timebase: Timebase,
    pid: i32,
    watched: Option<u64>,
) -> io::Result<(SourcedUsage, ExitAcquisition)> {
    let mut acquired = ExitAcquisition::EMPTY;
    let mut reading = None;
    let mut exit_awake_ns = Err(ExitTimeUnavailable::Unread);
    let mut overflow = processes::UsageOverflow::default();

    acquire_exit(pid, watched, &mut acquired, || {
        reading = Some(processes::read_exit_usage(
            timebase,
            pid,
            &mut exit_awake_ns,
            &mut overflow,
        ));
        processes::exit_witness(exit_awake_ns)
    });

    let last = match reading {
        Some(reading) => reading?,
        None => unreachable!("acquire_exit always reads numeric data"),
    };
    let source = ExitSource {
        creation: acquired.bracket(),
        parent: acquired.parent,
        watched_unique_id: None,
        exit_awake_ns,
        overflow,
    };

    Ok(((last, source), acquired))
}

/// The index of `pid` in a table of `known_count` pids. A pid the table cannot hold is an
/// error, since the kernel gives no pid below 0 or past `PID_MAX`.
fn known_index(pid: i32, known_count: usize) -> io::Result<usize> {
    assert!(known_count > 0);
    let outside = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("pid {pid} is outside the known table, which holds pids below {known_count}"),
        )
    };

    let Ok(index) = usize::try_from(pid) else {
        return Err(outside());
    };
    if index < known_count {
        Ok(index)
    } else {
        Err(outside())
    }
}

/// The pid a process event or a watch's receipt names in its ident.
fn pid_of(ident: usize) -> io::Result<i32> {
    let Ok(pid) = i32::try_from(ident) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("a kevent ident of {ident} names no pid"),
        ));
    };

    Ok(pid)
}

/// The errno a kevent reports in the data of an error or a watch's receipt.
fn errno_of(data: isize) -> io::Result<i32> {
    let refused = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("a kevent error code of {data} holds no errno"),
        )
    };

    let Ok(errno) = i32::try_from(data) else {
        return Err(refused());
    };
    if errno >= 0 {
        Ok(errno)
    } else {
        Err(refused())
    }
}

/// A watch on the process at `index` in the known table, whose index is its pid.
fn watch(index: usize) -> Kevent {
    // A process event names its pid in the ident the watch gives it.
    assert!(i32::try_from(index).is_ok());

    Kevent::new(
        index,
        EVFILT_PROC,
        EV_ADD | EV_RECEIPT,
        NOTE_FORK | NOTE_EXEC | NOTE_EXIT,
        0,
    )
}

fn follow_until_timer(ident: usize, deadline_ticks: u64) -> io::Result<Kevent> {
    if ident != DEADLINE_TIMER {
        assert_eq!(LOOK_TIMER, ident);
    }

    let Ok(data) = isize::try_from(deadline_ticks) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("a deadline of {deadline_ticks} ticks passes what a kevent timer holds"),
        ));
    };

    Ok(Kevent::new(
        ident,
        EVFILT_TIMER,
        EV_ADD | EV_ONESHOT,
        NOTE_ABSOLUTE | NOTE_MACHTIME | NOTE_MACH_CONTINUOUS_TIME,
        data,
    ))
}

#[cfg(test)]
pub(crate) mod tests {
    type BeforeWait = Box<dyn FnOnce(c_int)>;
    thread_local! {
        pub(crate) static BEFORE_WAIT: std::cell::Cell<Option<BeforeWait>> = const {
            std::cell::Cell::new(None)
        };
    }

    mod admission_tests;
    mod interrupt_tests;
    mod poll_tests;
    pub(crate) mod replay;
    pub(super) mod start_tests;
    mod stream_tests;
    mod walk_tests;
    use super::*;
    use crate::clock;
    use crate::cost::Snapshot;
    use crate::kernel::EINVAL;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    const INTERVAL: Duration = Duration::from_millis(50);

    fn limits() -> Limits {
        Limits {
            process_limit: processes::process_limit().unwrap(),
            events_per_tick_max: EVENTS_PER_TICK_MAX,
        }
    }

    fn tracker(look_interval: Duration) -> Tracker {
        Tracker::new(Timebase::read().unwrap(), look_interval, limits()).unwrap()
    }

    pub(crate) fn tracker_with_event_capacity(events_per_tick_max: usize) -> Tracker {
        tracker_alone(Duration::from_hours(1), events_per_tick_max)
    }

    /// A tracker on a kqueue of its own, which watches no process until the test has it watch
    /// one, holding no event.
    fn tracker_alone(look_interval: Duration, events_per_tick_max: usize) -> Tracker {
        let mut tracker = Tracker::new(
            Timebase::read().unwrap(),
            look_interval,
            Limits {
                events_per_tick_max,
                ..limits()
            },
        )
        .unwrap();

        // Only watches installed by the test feed this queue, so unrelated process exits
        // cannot take the tiny event store's slots or satisfy an owned-child assertion.
        let queue = unsafe { kqueue() };
        tracker.queue = if queue < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(unsafe { OwnedFd::from_raw_fd(queue) })
        }
        .unwrap();

        for known in &mut tracker.known {
            known.watch = watches::Watch::default();
        }
        tracker.drain_observations().for_each(drop);
        tracker
    }

    /// The pids this Mac runs now, in a list with the room a tracker gives its own.
    fn current_listing() -> Vec<i32> {
        let mut listing = processes::pid_list(limits().process_limit);
        processes::list_pids(&mut listing).unwrap();
        listing
    }

    /// The highest pid `listing` does not hold, so no process this Mac ran when it listed.
    fn unlisted_pid(listing: &[i32]) -> i32 {
        (0..=processes::PID_MAX)
            .rev()
            .find(|pid| !listing.contains(pid))
            .expect("a pid the listing does not hold")
    }

    fn walks_from_forks(counts: &Counts) -> u64 {
        counts.walks()
    }

    fn spawn_sleeper() -> std::process::Child {
        std::process::Command::new("/bin/sleep")
            .arg("0.2")
            .spawn()
            .unwrap()
    }

    fn while_forking_every_2_ms<T>(follow: impl FnOnce() -> T) -> T {
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    std::process::Command::new("/usr/bin/true")
                        .status()
                        .unwrap();
                    std::thread::sleep(Duration::from_millis(2));
                }
            });
            // A panic in the follow stops the forks too, or the scope would wait on them forever
            // and a failing test would hang.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(follow));
            stop.store(true, Ordering::Relaxed);
            match result {
                Ok(result) => result,
                Err(panic) => std::panic::resume_unwind(panic),
            }
        })
    }

    /// A tick's event list with room for one event, which it already holds.
    fn full_event_list() -> Rows<EventObservation> {
        let mut events = Rows::with_capacity(1);
        events.push(Event::Exec { pid: 1 }.into());
        events
    }

    fn record_event(
        events: &mut Rows<EventObservation>,
        counts: &mut Counts,
        event: impl Into<EventObservation>,
    ) {
        let room = events.capacity();
        let observation = event.into();
        let kind = EventKind::of(&observation.event);
        record(events, room, counts, kind, |slot| {
            *slot = observation;
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn keeps_an_event_while_the_tick_has_room_for_it() {
        // Goal: an event is kept while the tick's list has room for it, and nothing is dropped.
        // Method: record one event into a list with room for one.
        let mut events = Rows::with_capacity(1);
        let mut counts = Counts::default();

        record_event(&mut events, &mut counts, Event::Exec { pid: 1 });

        assert_eq!(1, events.len());
        assert_eq!(Counts::default(), counts);
    }

    #[test]
    fn drops_a_start_past_the_bound_and_counts_it() {
        // Goal: a start past the tick's bound is dropped and counted as a start, and the list
        // keeps its room.
        // Method: record a start into a full list with room for one.
        let mut events = full_event_list();
        let capacity = events.capacity();
        let mut counts = Counts::default();

        let start = Event::Start {
            pid: 2,
            coalition: None,
        };
        record_event(&mut events, &mut counts, start);

        assert_eq!(1, events.len());
        assert_eq!(capacity, events.capacity());
        let dropped = Counts {
            dropped_starts: 1,
            ..Counts::default()
        };
        assert_eq!(dropped, counts);
    }

    #[test]
    fn drops_an_exec_past_the_bound_and_counts_it() {
        // Goal: an exec past the tick's bound is dropped and counted as an exec, and the list
        // keeps its room.
        // Method: record an exec into a full list with room for one.
        let mut events = full_event_list();
        let capacity = events.capacity();
        let mut counts = Counts::default();

        record_event(&mut events, &mut counts, Event::Exec { pid: 2 });

        assert_eq!(1, events.len());
        assert_eq!(capacity, events.capacity());
        let dropped = Counts {
            dropped_execs: 1,
            ..Counts::default()
        };
        assert_eq!(dropped, counts);
    }

    #[test]
    fn drops_an_exit_past_the_bound_and_counts_it() {
        // Goal: an exit past the tick's bound is dropped and counted as an exit, and the list
        // keeps its room.
        // Method: record an exit into a full list with room for one.
        let mut events = full_event_list();
        let capacity = events.capacity();
        let mut counts = Counts::default();

        let exit = EventObservation {
            event: Event::Exit {
                pid: 2,
                last: Err(Unreadable::Gone),
                noticed: Noticed::OnExit,
            },
            identity: EventIdentity {
                pid: 2,
                creation: EventCreation::Exit(ExitSource::unwatched(Ok(ProcessCreation {
                    unique_id: 71,
                    pid_version: 9,
                }))),
            },
        };
        record_event(&mut events, &mut counts, exit);

        assert_eq!(1, events.len());
        assert_eq!(capacity, events.capacity());
        assert_eq!(EventCreation::NotApplicable, events[0].identity.creation);
        let dropped = Counts {
            dropped_exits: 1,
            ..Counts::default()
        };
        assert_eq!(dropped, counts);
    }

    #[test]
    fn counts_the_events_dropped_since_an_earlier_count() {
        // Goal: the counts since an earlier count hold the starts, execs and exits dropped in
        // between, so each window reports its own drops.
        // Method: take a count from a later one that dropped a different number of each kind.
        let earlier = Counts {
            dropped_starts: 1,
            dropped_execs: 2,
            dropped_exits: 3,
            ..Counts::default()
        };
        let later = Counts {
            dropped_starts: 5,
            dropped_execs: 7,
            dropped_exits: 9,
            ..Counts::default()
        };

        let since = later.since(&earlier);

        let dropped = Counts {
            dropped_starts: 4,
            dropped_execs: 5,
            dropped_exits: 6,
            ..Counts::default()
        };
        assert_eq!(dropped, since);
    }

    #[test]
    fn keeps_a_tick_to_its_event_bound_and_counts_the_rest_as_dropped() {
        // Goal: a tick that sees more process events than the tracker's bound keeps to the
        // bound and counts the rest as dropped.
        // Method: with room for one event, follow one tick without draining while a thread forks
        // every 2 ms, each fork a start and an exit, until a dropped start or exit is counted.
        let limits = Limits {
            events_per_tick_max: 1,
            ..limits()
        };
        let mut tracker = Tracker::new(Timebase::read().unwrap(), INTERVAL, limits).unwrap();

        while_forking_every_2_ms(|| {
            follow_to_count(&mut tracker, "dropped start or exit", |counts| {
                counts.dropped_starts + counts.dropped_exits > 0
            });
        });

        assert_eq!(1, tracker.drain_events().count());
    }

    #[test]
    fn reports_a_process_limit_below_what_this_mac_runs_as_an_error() {
        // Goal: a process limit too small for the listing is an error and trips no assertion,
        // even below the events one wait takes.
        // Method: start a tracker with room for one process on this Mac, which runs hundreds.
        let limits = Limits {
            process_limit: 1,
            ..limits()
        };

        let started = Tracker::new(Timebase::read().unwrap(), INTERVAL, limits);

        let refused = started.err().map(|error| error.kind());
        assert_eq!(Some(io::ErrorKind::QuotaExceeded), refused);
    }

    #[test]
    fn refuses_a_look_interval_whose_nanoseconds_pass_u64() {
        // Goal: a rescan interval longer than u64 holds in nanoseconds is an error, rather than
        // an interval cut short to fit.
        // Method: start a tracker with the longest interval a Duration holds.
        let started = Tracker::new(Timebase::read().unwrap(), Duration::MAX, limits());

        let refused = started.err().map(|error| error.kind());
        assert_eq!(Some(io::ErrorKind::InvalidInput), refused);
    }

    #[test]
    fn refuses_a_listed_pid_past_the_pid_ceiling() {
        // Goal: a listed pid past the pid ceiling is an error, since the known table cannot
        // hold it.
        // Method: observe a listing that holds PID_MAX + 1.
        let mut tracker = tracker(INTERVAL);

        let observed = tracker.observe(&[processes::PID_MAX + 1], &mut Meter::default());

        assert_eq!(io::ErrorKind::InvalidData, observed.unwrap_err().kind());
    }

    #[test]
    #[should_panic(expected = "a call to the tracker failed before")]
    fn refuses_a_call_after_one_failed() {
        // Goal: a tracker is not used after a call to it failed, since what it holds then is
        // part-way through a change.
        // Method: observe a listing that holds a negative pid, which fails, then this Mac's.
        let mut tracker = tracker(INTERVAL);
        let listing = current_listing();
        assert!(tracker.observe(&[-1], &mut Meter::default()).is_err());

        tracker.observe(&listing, &mut Meter::default()).unwrap();
    }

    #[test]
    fn refuses_a_negative_listed_pid() {
        // Goal: a negative listed pid is an error, since the known table cannot hold it.
        // Method: observe a listing that holds -1.
        let mut tracker = tracker(INTERVAL);

        let observed = tracker.observe(&[-1], &mut Meter::default());

        assert_eq!(io::ErrorKind::InvalidData, observed.unwrap_err().kind());
    }

    /// What handling one wait's events left behind.
    struct Handled {
        wake: io::Result<Wake>,
        events: Rows<EventObservation>,
        counts: Counts,
        exits: Vec<usize>,
    }

    /// Handles `eventlist` as the events one wait returned, into lists with room for all of them.
    fn handle(eventlist: &[Kevent]) -> Handled {
        let mut events = Rows::with_capacity(EVENTS_PER_WAIT_MAX);
        let mut counts = Counts::default();
        let mut exits = Vec::with_capacity(EVENTS_PER_WAIT_MAX);

        let wake = follow_until_handle(
            (eventlist, 0),
            &mut events,
            EVENTS_PER_WAIT_MAX,
            &mut counts,
            &mut exits,
            |_, _| Ok(()),
        );

        Handled {
            wake,
            events,
            counts,
            exits,
        }
    }

    fn process_event(ident: usize, filter_flags: u32) -> Kevent {
        Kevent::new(ident, EVFILT_PROC, 0, filter_flags, 0)
    }

    fn timer_event(ident: usize) -> Kevent {
        Kevent::new(ident, EVFILT_TIMER, 0, 0, 1)
    }

    /// What reading one registration's receipts left behind.
    struct ReceiptsRead {
        result: io::Result<()>,
        counts: Counts,
        exits: Vec<usize>,
    }

    /// Reads `receipts` as the receipts one registration returned, into a list with room for all
    /// of them.
    fn read_receipts(receipts: &[Kevent]) -> ReceiptsRead {
        let mut counts = Counts::default();
        let mut exits = Vec::with_capacity(receipts.len());

        let result = submit_watches_receipts(receipts, &mut counts, &mut exits);

        ReceiptsRead {
            result,
            counts,
            exits,
        }
    }

    /// The receipt the kernel returns for a watch on `ident`, reporting `errno`, with
    /// `EV_ERROR` set as macOS 27.0.1 sets it on every receipt. It sets the ident after
    /// `watch` builds the rest, since `watch` takes only an ident that names a pid, and a
    /// receipt can name any.
    fn receipt(ident: usize, errno: isize) -> Kevent {
        let mut receipt = watch(0);
        receipt.ident = ident;
        receipt.flags |= EV_ERROR;
        receipt.data = errno;
        receipt
    }

    #[test]
    fn counts_a_watch_the_kernel_refused() {
        // Goal: a watch the kernel refused is counted as refused, and its process is not queued
        // as gone.
        // Method: read one receipt that reports EPERM, which no watch a test makes draws.
        let read = read_receipts(&[receipt(7, isize::try_from(EPERM).unwrap())]);

        read.result.unwrap();
        assert_eq!(1, read.counts.refused_watches);
        assert!(read.exits.is_empty());
    }

    #[test]
    fn queues_a_watch_on_a_process_already_gone_as_already_exited() {
        // Goal: a watch on a process that exited before the watch took is queued as an exit to
        // read, noticed as already exited.
        // Method: read one receipt that reports ESRCH.
        let read = read_receipts(&[receipt(7, isize::try_from(ESRCH).unwrap())]);

        read.result.unwrap();
        assert_eq!(vec![0], read.exits);
    }

    #[test]
    fn refuses_a_receipt_without_an_error_code() {
        // Goal: a receipt without EV_ERROR, whose data then holds no errno, is an error of
        // invalid data, rather than its data read as an errno.
        // Method: read one receipt with EV_ERROR cleared and data 0, which reads as a watch taken.
        let mut taken = receipt(7, 0);
        taken.flags &= !EV_ERROR;

        let read = read_receipts(&[taken]);

        assert_eq!(io::ErrorKind::InvalidData, read.result.unwrap_err().kind());
    }

    #[test]
    fn refuses_a_receipt_whose_ident_names_no_pid() {
        // Goal: a receipt whose ident is past what a pid's i32 holds is an error, rather than
        // pid -1.
        // Method: read one receipt whose ident is the first past i32::MAX.
        let ident = usize::try_from(i32::MAX).unwrap() + 1;

        let read = read_receipts(&[receipt(ident, 0)]);

        assert_eq!(io::ErrorKind::InvalidData, read.result.unwrap_err().kind());
    }

    #[test]
    fn refuses_a_receipt_error_code_no_errno_holds() {
        // Goal: a receipt's error code past what an errno's i32 holds is an error of invalid
        // data, rather than EINVAL.
        // Method: read one receipt whose code is the first past i32::MAX.
        let data = isize::try_from(i32::MAX).unwrap() + 1;

        let read = read_receipts(&[receipt(7, data)]);

        assert_eq!(io::ErrorKind::InvalidData, read.result.unwrap_err().kind());
    }

    #[test]
    fn records_an_exec_under_its_pid() {
        // Goal: an exec a wait receives is recorded among the tick's events under its pid.
        // Method: handle one exec event.
        let handled = handle(&[process_event(7, NOTE_EXEC)]);

        assert!(
            matches!(
                handled.events[..],
                [EventObservation {
                    event: Event::Exec { pid: 7 },
                    ..
                }]
            ),
            "{:?}",
            handled.events
        );
    }

    #[test]
    fn queues_an_exit_to_read_as_noticed_on_exit() {
        // Goal: an exit a wait receives is queued to read, noticed as it exited.
        // Method: handle one exit event.
        let handled = handle(&[process_event(7, NOTE_EXIT)]);

        assert_eq!(vec![0], handled.exits);
    }

    #[test]
    fn counts_each_fork_and_wakes_for_them() {
        // Goal: each fork a wait receives is counted, and the wake carries them to the throttle.
        // Method: handle two fork events.
        let fork = process_event(7, NOTE_FORK);

        let handled = handle(&[fork, fork]);

        let forked = Wake {
            forked: true,
            ..Wake::default()
        };
        assert_eq!(forked, handled.wake.unwrap());
        assert_eq!(2, handled.counts.forks);
    }

    #[test]
    fn wakes_due_when_the_deadline_timer_fires() {
        // Goal: the deadline timer firing makes the wake due, and nothing else.
        // Method: handle the deadline timer's event.
        let handled = handle(&[timer_event(DEADLINE_TIMER)]);

        let due = Wake {
            due: true,
            ..Wake::default()
        };
        assert_eq!(due, handled.wake.unwrap());
    }

    #[test]
    fn wakes_for_the_look_timer_when_it_fires() {
        // Goal: the look timer firing is carried to the throttle, and nothing else.
        // Method: handle the look timer's event.
        let handled = handle(&[timer_event(LOOK_TIMER)]);

        let fired = Wake {
            look_timer_fired: true,
            ..Wake::default()
        };
        assert_eq!(fired, handled.wake.unwrap());
    }

    #[test]
    fn reports_the_error_a_received_event_carries() {
        // Goal: an event a wait receives flagged as an error is that error.
        // Method: handle an error event that carries ESRCH.
        let failed = Kevent::new(7, EVFILT_PROC, EV_ERROR, 0, isize::try_from(ESRCH).unwrap());

        let handled = handle(&[failed]);

        assert_eq!(Some(ESRCH), handled.wake.unwrap_err().raw_os_error());
    }

    #[test]
    fn refuses_a_received_error_code_no_errno_holds() {
        // Goal: an error code past what an errno's i32 holds is an error of invalid data,
        // rather than EINVAL.
        // Method: handle an error event whose code is the first past i32::MAX.
        let data = isize::try_from(i32::MAX).unwrap() + 1;
        let failed = Kevent::new(7, EVFILT_PROC, EV_ERROR, 0, data);

        let handled = handle(&[failed]);

        assert_eq!(io::ErrorKind::InvalidData, handled.wake.unwrap_err().kind());
    }

    #[test]
    fn refuses_a_received_error_code_below_zero() {
        // Goal: an error code below zero, which no errno is, is an error of invalid data,
        // rather than an OS error with a negative code.
        // Method: handle an error event whose code is -1.
        let failed = Kevent::new(7, EVFILT_PROC, EV_ERROR, 0, -1);

        let handled = handle(&[failed]);

        assert_eq!(io::ErrorKind::InvalidData, handled.wake.unwrap_err().kind());
    }

    #[test]
    fn refuses_a_received_process_event_whose_ident_names_no_pid() {
        // Goal: a process event whose ident is past what a pid's i32 holds is an error, rather
        // than pid -1.
        // Method: handle an exec event whose ident is the first past i32::MAX.
        let ident = usize::try_from(i32::MAX).unwrap() + 1;

        let handled = handle(&[process_event(ident, NOTE_EXEC)]);

        assert_eq!(io::ErrorKind::InvalidData, handled.wake.unwrap_err().kind());
    }

    #[test]
    fn refuses_an_exit_whose_pid_is_outside_the_known_table() {
        // Goal: an exit queued for a pid the known table cannot hold is an error, rather than
        // an exit skipped.
        // Method: queue an exit for PID_MAX + 1 and read the exits. Every exit the kernel
        // reports names a pid the tracker watched, so only a test queues one.
        let mut tracker = tracker(INTERVAL);
        tracker.eventlist[0] =
            process_event(usize::try_from(processes::PID_MAX + 1).unwrap(), NOTE_EXIT);
        tracker.exits.push(0);

        let read = tracker.read_exits(&mut Meter::default(), Noticed::OnExit);

        assert_eq!(io::ErrorKind::InvalidData, read.unwrap_err().kind());
    }

    #[test]
    fn reports_an_error_a_watch_receipt_carries_besides_refused_and_gone() {
        // Goal: a receipt that carries an error other than a refused watch or a gone process is
        // that error.
        // Method: register a change whose filter kqueue does not know, which draws EINVAL. Every
        // watch the tracker builds is one kqueue takes, so only a test registers one.
        let mut tracker = tracker(INTERVAL);
        tracker.changes.clear();
        tracker.known[1].watch.active = false;
        tracker
            .changes
            .push(Kevent::new(1, -99, EV_ADD | EV_RECEIPT, 0, 0));

        let submitted = tracker.submit_watches(&mut Meter::default());

        assert_eq!(Some(EINVAL), submitted.unwrap_err().raw_os_error());
    }

    #[test]
    fn refuses_a_deadline_a_kevent_timer_cannot_take() {
        // Goal: a deadline past what a kevent timer's isize holds is an error, rather than a
        // timer armed at isize::MAX, which never fires.
        // Method: follow until the latest deadline a u64 holds.
        let mut tracker = tracker(INTERVAL);

        let followed = tracker.follow_until(u64::MAX, &mut Meter::default());

        assert_eq!(io::ErrorKind::InvalidInput, followed.unwrap_err().kind());
    }

    fn follow_for(tracker: &mut Tracker, meter: &mut Meter, millis: u64) {
        let timebase = Timebase::read().unwrap();
        tracker
            .follow_until(
                clock::now() + timebase.ticks(millis * 1_000_000).unwrap(),
                meter,
            )
            .unwrap();
    }

    /// The most steps a test follows the tracker for while it waits on an outcome. A count of
    /// steps rather than a time bounds the wait, so a slow machine only stretches it.
    const STEPS_MAX: u32 = 100;
    const STEP_MS: u64 = 100;

    /// Follows `tracker` a step at a time until it reports the `awaited` event, and returns the
    /// drained events about the child `awaited` names from this call alone, so one wait never
    /// ends on an event an earlier wait drained. Fails after `STEPS_MAX` steps, naming that
    /// event and the child's events.
    fn follow_to_event(tracker: &mut Tracker, meter: &mut Meter, awaited: Awaited) -> Vec<Event> {
        let mut events = Vec::new();
        for _ in 0..STEPS_MAX {
            follow_for(tracker, meter, STEP_MS);
            let about_child = tracker
                .drain_events()
                .filter(|event| pid_of_event(event) == awaited.pid());
            events.extend(about_child);
            if events.iter().any(|event| awaited.is(event)) {
                return events;
            }
        }
        panic!("no {awaited:?} after {STEPS_MAX} steps of {STEP_MS} ms: {events:?}");
    }

    /// An event a test waits for, about the child it names by its pid.
    #[derive(Debug, Clone, Copy)]
    enum Awaited {
        Start(i32),
        Exit(i32),
    }

    impl Awaited {
        fn pid(self) -> i32 {
            match self {
                Awaited::Start(pid) | Awaited::Exit(pid) => pid,
            }
        }

        fn is(self, event: &Event) -> bool {
            match (self, event) {
                (Awaited::Start(pid), Event::Start { .. })
                | (Awaited::Exit(pid), Event::Exit { .. }) => pid_of_event(event) == pid,
                _ => false,
            }
        }
    }

    fn pid_of_event(event: &Event) -> i32 {
        match event {
            Event::Start { pid, .. } | Event::Exec { pid } | Event::Exit { pid, .. } => *pid,
        }
    }

    /// Follows `tracker` a step at a time, draining nothing, until its counts satisfy
    /// `is_reached`. Fails after `STEPS_MAX` steps, naming the count by its `description`.
    fn follow_to_count(
        tracker: &mut Tracker,
        description: &str,
        is_reached: impl Fn(&Counts) -> bool,
    ) {
        for _ in 0..STEPS_MAX {
            follow_for(tracker, &mut Meter::default(), STEP_MS);
            if is_reached(&tracker.counts()) {
                return;
            }
        }
        panic!(
            "no {description} after {STEPS_MAX} steps of {STEP_MS} ms: {:?}",
            tracker.counts()
        );
    }

    /// Spawns `program` with its stdin on a pipe this test holds, so a child that reads it
    /// waits there until `release`.
    fn spawn_held(program: &str, args: &[&str]) -> std::process::Child {
        std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::inherit())
            .stderr(std::process::Stdio::inherit())
            .spawn()
            .unwrap()
    }

    /// Lets a held child go on, by closing the pipe it reads.
    fn release(child: &mut std::process::Child) {
        let stdin = child.stdin.take().expect("a held child's stdin");
        drop(stdin);
    }

    #[test]
    fn reports_a_child_exiting_with_its_final_usage() {
        // Goal: a child the tracker follows is reported as an exit that carries the CPU time it
        // used, noticed as it exited.
        // Method: hold a child on its stdin until the tracker reports its start, which comes
        // after the tracker watches it, then let it exit and follow until its exit. The child is
        // reaped only after that, since its usage is read from the unreaped child.
        let mut tracker = tracker(INTERVAL);
        let mut child = spawn_held("/bin/cat", &[]);
        let pid = child.id().cast_signed();
        follow_to_event(&mut tracker, &mut Meter::default(), Awaited::Start(pid));

        release(&mut child);
        let released = follow_to_event(&mut tracker, &mut Meter::default(), Awaited::Exit(pid));
        child.wait().unwrap();

        let exited_with_usage = |event: &Event| match event {
            Event::Exit {
                pid: p,
                last: Ok(last),
                noticed: Noticed::OnExit,
            } => *p == pid && last.user_ns + last.system_ns > 0,
            _ => false,
        };
        assert!(
            released.iter().any(exited_with_usage),
            "child {pid}: {released:?}"
        );
    }

    #[test]
    fn retains_owned_exit_creation_in_the_same_admitted_source_observation() {
        // Goal: actual tracker output binds final counters to the owned child's creation.
        // Method: hold a watched child, read its creation, release it, and inspect the envelope.
        let mut tracker = tracker(INTERVAL);
        let mut child = ExitChild(spawn_held("/bin/cat", &[]));
        let pid = child.0.id().cast_signed();
        follow_to_event(&mut tracker, &mut Meter::default(), Awaited::Start(pid));
        let mut expected = Err(crate::programs::CreationError::NotRead);
        crate::programs::read_creation(pid, false, &mut expected);
        let expected = expected.unwrap();

        release(&mut child.0);
        let exited = follow_to_exit_observation(&mut tracker, pid);
        child.0.wait().unwrap();

        assert_eq!(pid, exited.identity.pid);
        let EventCreation::Exit(source) = exited.identity.creation else {
            panic!("missing exit");
        };
        assert_eq!(Ok(expected), source.creation);
        assert_eq!(
            Some(crate::programs::parent_of_owned_child()),
            source.parent
        );
        assert_eq!(Some(expected.unique_id), source.watched_unique_id);
        assert!(source.exit_awake_ns.unwrap() > 0);
        assert!(matches!(exited.event, Event::Exit { last: Ok(_), .. }));
        let diagnostics = tracker.exit_diagnostics();
        assert!(diagnostics.verified > 0);
        assert_eq!(
            diagnostics.attempted,
            diagnostics.verified + diagnostics.unavailable
        );
        eprintln!("actual tracker pid={pid} envelope={exited:?}");
    }

    fn follow_to_exit_observation(tracker: &mut Tracker, pid: i32) -> EventObservation {
        for _attempt in 0..STEPS_MAX {
            follow_for(tracker, &mut Meter::default(), STEP_MS);
            for observation in tracker.drain_observations() {
                if matches!(observation.event, Event::Exit { pid: found, .. } if found == pid) {
                    return observation;
                }
            }
        }

        panic!("no exit source observation for owned pid={pid}");
    }

    struct ExitChild(std::process::Child);

    impl Drop for ExitChild {
        fn drop(&mut self) {
            match self.0.try_wait() {
                Ok(Some(_)) => {}
                Ok(None) => {
                    if let Err(error) = self.0.kill() {
                        eprintln!("owned exit child cleanup kill: {error}");
                    }
                    if let Err(error) = self.0.wait() {
                        eprintln!("owned exit child cleanup wait: {error}");
                    }
                }
                Err(error) => eprintln!("owned exit child cleanup status: {error}"),
            }
        }
    }

    #[test]
    fn bounds_the_added_source_event_storage() {
        // Goal: source-only identity storage remains startup-bounded and wire widths unchanged.
        // Method: inspect actual Rust widths and report the two reserved event-buffer deltas.
        let envelope = size_of::<EventObservation>();
        let event = size_of::<Event>();
        let metadata = size_of::<EventIdentity>();

        eprintln!(
            "event_bytes={event} envelope_bytes={envelope} metadata_bytes={metadata} \
            added_startup_bytes={}",
            (envelope - event + metadata) * EVENTS_PER_TICK_MAX
        );
        assert_eq!(216, envelope);
        assert_eq!(88, metadata);
        assert_eq!(
            3_649_536,
            (envelope - event + metadata) * EVENTS_PER_TICK_MAX
        );
    }

    #[test]
    fn reports_a_watched_process_replacing_its_program() {
        // Goal: a watched process that replaces its program is reported as an exec under its pid.
        // Method: hold a shell child on its stdin until the tracker reports its start, which
        // comes after the tracker watches it, then let it exec true and follow until it exits.
        // Bash runs the shell itself, where /bin/sh execs the shell it selects before it reads.
        let mut tracker = tracker(INTERVAL);
        let mut child = spawn_held("/bin/bash", &["-c", "read -r line; exec /usr/bin/true"]);
        let pid = child.id().cast_signed();
        let held = follow_to_event(&mut tracker, &mut Meter::default(), Awaited::Start(pid));

        release(&mut child);
        let released = follow_to_event(&mut tracker, &mut Meter::default(), Awaited::Exit(pid));
        child.wait().unwrap();

        let exec = Event::Exec { pid };
        assert!(!held.contains(&exec), "{held:?}");
        assert!(released.contains(&exec), "{released:?}");
    }

    #[test]
    fn reports_a_child_with_the_coalition_it_started_in() {
        // Goal: a child's start carries the coalition it started in, which is its parent's.
        // Method: hold a child of this test on its stdin, so it lives until the tracker reports
        // its start, and compare the coalition its start carries with this test process's own.
        let mut tracker = tracker(INTERVAL);
        let own = coalitions::coalition_of(std::process::id().cast_signed())
            .unwrap()
            .expect("this test process's coalition");
        let mut child = spawn_held("/bin/cat", &[]);
        let pid = child.id().cast_signed();

        let held = follow_to_event(&mut tracker, &mut Meter::default(), Awaited::Start(pid));
        release(&mut child);
        child.wait().unwrap();

        let start = Event::Start {
            pid,
            coalition: Some(own),
        };
        assert!(held.contains(&start), "{start:?}: {held:?}");
    }

    #[test]
    fn charges_each_step_of_following_a_child_to_its_own_source() {
        // Goal: scanning, reading a start, watching and reading an exit each charge their time to
        // their own source.
        // Method: follow a child held on its stdin until the tracker reports its start, then let
        // it exit and follow until its exit, and read each source's time from the cost of
        // following.
        let timebase = Timebase::read().unwrap();
        let mut tracker = tracker(INTERVAL);
        let mut meter = Meter::default();
        let start = Snapshot::take(&meter, timebase).unwrap();
        let mut child = spawn_held("/bin/cat", &[]);
        let pid = child.id().cast_signed();

        follow_to_event(&mut tracker, &mut meter, Awaited::Start(pid));
        release(&mut child);
        follow_to_event(&mut tracker, &mut meter, Awaited::Exit(pid));
        child.wait().unwrap();

        let cost = Snapshot::take(&meter, timebase)
            .unwrap()
            .cost_since(&start)
            .unwrap();
        let charged = [
            Source::Scans,
            Source::StartReads,
            Source::Watches,
            Source::ExitReads,
        ]
        .map(|s| cost.ms_per_second(s));
        assert!(charged.iter().all(|&ms| ms > 0.0), "{charged:?}");
    }

    #[test]
    fn returns_once_the_deadline_has_passed() {
        // Goal: following returns once its deadline has passed, and never before it.
        // Method: follow until 100 ms from now, and require the return to come at the deadline or
        // after it. How long after depends on how much macOS coalesces the timer at the
        // scheduling tier the test runs at, up to 78 ms at background, so no upper bound holds.
        let timebase = Timebase::read().unwrap();
        let mut tracker = tracker(INTERVAL);
        let deadline_ticks = clock::now() + timebase.ticks(100_000_000).unwrap();

        tracker
            .follow_until(deadline_ticks, &mut Meter::default())
            .unwrap();

        assert!(deadline_ticks <= clock::now());
    }

    #[test]
    fn reports_a_process_found_already_exited_with_its_final_usage() {
        // Goal: a listed process the tracker finds already exited is reported as an exit with its
        // final usage, noticed as already exited.
        // Method: observe a listing that holds a child which has exited and is not yet reaped.
        let mut tracker = tracker(INTERVAL);
        let mut child = processes::child_that_has_exited();
        let listing = current_listing();

        tracker.observe(&listing, &mut Meter::default()).unwrap();
        child.wait().unwrap();

        let pid = child.id().cast_signed();
        let observation = tracker
            .drain_observations()
            .find(|row| {
                matches!(row.event, Event::Exit {
                    pid: found, last: Ok(_), noticed: Noticed::AlreadyExited
                } if found == pid)
            })
            .unwrap();
        let EventCreation::Exit(source) = observation.identity.creation else {
            panic!("missing exit");
        };
        assert_eq!(source.watched_unique_id, None);
        assert_eq!(source.parent, None);
        assert!(source.verified().is_err());
    }

    #[test]
    fn reports_nothing_more_for_an_exited_process_while_it_stays_listed() {
        // Goal: an exited process reported once is not reported again while listings still hold it.
        // Method: observe the same listing twice with an exited child not yet reaped in it, and
        // read the events of the second observation.
        let mut tracker = tracker(INTERVAL);
        let mut child = processes::child_that_has_exited();
        let listing = current_listing();
        tracker.observe(&listing, &mut Meter::default()).unwrap();
        drop(tracker.drain_events());

        tracker.observe(&listing, &mut Meter::default()).unwrap();
        child.wait().unwrap();

        let pid = child.id().cast_signed();
        let events: Vec<Event> = tracker.drain_events().collect();
        let about_child = |event: &Event| pid_of_event(event) == pid;
        assert!(!events.iter().any(about_child), "child {pid}: {events:?}");
    }

    #[test]
    fn reports_a_live_process_at_a_pid_whose_process_exited_as_a_start() {
        // Goal: a pid a listing holds again after its process exited, and which names a live
        // process, is reported as a start, since macOS gave the pid to a new process.
        // Method: mark this test process's pid exited and its watch ended, as an exit the
        // tracker read would, and observe this Mac's listing, which holds it. No test can make
        // macOS reuse a pid.
        let mut tracker = tracker(INTERVAL);
        let listing = current_listing();
        let pid = std::process::id().cast_signed();
        let index = known_index(pid, tracker.known.len()).unwrap();
        tracker.known[index].watch.exited = true;
        tracker.known[index].watch.active = false;

        tracker.observe(&listing, &mut Meter::default()).unwrap();

        let events: Vec<Event> = tracker.drain_events().collect();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::Start { pid: p, .. } if *p == pid)),
            "{pid}: {events:?}"
        );
    }

    #[test]
    fn reports_a_pid_a_listing_holds_twice_as_one_start() {
        // Goal: a pid a listing holds twice names one process, reported with one start.
        // Method: observe this Mac's listing with an unlisted pid added twice, and count the
        // starts reported for that pid.
        let mut tracker = tracker(INTERVAL);
        let mut listing = current_listing();
        let pid = unlisted_pid(&listing);
        listing.extend([pid, pid]);

        tracker.observe(&listing, &mut Meter::default()).unwrap();

        let starts = tracker
            .drain_events()
            .filter(|e| matches!(e, Event::Start { pid: p, .. } if *p == pid))
            .count();
        assert_eq!(1, starts);
    }

    #[test]
    fn reports_nothing_more_for_an_exited_process_a_listing_holds_twice() {
        // Goal: an exited process a later listing holds twice is reported nothing more, and
        // trips no assertion.
        // Method: observe a listing with an exited child not yet reaped in it, then the same
        // listing with the child's pid added again, and read the events of the second.
        let mut tracker = tracker(INTERVAL);
        let mut child = processes::child_that_has_exited();
        let mut listing = current_listing();
        tracker.observe(&listing, &mut Meter::default()).unwrap();
        drop(tracker.drain_events());
        let pid = child.id().cast_signed();
        listing.push(pid);

        tracker.observe(&listing, &mut Meter::default()).unwrap();
        child.wait().unwrap();

        let events: Vec<Event> = tracker.drain_events().collect();
        let about_child = |event: &Event| pid_of_event(event) == pid;
        assert!(!events.iter().any(about_child), "child {pid}: {events:?}");
    }

    #[test]
    fn reports_a_pid_first_seen_in_a_listing_as_a_start() {
        // Goal: a pid first seen in a listing, with no fork the tracker caught, is reported as a
        // start.
        // Method: observe this Mac's listing with an unlisted pid added to it.
        let mut tracker = tracker(INTERVAL);
        let mut listing = current_listing();
        let pid = unlisted_pid(&listing);
        listing.push(pid);

        tracker.observe(&listing, &mut Meter::default()).unwrap();

        let events: Vec<Event> = tracker.drain_events().collect();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::Start { pid: p, .. } if *p == pid)),
            "{pid}: {events:?}"
        );
    }

    #[test]
    fn lists_the_processes_its_first_scan_found() {
        // Goal: a new tracker's last listing holds the processes its first scan found.
        // Method: start a child, then a tracker, and look for the child in the tracker's listing.
        let mut child = spawn_sleeper();

        let tracker = tracker(INTERVAL);
        child.wait().unwrap();

        assert!(tracker.last_listing().contains(&child.id().cast_signed()));
    }

    #[test]
    fn walks_an_interval_after_forks_that_came_too_soon() {
        // Goal: forks within an interval of the last look are walked for once the interval
        // passes, as a trailing walk.
        // Method: follow with a 1 s interval while a thread forks every 2 ms, until a trailing
        // walk is counted. The test keeps one window: it fails with no defect only if every
        // wake for its whole bound comes a second or more after the look before it.
        let mut tracker = tracker(Duration::from_secs(1));

        while_forking_every_2_ms(|| {
            follow_to_count(&mut tracker, "trailing walk", |counts| {
                counts.trailing_walks > 0
            });
        });
    }

    #[test]
    fn waits_an_interval_after_a_listing_before_walking_on_a_fork() {
        // Goal: a listing the tracker observes counts as a look, so a fork within an interval of
        // it waits for the interval rather than walking at once.
        // Method: with the last look put long past and a 10 s interval, observe a listing, start
        // a child, and follow for 100 ms. Without the listing the child's fork would bring a
        // walk at once, and with it only a 10 s stall before the fork's wake could.
        let mut tracker = tracker(Duration::from_secs(10));
        tracker.throttle.looked_ticks_last = 0;
        let listing = current_listing();
        tracker.observe(&listing, &mut Meter::default()).unwrap();
        let before = tracker.counts;

        let mut child = spawn_sleeper();
        follow_for(&mut tracker, &mut Meter::default(), 100);
        child.wait().unwrap();

        let since = tracker.counts.since(&before);
        assert!(since.forks > 0, "{since:?}");
        assert_eq!(0, since.leading_walks, "{since:?}");
        assert_eq!(1, tracker.counts.listing_rescans);
    }

    #[test]
    fn walks_at_once_on_a_fork_an_interval_after_the_last_look() {
        // Goal: a fork an interval or more after the last look is walked for at once, as a
        // leading walk.
        // Method: 250 ms after the tracker's first scan, start a child and follow for 100 ms with
        // a 200 ms interval.
        let mut tracker = tracker(Duration::from_millis(200));
        std::thread::sleep(Duration::from_millis(250));

        let mut child = spawn_sleeper();
        follow_for(&mut tracker, &mut Meter::default(), 100);
        child.wait().unwrap();

        assert!(tracker.counts.leading_walks >= 1, "{:?}", tracker.counts);
    }

    #[test]
    fn walks_at_most_once_an_interval_however_often_processes_fork() {
        // Goal: forks however frequent cause at most one walk an interval.
        // Method: follow for 300 ms with a 50 ms interval while a thread forks every 2 ms, and hold
        // the walks from forks to one more than the intervals the follow took, however long
        // that was. The first walk from a fork begins during the follow, and each one after it
        // begins an interval or more after the one before.
        let mut tracker = tracker(INTERVAL);
        let start_ticks = clock::now();

        while_forking_every_2_ms(|| follow_for(&mut tracker, &mut Meter::default(), 300));

        let timebase = Timebase::read().unwrap();
        let interval_ns = u64::try_from(INTERVAL.as_nanos()).unwrap();
        let interval_ticks = timebase.ticks(interval_ns).unwrap();
        // The division floors.
        let cap = (clock::now() - start_ticks) / interval_ticks + 1;
        assert!(
            walks_from_forks(&tracker.counts) <= cap,
            "{:?} over {cap}",
            tracker.counts
        );
    }

    #[test]
    fn returns_no_sooner_than_the_deadline_while_walks_wait_on_their_timer() {
        // Goal: following returns no sooner than its deadline while forks keep the look timer
        // armed.
        // Method: follow for 100 ms with a 5 ms interval while a thread forks every 2 ms.
        let timebase = Timebase::read().unwrap();
        let mut tracker = tracker(Duration::from_millis(5));
        let deadline_ticks = clock::now() + timebase.ticks(100_000_000).unwrap();

        while_forking_every_2_ms(|| tracker.follow_until(deadline_ticks, &mut Meter::default()))
            .unwrap();

        assert!(
            clock::now() >= deadline_ticks,
            "returned before the deadline"
        );
    }

    mod throttle {
        use super::super::{Cause, Step, Throttle, Wake};

        const INTERVAL_TICKS: u64 = 50;
        const LOOKED_TICKS_LAST: u64 = 1_000;
        const FORK: Wake = Wake {
            due: false,
            look_timer_fired: false,
            forked: true,
        };
        const TIMER: Wake = Wake {
            due: false,
            look_timer_fired: true,
            forked: false,
        };

        fn throttle() -> Throttle {
            let mut throttle = Throttle::new(INTERVAL_TICKS);
            throttle.looked(LOOKED_TICKS_LAST);
            throttle
        }

        #[test]
        fn looks_on_a_fork_an_interval_after_the_last_look() {
            // Goal: a fork an interval after the last look is looked for at once, as leading.
            // Method: step an interval after the last look with a fork pending.
            let mut throttle = throttle();

            throttle.woke(FORK);

            assert_eq!(
                Step::Look(Cause::Leading),
                throttle.step(LOOKED_TICKS_LAST + INTERVAL_TICKS)
            );
        }

        #[test]
        fn arms_the_timer_for_an_interval_after_the_last_look_on_an_early_fork() {
            // Goal: a fork within an interval of the last look arms the timer for an interval
            // after that look.
            // Method: step just after the last look with a fork pending.
            let mut throttle = throttle();

            throttle.woke(FORK);

            assert_eq!(
                Step::ArmAt(LOOKED_TICKS_LAST + INTERVAL_TICKS),
                throttle.step(LOOKED_TICKS_LAST + 1)
            );
        }

        #[test]
        fn waits_on_an_early_fork_while_the_timer_is_armed() {
            // Goal: a second early fork waits on the timer the first armed and arms no other.
            // Method: step after one early fork, which arms the timer, and again after a second.
            let mut throttle = throttle();
            throttle.woke(FORK);
            throttle.step(LOOKED_TICKS_LAST + 1);

            throttle.woke(FORK);

            assert_eq!(Step::Wait, throttle.step(LOOKED_TICKS_LAST + 2));
        }

        #[test]
        fn looks_when_the_timer_fires_with_a_fork_pending() {
            // Goal: the timer firing with an early fork still pending looks, as trailing.
            // Method: arm the timer on an early fork, fire it, and step an interval after the last
            // look.
            let mut throttle = throttle();
            throttle.woke(FORK);
            throttle.step(LOOKED_TICKS_LAST + 1);

            throttle.woke(TIMER);

            assert_eq!(
                Step::Look(Cause::Trailing),
                throttle.step(LOOKED_TICKS_LAST + INTERVAL_TICKS)
            );
        }

        #[test]
        fn waits_when_the_timer_fires_with_nothing_pending() {
            // Goal: the timer firing after a look has covered the early fork looks nothing.
            // Method: arm the timer on an early fork, look, fire the timer, and step at its
            // deadline.
            let mut throttle = throttle();
            throttle.woke(FORK);
            throttle.step(LOOKED_TICKS_LAST + 1);
            throttle.looked(LOOKED_TICKS_LAST + 2);

            throttle.woke(TIMER);

            assert_eq!(
                Step::Wait,
                throttle.step(LOOKED_TICKS_LAST + INTERVAL_TICKS)
            );
        }

        #[test]
        fn rearms_when_the_timer_fires_early_with_a_fork_pending() {
            // Goal: the timer firing less than an interval after the last look, with a fork
            // pending, arms it again for an interval after that look.
            // Method: arm the timer on an early fork, look just after, fork, fire the timer, and
            // step at the deadline it was armed for.
            let mut throttle = throttle();
            throttle.woke(FORK);
            throttle.step(LOOKED_TICKS_LAST + 1);
            throttle.looked(LOOKED_TICKS_LAST + 2);
            throttle.woke(FORK);

            throttle.woke(TIMER);

            assert_eq!(
                Step::ArmAt(LOOKED_TICKS_LAST + 2 + INTERVAL_TICKS),
                throttle.step(LOOKED_TICKS_LAST + INTERVAL_TICKS)
            );
        }

        #[test]
        fn looks_as_trailing_when_an_early_fork_comes_due_before_its_timer_fires() {
            // Goal: an early fork that comes due before its timer fires is looked for as
            // trailing.
            // Method: arm the timer on an early fork, and step at its deadline without firing it.
            let mut throttle = throttle();
            throttle.woke(FORK);
            throttle.step(LOOKED_TICKS_LAST + 1);

            assert_eq!(
                Step::Look(Cause::Trailing),
                throttle.step(LOOKED_TICKS_LAST + INTERVAL_TICKS)
            );
        }

        #[test]
        fn arms_the_timer_for_the_last_tick_when_the_interval_runs_past_it() {
            // Goal: an interval that runs past the last tick a u64 holds arms the timer for that
            // tick rather than wrapping.
            // Method: step just after the last look with the longest interval and a fork pending.
            let mut throttle = Throttle::new(u64::MAX);
            throttle.looked(LOOKED_TICKS_LAST);

            throttle.woke(FORK);

            assert_eq!(Step::ArmAt(u64::MAX), throttle.step(LOOKED_TICKS_LAST + 1));
        }

        #[test]
        fn looks_on_a_fork_at_the_instant_of_the_last_look_with_no_interval() {
            // Goal: with no interval, a fork is looked for at once, even at the instant of the
            // last look.
            // Method: step at the instant of the last look with an interval of 0 and a fork
            // pending.
            let mut throttle = Throttle::new(0);
            throttle.looked(LOOKED_TICKS_LAST);

            throttle.woke(FORK);

            assert_eq!(Step::Look(Cause::Leading), throttle.step(LOOKED_TICKS_LAST));
        }

        #[test]
        fn waits_with_nothing_pending() {
            // Goal: a step with no fork pending looks nothing and arms no timer.
            // Method: step an interval after the last look with no fork.
            assert_eq!(
                Step::Wait,
                throttle().step(LOOKED_TICKS_LAST + INTERVAL_TICKS)
            );
        }
    }

    #[test]
    fn reports_nothing_for_pids_the_previous_listing_held() {
        // Goal: a pid the previous listing held is not reported again in the next.
        // Method: observe the same listing twice and count the events of the second observation.
        let mut tracker = tracker(INTERVAL);
        let listing = current_listing();
        tracker.observe(&listing, &mut Meter::default()).unwrap();
        drop(tracker.drain_events());

        tracker.observe(&listing, &mut Meter::default()).unwrap();

        assert_eq!(0, tracker.drain_events().count());
    }
}
