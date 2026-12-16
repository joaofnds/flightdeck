use std::io;
use std::time::Duration;

use crate::battery::Battery;
use crate::clock::Timebase;
use crate::coalitions::{self, Coalitions};
use crate::cost::{Meter, Source};
use crate::disks::Disks;
use crate::interfaces::Interfaces;
use crate::ioreport::{ACTIVE_STATES_MAX, IOReport};
use crate::machine::{self, Machine};
use crate::processes::{self, Sweep};
use crate::programs;
use crate::programs::ProgramDictionary;
use crate::push_without_growing;
use crate::smc::{FANS_MAX, Smc};
use crate::system::System;
use crate::tracker::{Counts, EVENTS_PER_TICK_MAX, Event, EventIdentity, Limits, Tracker};

mod startup;

pub struct Collector {
    timebase: Timebase,
    listing: Vec<i32>,
    pub tracker: Tracker,
    pub machine: Machine,
    pub interfaces: Interfaces,
    /// `None` where `IOReport` failed to open, as on a Mac with none of its channels.
    pub ioreport: Option<IOReport>,
    /// The SMC retries a failed connection even when unavailable at startup.
    pub smc: Option<Smc>,
    pub battery: Option<Battery>,
    pub disks: Option<Disks>,
    pub system: System,
    /// Unavailable GPU times, aligned with each process `identities` observed.
    pub process_gpu_ns: Vec<Option<u64>>,
    pub processes: Sweep,
    pub identities: programs::sweep::Sweep,
    /// Acquires the identity of each process the tracker finds, apart from `identities`, whose
    /// diagnostics then describe the scheduled sweep alone.
    event_capture: programs::sweep::Sweep,
    pub coalitions: Coalitions,
    /// Scratch for a fresh listing after a dropped start. The sweep still needs its own list.
    coalition_listing: Vec<i32>,
    events: Vec<Event>,
    event_identities: Vec<EventIdentity>,
    swept: Vec<SweptChunk>,
    /// What the tracker had counted when the previous tick was read.
    counts_previous: Counts,
    /// What the tracker counted in the last tick.
    counts_tick: Counts,
    cpu_limit: usize,
    process_limit: usize,
    coalition_limit: usize,
}

/// Bound the work between chances to discover a short-lived process. An empty poll costs
/// one nonblocking `kevent` call.
const PIDS_PER_POLL: usize = 32;

/// Where one chunk of the identity sweep ended: its last pid, and the count of events the tracker
/// had admitted in the tick when the sweep had read every pid up to it. An event at that count or
/// past it was read after the sweep read each pid of the chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SweptChunk {
    pub(crate) last_pid: i32,
    pub(crate) events_admitted: usize,
}

/// The most of each kind of reading a tick holds, fixed when the collector starts.
#[derive(Debug, Clone, Copy)]
pub struct Capacities {
    pub cpus: usize,
    pub interfaces: usize,
    /// The cores `IOReport` reads, which are at most the logical CPUs.
    pub cores: usize,
    /// The most active states the GPU or one core has.
    pub states: usize,
    pub fans: usize,
    pub processes: usize,
    pub coalitions: usize,
}

impl Collector {
    pub fn new(timebase: Timebase, look_interval: Duration) -> io::Result<Self> {
        Self::new_following(timebase, look_interval, None)
    }

    /// Opens the collector as `new` does, and follows the tracker while the slow sources open,
    /// naming the programs of the processes it finds in `dictionary` and charging `meter`, so
    /// the first tick holds the processes that started and ended in that time. Gives the pids
    /// of the tracker's first listing too, which the following may have replaced.
    pub fn new_with_identity(
        timebase: Timebase,
        look_interval: Duration,
        meter: &mut Meter,
        dictionary: &mut (dyn ProgramDictionary + Send),
    ) -> io::Result<(Self, Vec<i32>)> {
        let mut first_listing = Vec::new();
        let following_with = startup::Capture {
            meter,
            dictionary,
            first_listing: &mut first_listing,
        };
        let collector = Self::new_following(timebase, look_interval, Some(following_with))?;
        Ok((collector, first_listing))
    }

    fn new_following(
        timebase: Timebase,
        look_interval: Duration,
        following_with: Option<startup::Capture<'_>>,
    ) -> io::Result<Self> {
        let limits = Limits {
            process_limit: processes::process_limit()?,
            events_per_tick_max: EVENTS_PER_TICK_MAX,
        };
        assert!(limits.process_limit > 0);
        let cpu_limit = machine::cpu_limit()?;
        // Room for a coalition for every process macOS runs and one for every start a tick
        // holds, with a coalition past it reported as an error.
        let coalition_limit = limits.process_limit + limits.events_per_tick_max;

        let listing = processes::pid_list(limits.process_limit);
        let mut tracker = Tracker::new(timebase, look_interval, limits)?;
        let mut event_capture = programs::sweep::Sweep::new(1);
        let open = || startup::Sources::open(timebase, cpu_limit);
        let sources = if let Some(capture) = following_with {
            capture
                .first_listing
                .extend_from_slice(tracker.last_listing());
            let following = startup::Following {
                timebase,
                tracker: &mut tracker,
                event_capture: &mut event_capture,
                meter: capture.meter,
                dictionary: capture.dictionary,
            };
            startup::follow_while(following, open)?
        } else {
            open()?
        };

        let mut collector = Self {
            timebase,
            listing,
            tracker,
            machine: sources.machine,
            interfaces: sources.interfaces,
            ioreport: sources.ioreport,
            smc: sources.smc,
            battery: sources.battery,
            disks: sources.disks,
            system: sources.system,
            process_gpu_ns: Vec::with_capacity(limits.process_limit),
            processes: Sweep::new(limits.process_limit),
            identities: programs::sweep::Sweep::new(limits.process_limit),
            event_capture,
            coalitions: Coalitions::new(timebase, coalition_limit),
            coalition_listing: processes::pid_list(limits.process_limit),
            // The tracker holds at most this many events a tick, so a tick's events fit.
            events: Vec::with_capacity(limits.events_per_tick_max),
            event_identities: Vec::with_capacity(limits.events_per_tick_max),
            swept: Vec::with_capacity(limits.process_limit.div_ceil(PIDS_PER_POLL)),
            counts_previous: Counts::default(),
            counts_tick: Counts::default(),
            cpu_limit,
            process_limit: limits.process_limit,
            coalition_limit,
        };

        processes::list_pids(&mut collector.listing)?;
        add_listed_coalitions(&collector.listing, &mut collector.coalitions)?;

        Ok(collector)
    }

    /// The events the last tick drained from the tracker. The list is private, since a tick
    /// fills it within the room `new` gave it and never grows it.
    #[must_use]
    pub fn events(&self) -> &[Event] {
        assert!(self.events.len() <= EVENTS_PER_TICK_MAX);
        assert!(self.events.capacity() >= EVENTS_PER_TICK_MAX);

        &self.events
    }

    #[must_use]
    pub(crate) fn listed_pids(&self) -> &[i32] {
        &self.listing
    }

    #[must_use]
    pub fn event_identities(&self) -> &[EventIdentity] {
        assert_eq!(self.event_identities.len(), self.events.len());
        assert!(self.event_identities.capacity() >= EVENTS_PER_TICK_MAX);

        &self.event_identities
    }

    /// Where each chunk of the last tick's identity sweep ended, in order of pid, none after a
    /// tick read without identities.
    #[must_use]
    pub(crate) fn swept_chunks(&self) -> &[SweptChunk] {
        &self.swept
    }

    /// What the tracker counted in the last tick, such as the events it dropped.
    #[must_use]
    pub fn counts_tick(&self) -> Counts {
        self.counts_tick
    }

    #[must_use]
    pub fn capacities(&self) -> Capacities {
        Capacities {
            cpus: self.cpu_limit,
            interfaces: self.interfaces.readings_max(),
            cores: self.cpu_limit,
            states: ACTIVE_STATES_MAX,
            fans: usize::from(FANS_MAX),
            processes: self.process_limit,
            coalitions: self.coalition_limit,
        }
    }

    /// Admits at most `event_room` events in the tick, from this wait to its reading.
    pub fn wait_until(
        &mut self,
        deadline: u64,
        event_room: usize,
        meter: &mut Meter,
    ) -> io::Result<()> {
        self.tracker.set_event_room(event_room);
        self.tracker.follow_until(deadline, meter)
    }

    /// Admits at most `event_room` events in the tick as `wait_until` does, and uses the
    /// publishing writer at discovery; no later PID lookup can recover this path.
    pub fn wait_until_with_identity(
        &mut self,
        deadline: u64,
        event_room: usize,
        meter: &mut Meter,
        dictionary: &mut dyn ProgramDictionary,
    ) -> io::Result<()> {
        self.tracker.set_event_room(event_room);
        self.identities.clear();
        self.event_capture.clear();
        self.tracker.follow_until_with_identity(
            deadline,
            meter,
            &mut self.event_capture,
            dictionary,
        )
    }

    /// Take one pending batch without waiting between source reads.
    pub fn poll_with_identity(
        &mut self,
        meter: &mut Meter,
        dictionary: &mut dyn ProgramDictionary,
    ) -> io::Result<()> {
        self.tracker
            .poll_with_identity(meter, &mut self.event_capture, dictionary)
    }

    pub fn read(&mut self, meter: &mut Meter) -> io::Result<()> {
        self.read_inner(meter, None)
    }

    /// Uses the tick's observation clock, taken before any source acquisition begins.
    pub fn read_battery(&mut self, continuous_ns: u64, meter: &mut Meter) -> io::Result<()> {
        if let Some(battery) = &mut self.battery {
            meter.measure(Source::Battery, || {
                if let Err(error) = battery.refresh(continuous_ns) {
                    crate::diagnostics::error(format_args!(
                        "collector: battery read failed: {error:?}"
                    ));
                }

                Ok(())
            })?;
        }

        Ok(())
    }

    /// Disk acquisition uses the same tick-start clock as every published observation.
    pub fn read_disks(&mut self, continuous_ns: u64, meter: &mut Meter) -> io::Result<()> {
        if let Some(disks) = &mut self.disks {
            meter.measure(Source::Disks, || {
                if let Err(error) = disks.refresh(continuous_ns) {
                    crate::diagnostics::error(format_args!(
                        "collector: disks read failed: {error:?}"
                    ));
                }

                Ok(())
            })?;
        }

        Ok(())
    }

    /// Reads the tick's independent machine-wide system readings.
    pub fn read_system(&mut self, meter: &mut Meter) -> io::Result<()> {
        meter.measure(Source::System, || {
            self.system.read();
            Ok(())
        })
    }

    /// Keeps GPU time unavailable: a driver's client PID does not identify its creation.
    pub fn prepare_process_gpu(&mut self) {
        let capacity = self.process_gpu_ns.capacity();
        let count = self.identities.observations().len();
        assert!(count <= capacity);

        self.process_gpu_ns.clear();
        self.process_gpu_ns.resize(count, None);
        assert_eq!(self.process_gpu_ns.capacity(), capacity);
    }

    /// Acquires scheduled identities, naming their programs in `dictionary`. New listing
    /// discoveries capture Start metadata through the same dictionary.
    pub fn read_with_identity(
        &mut self,
        meter: &mut Meter,
        dictionary: &mut dyn ProgramDictionary,
    ) -> io::Result<()> {
        self.read_inner(meter, Some(dictionary))
    }

    fn read_inner<'dictionary>(
        &mut self,
        meter: &mut Meter,
        mut dictionary: Option<&mut (dyn ProgramDictionary + 'dictionary)>,
    ) -> io::Result<()> {
        // A tick fills the lists that `new` sized and never grows them.
        let listing_capacity = self.listing.capacity();
        let events_capacity = self.events.capacity();

        meter.measure(Source::Machine, || self.machine.read())?;
        self.read_inner_poll(meter, dictionary.as_deref_mut())?;
        self.read_inner_optional(meter, dictionary.as_deref_mut())?;

        if let Some(dictionary) = dictionary {
            self.read_processes_with_identity(
                meter,
                dictionary,
                |tracker, capture, meter, dictionary| {
                    tracker.poll_with_identity(meter, capture, dictionary)
                },
            )?;
        } else {
            meter.measure(Source::Processes, || self.read_processes())?;
            self.tracker.observe(&self.listing, meter)?;
        }
        meter.measure(Source::Events, || {
            self.events.clear();
            self.event_identities.clear();
            let drained = self.tracker.drain_observations();
            // `new` gave the tracker and these events one limit, so a tick's events fit.
            assert!(drained.len() <= self.events.capacity());
            assert!(drained.len() <= self.event_identities.capacity());
            for observation in drained {
                push_without_growing(&mut self.events, observation.event);
                push_without_growing(&mut self.event_identities, observation.identity);
            }
            Ok(())
        })?;
        meter.measure(Source::Coalitions, || {
            self.counts_tick = read_counts_added(&mut self.counts_previous, self.tracker.counts());
            read_coalitions(
                &self.events,
                self.counts_tick.dropped_starts,
                &mut self.coalition_listing,
                &mut self.coalitions,
            )
        })?;

        assert!(!self.listing.is_empty());
        assert!(self.events.len() <= EVENTS_PER_TICK_MAX);
        assert_eq!(listing_capacity, self.listing.capacity());
        assert_eq!(events_capacity, self.events.capacity());
        Ok(())
    }

    /// Polls the tracker between two sources the identity path reads, and does nothing on the
    /// numeric path, `dictionary` `None`.
    fn read_inner_poll(
        &mut self,
        meter: &mut Meter,
        dictionary: Option<&mut (dyn ProgramDictionary + '_)>,
    ) -> io::Result<()> {
        if let Some(dictionary) = dictionary {
            self.poll_with_identity(meter, dictionary)
        } else {
            Ok(())
        }
    }

    fn read_inner_optional<'dictionary>(
        &mut self,
        meter: &mut Meter,
        mut dictionary: Option<&mut (dyn ProgramDictionary + 'dictionary)>,
    ) -> io::Result<()> {
        meter.measure(Source::Interfaces, || {
            let failed_before = self.interfaces.failed();
            if let Err(error) = self.interfaces.read() {
                if !failed_before {
                    crate::diagnostics::error(format_args!(
                        "collector: interface scan failed: {error:?}"
                    ));
                }
            }
            Ok(())
        })?;
        self.read_inner_poll(meter, dictionary.as_deref_mut())?;
        if let Some(ioreport) = &mut self.ioreport {
            meter.measure(Source::IOReport, || {
                if let Err(error) = ioreport.read() {
                    crate::diagnostics::error(format_args!(
                        "collector: IOReport read failed: {error:?}"
                    ));
                }
                Ok(())
            })?;
            self.read_inner_poll(meter, dictionary.as_deref_mut())?;
        }
        if let Some(smc) = &mut self.smc {
            let mut status = Ok(());
            let batches = meter.measure(Source::Smc, || Ok(smc.begin_read(&mut status)))?;
            for batch in 0..batches {
                if let Some(dictionary) = dictionary.as_deref_mut() {
                    self.tracker
                        .poll_with_identity(meter, &mut self.event_capture, dictionary)?;
                }
                meter.measure(Source::Smc, || {
                    smc.read_batch(batch, &mut status);
                    Ok(())
                })?;
            }
            if let Err(error) = status {
                crate::diagnostics::error(format_args!("collector: SMC read failed: {error:?}"));
            }
            self.read_inner_poll(meter, dictionary)?;
        }
        Ok(())
    }

    fn read_processes(&mut self) -> io::Result<()> {
        processes::list_pids(&mut self.listing)?;

        self.identities.clear();
        self.swept.clear();
        self.processes.run(self.timebase, &self.listing)
    }

    /// Lists the processes, compares the listing with what the tracker knows, then sweeps
    /// their identities and usage `PIDS_PER_POLL` pids at a time with a `poll` of the tracker
    /// after each chunk. The comparison comes first, since a listing compared after a poll
    /// misses the processes that poll found and would have the next listing start them again.
    /// Only the listing and the sweep are charged to processes, since a poll charges its own.
    fn read_processes_with_identity(
        &mut self,
        meter: &mut Meter,
        dictionary: &mut dyn ProgramDictionary,
        mut poll: impl FnMut(
            &mut Tracker,
            &mut programs::sweep::Sweep,
            &mut Meter,
            &mut dyn ProgramDictionary,
        ) -> io::Result<()>,
    ) -> io::Result<()> {
        meter.measure(Source::Processes, || {
            processes::list_pids(&mut self.listing)?;
            self.identities
                .begin(&mut self.processes, &mut self.listing);
            Ok(())
        })?;
        self.tracker.observe_with_identity(
            &self.listing,
            meter,
            &mut self.event_capture,
            dictionary,
        )?;

        self.swept.clear();
        for chunk in self.listing.chunks(PIDS_PER_POLL) {
            meter.measure(Source::Processes, || {
                self.identities
                    .run_chunk(self.timebase, &mut self.processes, chunk, dictionary)
            })?;
            let swept = SweptChunk {
                last_pid: chunk[chunk.len() - 1],
                events_admitted: self.tracker.events_admitted(),
            };
            if let Some(previous) = self.swept.last() {
                assert!(previous.last_pid < swept.last_pid);
                assert!(previous.events_admitted <= swept.events_admitted);
            }
            push_without_growing(&mut self.swept, swept);
            poll(
                &mut self.tracker,
                &mut self.event_capture,
                meter,
                dictionary,
            )?;
        }

        self.identities.end(&self.processes, &self.listing);
        Ok(())
    }
}

fn new_battery() -> Option<Battery> {
    match Battery::open() {
        Ok(battery) => Some(battery),
        Err(error) => {
            crate::diagnostics::error(format_args!("collector: battery open failed: {error:?}"));
            None
        }
    }
}

fn new_disks() -> Option<Disks> {
    match Disks::open() {
        Ok(disks) => Some(disks),
        Err(error) => {
            crate::diagnostics::error(format_args!("collector: disks open failed: {error:?}"));
            None
        }
    }
}

/// Returns the source `opened` holds, or reports why it failed to open and returns `None`, so
/// a Mac without one source records every other source.
fn new_source<T>(name: &str, opened: io::Result<T>) -> Option<T> {
    match opened {
        Ok(source) => Some(source),
        Err(error) => {
            crate::diagnostics::error(format_args!(
                "collector: recording no {name} readings, since it failed to open: {error}"
            ));
            None
        }
    }
}

/// Returns what the tracker counted since the previous tick, whose counts `counts_previous`
/// holds, and keeps `counts` there for the next tick.
fn read_counts_added(counts_previous: &mut Counts, counts: Counts) -> Counts {
    let added = counts.since(counts_previous);
    *counts_previous = counts;

    assert!(added.dropped_starts <= counts.dropped_starts);
    added
}

/// Adds the coalition of each process `events` saw start. If a start was dropped,
/// lists the live processes into `listing` and adds their coalitions too.
fn read_coalitions(
    events: &[Event],
    dropped_starts: u64,
    listing: &mut Vec<i32>,
    coalitions: &mut Coalitions,
) -> io::Result<()> {
    assert!(events.len() <= EVENTS_PER_TICK_MAX);

    for event in events {
        if let Event::Start {
            coalition: Some(id),
            ..
        } = event
        {
            coalitions.add(*id)?;
        }
    }
    // A poll after the sweep's listing can drop a start. The tracker already knows the
    // process, so the next tick's listing need not announce its coalition again.
    if dropped_starts > 0 {
        processes::list_pids(listing)?;
        add_listed_coalitions(listing, coalitions)?;
    }

    coalitions.read()
}

/// Adds the coalition of every process in `listing`.
fn add_listed_coalitions(listing: &[i32], coalitions: &mut Coalitions) -> io::Result<()> {
    // A listing holds this process's pid at least.
    assert!(!listing.is_empty());

    for &pid in listing {
        if let Some(id) = coalitions::coalition_of(pid)? {
            coalitions.add(id)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cost::Snapshot;
    use crate::files::FilesDictionary;
    use crate::identity::ProcessIdentity;
    use crate::test_process::OwnedChild;
    use crate::tracker::EventCreation;

    /// The pids of the processes running now, in a list with room for every process macOS
    /// runs.
    fn listing_now() -> Vec<i32> {
        let mut listing = processes::pid_list(processes::process_limit().unwrap());
        processes::list_pids(&mut listing).unwrap();
        listing
    }

    /// A collector with no SMC or `IOReport`, as CI's virtual machine has, that looks for new
    /// processes at every fork.
    fn collector_now() -> Collector {
        let timebase = Timebase::read().unwrap();
        let mut collector = Collector::new(timebase, Duration::ZERO).unwrap();
        collector.smc = None;
        collector.ioreport = None;
        collector
    }

    /// Hold a child on its input until the sweep reaches the next chunk.
    fn held_child() -> OwnedChild {
        OwnedChild::spawn(
            std::process::Command::new("/bin/cat")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null()),
        )
    }

    /// The most polls a test makes for one event about its child, since a busy Mac can fill a
    /// poll's batch with other processes' events.
    const POLLS_MAX: u32 = 1_000;

    /// Polls `tracker` until it admits an event `awaited` accepts, at most `POLLS_MAX` times.
    /// Only the events admitted since the call count, since an earlier owner of the awaited pid
    /// may have left its own, and none is drained, so the sweep's marks keep their order.
    fn poll_until(
        tracker: &mut Tracker,
        capture: &mut programs::sweep::Sweep,
        meter: &mut Meter,
        dictionary: &mut dyn ProgramDictionary,
        awaited: impl Fn(&Event) -> bool,
    ) -> io::Result<()> {
        let first = tracker.events_admitted();
        for _ in 0..POLLS_MAX {
            tracker.poll_with_identity(meter, capture, dictionary)?;
            if tracker.observations()[first..]
                .iter()
                .any(|observation| awaited(&observation.event))
            {
                return Ok(());
            }
        }
        panic!(
            "no awaited event after {POLLS_MAX} polls: {:?}",
            &tracker.observations()[first..]
        );
    }

    fn starts_of(events: &[Event], pid: i32) -> usize {
        events
            .iter()
            .filter(|event| matches!(event, Event::Start { pid: started, .. } if *started == pid))
            .count()
    }

    #[test]
    fn polls_the_tracker_after_every_chunk_of_the_sweep() {
        // Goal: the identity sweep gives the tracker a turn every `PIDS_PER_POLL` pids and once
        // after the last, so no stretch of the sweep leaves forks waiting longer than a chunk.
        // Method: sweep every process with a poll that only counts its calls.
        let mut collector = collector_now();
        let mut dictionary = FilesDictionary::new();
        let mut polls = 0;

        collector
            .read_processes_with_identity(&mut Meter::default(), &mut dictionary, |_, _, _, _| {
                polls += 1;
                Ok(())
            })
            .unwrap();

        let listed = collector.listed_pids().len();
        assert!(listed > PIDS_PER_POLL);
        assert_eq!(listed.div_ceil(PIDS_PER_POLL), polls);
        assert_eq!(listed, collector.identities.observations().len());
    }

    #[test]
    fn marks_each_chunk_with_its_last_pid_and_the_events_admitted_before_its_poll() {
        // Goal: the fill dates a notice against the sweep of its pid, so each chunk's mark holds
        // the chunk's last pid and the events the tracker admitted before the poll after it.
        // Method: sweep every process with real polls, fork a held child at the first so the
        // later polls can admit its events, and compare the marks with the chunks swept and the
        // counts each poll saw as it began.
        let mut collector = collector_now();
        let mut dictionary = FilesDictionary::new();
        let mut child = None;
        let mut admitted = Vec::new();

        collector
            .read_processes_with_identity(
                &mut Meter::default(),
                &mut dictionary,
                |tracker, capture, meter, dictionary| {
                    admitted.push(tracker.events_admitted());
                    if child.is_none() {
                        child = Some(held_child());
                    }
                    tracker.poll_with_identity(meter, capture, dictionary)
                },
            )
            .unwrap();

        let lasts: Vec<i32> = collector
            .listed_pids()
            .chunks(PIDS_PER_POLL)
            .map(|chunk| chunk[chunk.len() - 1])
            .collect();
        let swept = collector.swept_chunks();
        let mut held = child.unwrap();
        drop(held.child.stdin.take());
        assert!(held.wait(Duration::from_secs(10)).success());
        assert_eq!(
            lasts,
            swept.iter().map(|chunk| chunk.last_pid).collect::<Vec<_>>()
        );
        assert_eq!(
            admitted,
            swept
                .iter()
                .map(|chunk| chunk.events_admitted)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn records_a_process_that_starts_and_exits_during_the_sweep() {
        // Goal: a process that starts after the tick's listing and exits before the sweep ends
        // keeps its parent and a single start followed by the same child's exit.
        // Method: fork a held child between the sweep's first two chunks and end it between
        // the next two. Reap it before polling for its exit, then check both notices in
        // one drain against the identities read while the child was alive.
        let mut collector = collector_now();
        let mut dictionary = FilesDictionary::new();
        let mut child = None;
        let mut pid = 0;
        let mut expected = Err(programs::CreationError::NotRead);
        let parent = programs::parent_of_owned_child();

        collector
            .read_processes_with_identity(
                &mut Meter::default(),
                &mut dictionary,
                |tracker, capture, meter, dictionary| {
                    if pid == 0 {
                        let held = held_child();
                        pid = held.child.id().cast_signed();
                        programs::read_creation(pid, false, &mut expected);
                        child = Some(held);
                        poll_until(tracker, capture, meter, dictionary, |event| {
                            matches!(event, Event::Start { pid: started, .. } if *started == pid)
                        })
                    } else if let Some(mut held) = child.take() {
                        drop(held.child.stdin.take());
                        assert!(held.wait(Duration::from_secs(10)).success());
                        poll_until(tracker, capture, meter, dictionary, |event| {
                            matches!(event, Event::Exit { pid: ended, .. } if *ended == pid)
                        })
                    } else {
                        tracker.poll_with_identity(meter, capture, dictionary)
                    }
                },
            )
            .unwrap();

        assert!(child.is_none());
        let unique_id = expected.unwrap().unique_id;
        let mut events = collector
            .tracker
            .drain_observations()
            .filter(|item| item.identity.pid == pid && !matches!(item.event, Event::Exec { .. }));
        let start = events.next().unwrap();
        assert!(matches!(start.event, Event::Start { pid: found, .. } if found == pid));
        let EventCreation::Program(ProcessIdentity::Measured { creation, .. }, observed) =
            start.identity.creation
        else {
            panic!("missing program for {start:?}");
        };
        assert_eq!(unique_id, creation.unique_id);
        assert_eq!(Some(parent), observed);

        let exit = events.next().unwrap();
        assert!(matches!(exit.event, Event::Exit { pid: found, .. } if found == pid));
        let EventCreation::Exit(source) = exit.identity.creation else {
            panic!("missing exit source for {exit:?}");
        };
        assert_eq!(Some(unique_id), source.watched_unique_id);
        assert!(events.next().is_none());
    }

    #[test]
    fn records_one_start_for_a_process_a_poll_found_during_the_sweep() {
        // Goal: the tick's listing, older than any poll of its sweep, never makes a process a
        // poll found look unknown, so the next tick does not record its start again.
        // Method: fork a held child between the sweep's first two chunks and poll the real
        // tracker there until it admits the child's start, then read the next tick while the
        // child still runs and count its starts there.
        let mut collector = collector_now();
        let mut dictionary = FilesDictionary::new();
        let mut child = None;
        collector
            .read_processes_with_identity(
                &mut Meter::default(),
                &mut dictionary,
                |tracker, capture, meter, dictionary| {
                    if child.is_none() {
                        let held = held_child();
                        let pid = held.child.id().cast_signed();
                        child = Some(held);
                        poll_until(tracker, capture, meter, dictionary, |event| {
                            matches!(event, Event::Start { pid: started, .. } if *started == pid)
                        })
                    } else {
                        tracker.poll_with_identity(meter, capture, dictionary)
                    }
                },
            )
            .unwrap();
        let mut held = child.unwrap();
        // The tick that took the start drains it, as `read` does at the end of the sweep.
        assert_eq!(
            1,
            starts_of(
                &collector.tracker.drain_events().collect::<Vec<_>>(),
                held.child.id().cast_signed()
            )
        );

        collector
            .read_with_identity(&mut Meter::default(), &mut dictionary)
            .unwrap();

        assert_eq!(
            0,
            starts_of(collector.events(), held.child.id().cast_signed())
        );
        drop(held.child.stdin.take());
        assert!(held.wait(Duration::from_secs(10)).success());
    }

    #[test]
    fn charges_each_chunk_of_the_sweep_before_its_poll() {
        // Goal: each chunk's charge to processes ends before its poll, which charges its own
        // sources, so no poll is charged to processes too.
        // Method: sweep every process with a poll that takes a snapshot of the meter, and check
        // processes was charged between every two polls.
        let timebase = Timebase::read().unwrap();
        let mut collector = collector_now();
        let mut dictionary = FilesDictionary::new();
        let mut snapshots = Vec::new();

        collector
            .read_processes_with_identity(
                &mut Meter::default(),
                &mut dictionary,
                |_, _, meter, _| {
                    snapshots.push(Snapshot::take(meter, timebase)?);
                    Ok(())
                },
            )
            .unwrap();

        assert!(snapshots.len() > 1);
        for pair in snapshots.windows(2) {
            let cost = pair[1].cost_since(&pair[0]).unwrap();
            assert!(cost.ms_per_second(Source::Processes) > 0.0);
        }
    }

    #[test]
    fn reads_a_tick_without_an_smc_or_ioreport() {
        // Goal: a Mac without an SMC or IOReport channels, as CI's virtual machine is, still
        // records every other source.
        // Method: start a collector, leave out its SMC and IOReport as `new` does where they
        // fail to open, and read a tick.
        let timebase = Timebase::read().unwrap();
        let mut collector = Collector::new(timebase, Duration::ZERO).unwrap();
        collector.smc = None;
        collector.ioreport = None;

        collector.read(&mut Meter::default()).unwrap();

        assert!(!collector.processes.readings.is_empty());
        assert!(!collector.coalitions.readings.is_empty());
    }

    #[test]
    fn reads_the_starts_dropped_since_the_previous_tick() {
        // Goal: a tick's dropped starts are those the tracker dropped since the previous tick,
        // never the total it has dropped.
        // Method: read the dropped starts of a tick whose tracker has dropped 3, after a tick
        // whose tracker had dropped 2.
        let mut counts_previous = Counts {
            dropped_starts: 2,
            ..Counts::default()
        };
        let counts = Counts {
            dropped_starts: 3,
            ..Counts::default()
        };

        assert_eq!(
            1,
            read_counts_added(&mut counts_previous, counts).dropped_starts
        );
    }

    #[test]
    fn keeps_the_counts_of_a_tick_for_the_next() {
        // Goal: a tick's counts are the previous counts of the tick after it, so a start dropped
        // once counts in one tick only.
        // Method: read the dropped starts of two ticks whose tracker has dropped 1 start, both
        // after no start dropped.
        let mut counts_previous = Counts::default();
        let counts = Counts {
            dropped_starts: 1,
            ..Counts::default()
        };
        read_counts_added(&mut counts_previous, counts);

        assert_eq!(
            0,
            read_counts_added(&mut counts_previous, counts).dropped_starts
        );
    }

    #[test]
    fn reads_the_coalition_a_start_names() {
        // Goal: a tick reads the coalition of each process it saw start.
        // Method: read the coalitions of a tick whose one event is a start in launchd's
        // coalition, with nothing listed and no start dropped.
        let timebase = Timebase::read().unwrap();
        let launchd = coalitions::coalition_of(1).unwrap().unwrap();
        let start = Event::Start {
            pid: 1,
            coalition: Some(launchd),
        };
        let mut coalitions = Coalitions::new(timebase, 1);

        read_coalitions(&[start], 0, &mut Vec::new(), &mut coalitions).unwrap();

        let readings = &coalitions.readings;
        assert_eq!(
            vec![launchd],
            readings
                .iter()
                .map(|coalition| coalition.id)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn reads_no_listed_coalition_after_a_tick_that_dropped_no_start() {
        // Goal: a tick that dropped no start reads only the coalitions its starts name, never
        // those of every process listed.
        // Method: read the coalitions of a tick with every process listed, no event, and no
        // start dropped.
        let timebase = Timebase::read().unwrap();
        let mut listing = listing_now();
        let mut coalitions = Coalitions::new(timebase, listing.capacity());

        read_coalitions(&[], 0, &mut listing, &mut coalitions).unwrap();

        assert!(coalitions.readings.is_empty());
    }

    #[test]
    fn reads_every_listed_coalition_after_a_tick_that_dropped_a_start() {
        // Goal: a start dropped from a full event list takes its coalition with it, so the tick
        // that dropped it adds the coalition of every process listed.
        // Method: read the coalitions of a tick with every process listed, no event, and one
        // start dropped. launchd's coalition holds only launchd and the kernel, so no start
        // names it.
        let timebase = Timebase::read().unwrap();
        let mut listing = listing_now();
        let mut coalitions = Coalitions::new(timebase, listing.capacity());

        read_coalitions(&[], 1, &mut listing, &mut coalitions).unwrap();

        let launchd = coalitions::coalition_of(1).unwrap().unwrap();
        let readings = &coalitions.readings;
        assert!(readings.iter().any(|coalition| coalition.id == launchd));
    }

    #[test]
    fn a_dropped_start_after_the_sweep_listing_recovers_its_coalition() {
        // Goal: a poll can find a new coalition after the tick listed its processes and
        // lose the start to a full event list. The coalition still reaches this tick.
        // Method: leave launchd out of the old listing and give recovery no retained start.
        let timebase = Timebase::read().unwrap();
        let mut listing = processes::pid_list(processes::process_limit().unwrap());
        listing.push(std::process::id().cast_signed());
        let mut coalitions = Coalitions::new(timebase, listing.capacity());
        let launchd = coalitions::coalition_of(1).unwrap().unwrap();

        read_coalitions(&[], 1, &mut listing, &mut coalitions).unwrap();

        assert!(listing.contains(&1));
        assert!(
            coalitions
                .readings
                .iter()
                .any(|reading| reading.id == launchd)
        );
    }

    #[test]
    fn reconciles_a_coalition_from_a_start_the_tracker_actually_dropped() {
        // Goal: a tick recovers a coalition whose Start the tracker could not retain.
        // Method: start without watches so the two listed processes are new to the tracker.
        // Drop launchd's Start, then read a collector with an empty coalition store.
        let timebase = Timebase::read().unwrap();
        let mut collector = Collector::new(timebase, Duration::from_hours(1)).unwrap();
        collector.smc = None;
        collector.ioreport = None;
        collector.coalitions = Coalitions::new(timebase, collector.coalition_limit);
        collector.tracker = crate::tracker::tests::tracker_with_event_capacity(1);
        collector.counts_previous = collector.tracker.counts();
        let own = std::process::id().cast_signed();
        let launchd = coalitions::coalition_of(1).unwrap().unwrap();
        collector
            .tracker
            .observe(&[], &mut Meter::default())
            .unwrap();
        collector
            .tracker
            .observe(&[own, 1], &mut Meter::default())
            .unwrap();

        collector.read(&mut Meter::default()).unwrap();

        assert!(collector.counts_tick().dropped_starts > 0);
        assert_eq!(1, collector.events().len());
        assert!(matches!(collector.events()[0], Event::Start { pid, .. } if pid == own));
        assert!(!collector.events().iter().any(|event| matches!(event,
            Event::Start { coalition: Some(id), .. } if *id == launchd)));
        assert!(
            collector
                .coalitions
                .readings
                .iter()
                .any(|reading| reading.id == launchd)
        );
    }
}
