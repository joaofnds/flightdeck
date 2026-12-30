use std::io;
use std::time::Duration;

use recording_files::open_file::Rows;
use recording_files::second::Second;

use crate::battery::Battery;
use crate::clock::Timebase;
use crate::coalitions::programs::CoalitionPrograms;
use crate::coalitions::{self, Coalitions};
use crate::cost::{Meter, Snapshot, Source};
use crate::disks::Disks;
use crate::files::{FilesDictionary, SecondFill};
use crate::footprints::Footprints;
use crate::identity::ProgramReference;
use crate::interfaces::Interfaces;
use crate::ioreport::{ACTIVE_STATES_MAX, IOReport};
use crate::machine::{self, Machine};
use crate::processes::{self, Sweep};
use crate::programs;
use crate::programs::ProgramDictionary;
use crate::push_without_growing;
use crate::smc::{FANS_MAX, Smc};
use crate::system::System;
use crate::tracker::stream;
use crate::tracker::{
    Counts, EVENTS_PER_TICK_MAX, Event, EventIdentity, Limits, SampleTimer, Tracker,
};

mod follower;
#[cfg(test)]
mod recording_tests;
mod startup;
use follower::{Follower, Tracking};

pub struct Collector {
    timebase: Timebase,
    listing: Vec<i32>,
    follower: Follower,
    pub machine: Machine,
    pub interfaces: Interfaces,
    /// `None` where `IOReport` failed to open, as on a Mac with none of its channels.
    pub ioreport: Option<IOReport>,
    /// The SMC retries a failed connection even when unavailable at startup.
    pub smc: Option<Smc>,
    pub battery: Option<Battery>,
    pub disks: Option<Disks>,
    /// `None` where the program that lists footprints could not be set up.
    pub footprints: Option<Footprints>,
    pub system: System,
    /// Unavailable GPU times, aligned with each process `identities` observed.
    pub process_gpu_ns: Vec<Option<u64>>,
    pub processes: Sweep,
    pub identities: programs::sweep::Sweep,
    pub coalitions: Coalitions,
    coalition_programs: CoalitionPrograms,
    /// Scratch for a fresh listing after a dropped start. The sweep still needs its own list.
    coalition_listing: Vec<i32>,
    events: Rows<Event>,
    event_identities: Rows<EventIdentity>,
    swept: Vec<SweptChunk>,
    /// What the tracker had counted when the previous tick was read.
    counts_previous: Counts,
    /// What the tracker counted in the last tick.
    counts_tick: Counts,
    read_times: ReadTimes,
    interval: Option<stream::Interval>,
    sample_timer: Option<SampleTimer>,
    stream_sweep: Vec<(i32, u64)>,
    #[cfg(feature = "incident-probe")]
    history: History,
    cpu_limit: usize,
    process_limit: usize,
    coalition_limit: usize,
}

#[cfg(feature = "incident-probe")]
#[derive(Default)]
struct History {
    burst: Option<(u64, u64)>,
    injected: u64,
    meter: Option<crate::benchmark::Meter>,
    cut: Option<crate::benchmark::Cut>,
}

/// Elapsed continuous clock ticks in the last read. Waiting for the tracker is
/// part of the sweep, event drain and coalition reads, not extra elapsed time.
#[derive(Default)]
pub struct ReadTimes {
    pub sweep: u64,
    pub events: u64,
    pub coalitions: u64,
    pub smc: u64,
    pub tracker_wait: u64,
    /// Only a separate sample timer wakes before acquisition polls the tracker.
    pub timer_late: Option<u64>,
    pub poll_wait: u64,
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
        Self::new_following(timebase, look_interval, None, None)
    }

    /// Follows forks from the initial listing through startup and every tick. Return the
    /// original listing too, since the first fork can already have replaced it.
    pub fn new_with_identity(timebase: Timebase) -> io::Result<(Self, Vec<i32>)> {
        Self::recording(timebase, None)
    }

    /// Attach the reader before discovery starts. All observations, including
    /// the sample prefix, enter this stream. Do not append the same events twice.
    pub fn new_with_event_stream(
        timebase: Timebase,
        stream: stream::Capture,
    ) -> io::Result<(Self, Vec<i32>)> {
        Self::recording(timebase, Some(stream))
    }

    /// Keep discovery outside the burst so its events occupy consecutive stream positions.
    #[cfg(feature = "incident-probe")]
    pub fn replay_history_burst(&mut self) -> io::Result<()> {
        self.follower
            .acquire()?
            .tracker
            .replay_history_burst(0, 7_094 * 3)
    }

    #[cfg(feature = "incident-probe")]
    pub fn measure_history(&mut self, meter: crate::benchmark::Meter) {
        self.history.meter = Some(meter);
    }

    #[cfg(feature = "incident-probe")]
    pub fn take_history_cut(&mut self) -> Option<crate::benchmark::Cut> {
        self.history.cut.take()
    }

    /// Top up the next stream interval to `target` events, including native activity.
    #[cfg(feature = "incident-probe")]
    pub fn arm_history_burst(&mut self, tick: u64, target: u64) {
        assert!(self.history.burst.is_none());
        self.history.burst = Some((tick, target));
    }

    /// Number of synthetic events at the end of the last interval.
    #[cfg(feature = "incident-probe")]
    #[must_use]
    pub fn history_injected(&self) -> u64 {
        self.history.injected
    }

    /// The last sample's independent stream boundary, including quiet intervals.
    #[must_use]
    pub fn event_interval(&self) -> Option<&stream::Interval> {
        self.interval.as_ref()
    }

    /// Last PID and inclusive stream sequence at each sweep boundary.
    /// The sample's own positions stop at its admission limit.
    #[must_use]
    pub fn stream_sweep(&self) -> &[(i32, u64)] {
        &self.stream_sweep
    }

    fn recording(
        timebase: Timebase,
        stream: Option<stream::Capture>,
    ) -> io::Result<(Self, Vec<i32>)> {
        let mut first_listing = Vec::new();
        let collector =
            Self::new_following(timebase, Duration::ZERO, Some(&mut first_listing), stream)?;
        Ok((collector, first_listing))
    }

    fn new_following(
        timebase: Timebase,
        look_interval: Duration,
        first_listing: Option<&mut Vec<i32>>,
        stream: Option<stream::Capture>,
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
        let dictionary = first_listing.as_ref().map(|_| FilesDictionary::new());
        let chunks = limits.process_limit.div_ceil(PIDS_PER_POLL);
        let stream_sweep = Vec::with_capacity(if stream.is_some() { chunks } else { 0 });
        let sample_timer = stream.as_ref().map(|_| SampleTimer::new()).transpose()?;
        let (events, event_identities) =
            event_buffers(limits.events_per_tick_max, stream.is_some())?;
        let tracker = Tracker::new_following(timebase, look_interval, limits, stream)?;
        if let Some(first) = first_listing {
            first.extend_from_slice(tracker.last_listing());
        }
        let (follower, sources) = startup::follow_while(tracker, dictionary, |_| {
            startup::Sources::open(timebase, cpu_limit, limits.process_limit)
        })?;

        let mut collector = Self {
            timebase,
            listing,
            follower,
            machine: sources.machine,
            interfaces: sources.interfaces,
            ioreport: sources.ioreport,
            smc: sources.smc,
            battery: sources.battery,
            disks: sources.disks,
            footprints: sources.footprints,
            system: sources.system,
            process_gpu_ns: Vec::with_capacity(limits.process_limit),
            processes: Sweep::new(limits.process_limit),
            identities: programs::sweep::Sweep::new(limits.process_limit),
            coalitions: Coalitions::new(timebase, coalition_limit),
            coalition_programs: CoalitionPrograms::new(limits.process_limit),
            coalition_listing: processes::pid_list(limits.process_limit),
            events,
            event_identities,
            swept: Vec::with_capacity(chunks),
            stream_sweep,
            #[cfg(feature = "incident-probe")]
            history: History::default(),
            sample_timer,
            counts_previous: Counts::default(),
            counts_tick: Counts::default(),
            read_times: ReadTimes::default(),
            interval: None,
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

    /// The program of `coalition` where the last tick read none of its processes, none after a
    /// tick read without identities.
    pub(crate) fn coalition_program(&self, coalition: u64) -> Option<ProgramReference> {
        self.coalition_programs.program_of(coalition)
    }

    /// The program that started the process of `identity`, none where the last tick could not say,
    /// or was read without identities.
    pub(crate) fn starter(
        &self,
        identity: &recording_files::second::ProcessIdentity,
    ) -> Option<ProgramReference> {
        (self.coalition_programs).starter_of(identity.pid, identity.unique_id)
    }

    /// The memory of the processes of `coalition` the last tick met and was refused, added up as
    /// the footprints last listed give it. None where they give none of its processes.
    pub(crate) fn coalition_footprint(&self, coalition: u64) -> Option<u64> {
        let footprints = self.footprints.as_ref()?;
        self.coalition_programs
            .refused_of(coalition)
            .filter_map(|(pid, creation)| footprints.of(pid, creation))
            .reduce(u64::saturating_add)
    }

    /// What the tracker counted in the last tick, such as the events it dropped.
    #[must_use]
    pub fn counts_tick(&self) -> Counts {
        self.counts_tick
    }

    #[must_use]
    pub fn read_times(&self) -> &ReadTimes {
        &self.read_times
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
        // The journal needs the dictionary throughout the wait. Let the follower handle
        // process notices, then poll for a batch that raced the timer.
        self.read_times.timer_late = None;
        self.read_times.poll_wait = 0;
        if let Some(timer) = &mut self.sample_timer {
            self.follower.acquire()?.tracker.set_event_room(event_room);
            self.identities.clear();
            let due = meter.measure(Source::Events, || {
                timer.wait(deadline, || Ok(self.follower.acquire()?.tracker.drained()))
            })?;
            if !due {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let woke = crate::clock::now();
            self.read_times.timer_late = Some(woke.saturating_sub(deadline));
            let (_consumer, mut tracking) = self.follower.acquire_for_poll()?;
            self.read_times.poll_wait = crate::clock::now() - woke;

            return tracking.poll();
        }
        // Without a separate sample timer the deadline shares the process
        // queue. The follower must not take its one-shot wake.
        let (_consumer, mut tracking) = self.follower.acquire_for_poll()?;
        let Tracking {
            tracker,
            capture,
            dictionary,
            ..
        } = &mut *tracking;
        tracker.set_event_room(event_room);
        if let Some(dictionary) = dictionary {
            self.identities.clear();
            capture.clear();
            tracker.follow_until_with_identity(deadline, meter, capture, dictionary)
        } else {
            tracker.follow_until(deadline, meter)
        }
    }

    /// Stop discovery before the last marker and the final seal.
    pub fn stop_following(&mut self) -> io::Result<()> {
        // A final wait after the join must service the process queue itself.
        self.sample_timer = None;
        self.follower.stop()
    }

    /// Freeze discovery before checking for events admitted during the write. If there
    /// are any, the acquisition thread must still finish one tick at its deadline.
    pub fn finish_when_drained(&mut self) -> io::Result<bool> {
        self.stop_following()?;
        Ok(self.follower.acquire()?.tracker.drained())
    }

    /// What the tracker had counted at the last drain. Later discoveries belong
    /// to the next tick, even when they arrive before this tick reaches disk.
    #[must_use]
    pub(crate) fn counts(&self) -> Counts {
        self.counts_previous
    }

    /// The report starts after the first append. Count batches completed during it
    /// in the baseline, without draining their events or changing the next tick's counts.
    pub(crate) fn snapshot(&self, meter: &Meter, timebase: Timebase) -> io::Result<Snapshot> {
        let tracking = self.follower.acquire()?;
        let mut total = Meter::default();
        total.absorb(meter)?;
        total.absorb(&tracking.meter)?;
        Snapshot::take(&total, timebase)
    }

    /// Lend the recording's names to the writer. A caller that provided its own
    /// dictionary must append from that dictionary and gets `InvalidInput` here.
    pub fn programs(&self) -> io::Result<&impl recording_files::open_file::Programs> {
        self.follower.programs()
    }

    pub(crate) fn shared_programs(
        &self,
    ) -> impl recording_files::open_file::Programs + Send + 'static + use<> {
        self.follower.shared_programs()
    }

    /// Keep names in the pending sample and in any blocks still in use by the reader.
    pub fn reclaim_programs(&mut self, second: &Second, fill: &SecondFill) -> io::Result<()> {
        self.reclaim_with(second, fill, std::iter::empty())
    }

    pub(crate) fn reclaim_with(
        &mut self,
        second: &Second,
        fill: &SecondFill,
        retained: impl Iterator<Item = u32>,
    ) -> io::Result<()> {
        let mut tracking = self.follower.acquire()?;
        // A delayed reader can still be resolving a name absent from the sample.
        let Tracking {
            tracker,
            dictionary,
            ..
        } = &mut *tracking;
        let Some(dictionary) = dictionary else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let unread = tracker.unread_programs().chain(retained);
        let swept = self.identities.retained_programs();
        let coalitions = self.coalition_programs.retained_programs();
        dictionary.reclaim_with(second, fill, unread.chain(swept).chain(coalitions));
        Ok(())
    }

    pub fn read(&mut self, meter: &mut Meter) -> io::Result<()> {
        self.read_inner(meter, None, false)
    }

    /// End background discovery at the last scheduled drain. The writer must never
    /// admit events for a tick beyond the recording's limit.
    pub fn read_last(&mut self, meter: &mut Meter) -> io::Result<()> {
        self.read_inner(meter, None, true)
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

    /// Lists the footprints of the processes the tick was refused, about once a minute. It follows
    /// `read`, whose sweep says which processes they are.
    pub fn read_footprints(&mut self, continuous_ns: u64, meter: &mut Meter) -> io::Result<()> {
        if let Some(footprints) = &mut self.footprints {
            meter.measure(Source::Coalitions, || {
                let failed_before = footprints.failed();
                let swept = self.identities.observations();
                if let Err(error) = footprints.refresh(continuous_ns, swept) {
                    if failed_before != Some(error) {
                        crate::diagnostics::error(format_args!(
                            "collector: footprint listing failed: {error:?}"
                        ));
                    }
                }

                Ok(())
            })?;
        }

        Ok(())
    }

    /// The CPU time of the runs that listed footprints, which this process's children's time holds.
    #[must_use]
    pub fn footprints_cpu_ns(&self) -> u64 {
        self.footprints.as_ref().map_or(0, Footprints::cpu_ns)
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

    /// Lends a numeric collector a dictionary for one tick. A recording already names
    /// its discoveries in its own dictionary and returns `InvalidInput` here. Use `read`
    /// on that collector.
    pub fn read_with_identity(
        &mut self,
        meter: &mut Meter,
        dictionary: &mut dyn ProgramDictionary,
    ) -> io::Result<()> {
        if self.follower.acquire()?.dictionary.is_some() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.read_inner(meter, Some(dictionary), false)
    }

    fn read_inner<'dictionary>(
        &mut self,
        meter: &mut Meter,
        mut dictionary: Option<&mut (dyn ProgramDictionary + 'dictionary)>,
        last: bool,
    ) -> io::Result<()> {
        let listing_capacity = self.listing.capacity();
        let events_capacity = self.events.capacity();

        meter.measure(Source::Machine, || self.machine.read())?;
        self.follower
            .poll_borrowed(meter, dictionary.as_deref_mut())?;
        self.read_inner_optional(meter, dictionary.as_deref_mut())?;
        self.follower.wait = 0;
        let sweep_start = crate::clock::now();
        // The dictionary still belongs to the recording after the worker joins. The
        // final sweep must compare and name processes even when it runs on its own.
        if dictionary.is_some() || self.follower.acquire_timed()?.dictionary.is_some() {
            self.read_processes_with_identity(
                meter,
                dictionary.as_deref_mut(),
                |tracker, capture, meter, dictionary| {
                    tracker.poll_with_identity(meter, capture, dictionary)
                },
            )?;
        } else {
            meter.measure(Source::Processes, || self.read_processes())?;
            self.follower
                .acquire_timed()?
                .tracker
                .observe(&self.listing, meter)?;
        }
        let events_start = crate::clock::now();
        self.read_times.sweep = events_start - sweep_start;
        if last {
            self.stop_following()?;
        }
        self.read_inner_events(meter)?;
        let coalitions_start = crate::clock::now();
        self.read_times.events = coalitions_start - events_start;
        meter.measure(Source::Coalitions, || {
            read_coalitions(
                &self.events,
                self.counts_tick.dropped_starts,
                &mut self.coalition_listing,
                &mut self.coalitions,
            )
        })?;
        meter.measure(Source::Coalitions, || {
            self.read_coalition_programs(dictionary, &mut coalitions::programs::Native)
        })?;
        self.read_times.tracker_wait = self.follower.wait;
        let smc_start = crate::clock::now();
        self.read_times.coalitions = smc_start - coalitions_start;
        if let Some(smc) = &mut self.smc {
            read_smc(smc, meter)?;
        }
        self.read_times.smc = crate::clock::now() - smc_start;

        assert!(!self.listing.is_empty());
        assert!(self.events.len() <= EVENTS_PER_TICK_MAX);
        assert_eq!(listing_capacity, self.listing.capacity());
        assert_eq!(events_capacity, self.events.capacity());
        Ok(())
    }

    /// Transfer the events, drop counts and discovery charges together. Release the tracker
    /// before the coalition reads, which may themselves need another process listing.
    fn read_inner_events(&mut self, meter: &mut Meter) -> io::Result<()> {
        let mut tracking = self.follower.acquire_timed()?;
        tracking.charge(meter)?;
        meter.measure(Source::Events, || {
            // Hold the discovery lock from counting the native prefix through the cut.
            #[cfg(feature = "incident-probe")]
            {
                self.history.injected = match self.history.burst.take() {
                    Some((tick, target)) => tracking.tracker.fill_history_burst(tick, target)?,
                    None => 0,
                };
            }
            self.events.clear();
            self.event_identities.clear();
            self.counts_tick =
                read_counts_added(&mut self.counts_previous, tracking.tracker.counts());
            self.interval = tracking.tracker.end_interval()?;
            // No discovery can enter the new interval until we release the lock.
            // Bracket its opening here, before any work on the drained sample.
            #[cfg(feature = "incident-probe")]
            if let Some(meter) = &mut self.history.meter {
                let before = meter.read()?;
                let after = meter.read()?;
                self.history.cut = Some(crate::benchmark::Cut {
                    before,
                    after,
                    children: crate::benchmark::children_at_cut(self.footprints.as_ref())?,
                });
            }
            let drained = tracking.tracker.drain_observations();
            assert!(drained.len() <= self.events.capacity());
            assert!(drained.len() <= self.event_identities.capacity());
            self.events.prepare(drained.len())?;
            self.event_identities.prepare(drained.len())?;
            for observation in drained {
                self.events.push(observation.event);
                self.event_identities.push(observation.identity);
            }
            // Discoveries during the append belong to a fresh tick. Its wait can
            // reduce the allowance, just as it can for events found at startup.
            tracking.tracker.set_event_room(EVENTS_PER_TICK_MAX);
            drop(tracking);
            if let Err(error) = self.events.release_spare() {
                crate::diagnostics::error(format_args!(
                    "collector: releasing event pages: {:?}",
                    error.kind()
                ));
            }
            if let Err(error) = self.event_identities.release_spare() {
                crate::diagnostics::error(format_args!(
                    "collector: releasing event identity pages: {:?}",
                    error.kind()
                ));
            }
            Ok(())
        })
    }

    /// Names each coalition none of whose processes the tick read. A caller's dictionary lasts
    /// one tick, so no program named in it is kept for the next.
    fn read_coalition_programs(
        &mut self,
        supplied: Option<&mut (dyn ProgramDictionary + '_)>,
        calls: &mut impl coalitions::programs::ProcessCalls,
    ) -> io::Result<()> {
        let recording = self.follower.acquire_timed()?.dictionary.is_some();
        let dictionary: &mut dyn ProgramDictionary = match (recording, supplied) {
            (true, None) => &mut self.follower,
            (false, supplied) => {
                self.coalition_programs.clear();
                match supplied {
                    Some(names) => names,
                    None => return Ok(()),
                }
            }
            (true, Some(_)) => unreachable!("a sweep and its notices share one dictionary"),
        };

        self.coalition_programs.update_with(
            calls,
            (self.identities.observations(), self.identities.turn()),
            (&self.events, &self.event_identities),
            dictionary,
        )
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
        self.follower
            .poll_borrowed(meter, dictionary.as_deref_mut())?;
        if let Some(ioreport) = &mut self.ioreport {
            read_ioreport(ioreport, meter)?;
            self.follower.poll_borrowed(meter, dictionary)?;
        }
        Ok(())
    }

    fn read_processes(&mut self) -> io::Result<()> {
        processes::list_pids(&mut self.listing)?;

        self.identities.clear();
        self.swept.clear();
        self.stream_sweep.clear();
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
        supplied: Option<&mut (dyn ProgramDictionary + '_)>,
        mut poll: impl FnMut(
            &mut Tracker,
            &mut programs::sweep::Sweep,
            &mut Meter,
            &mut dyn ProgramDictionary,
        ) -> io::Result<()>,
    ) -> io::Result<()> {
        // Keep listing, reconciliation and the interleaved polls in one order. No
        // background poll can slip between reading a chunk and dating its observations.
        let (_consumer, mut tracking) = self.follower.acquire_for_poll()?;
        let Tracking {
            tracker,
            capture,
            dictionary,
            ..
        } = &mut *tracking;
        let dictionary: &mut dyn ProgramDictionary = match (dictionary, supplied) {
            (Some(names), None) => names,
            (None, Some(names)) => {
                self.identities.forget_programs();
                names
            }
            _ => unreachable!("a sweep and its notices share exactly one dictionary"),
        };
        meter.measure(Source::Processes, || {
            processes::list_pids(&mut self.listing)?;
            self.identities
                .begin(&mut self.processes, &mut self.listing);
            Ok(())
        })?;
        tracker.observe_with_identity(&self.listing, meter, capture, dictionary)?;

        self.swept.clear();
        self.stream_sweep.clear();
        for chunk in self.listing.chunks(PIDS_PER_POLL) {
            meter.measure(Source::Processes, || {
                self.identities
                    .run_chunk(self.timebase, &mut self.processes, chunk, dictionary)
            })?;
            let swept = SweptChunk {
                last_pid: chunk[chunk.len() - 1],
                events_admitted: tracker.events_admitted(),
            };
            if let Some(previous) = self.swept.last() {
                assert!(previous.last_pid < swept.last_pid);
                assert!(previous.events_admitted <= swept.events_admitted);
            }
            if let Some(position) = tracker.stream_position() {
                push_without_growing(&mut self.stream_sweep, (swept.last_pid, position));
            }
            push_without_growing(&mut self.swept, swept);
            poll(tracker, capture, meter, dictionary)?;
        }

        self.identities.end(&self.processes, &self.listing);
        Ok(())
    }
}

pub(crate) fn read_ioreport(ioreport: &mut IOReport, meter: &mut Meter) -> io::Result<()> {
    meter.measure(Source::IOReport, || {
        if let Err(error) = ioreport.read() {
            crate::diagnostics::error(format_args!("collector: IOReport read failed: {error:?}"));
        }
        Ok(())
    })
}

/// The SMC takes about 52 ms to answer for the 268 temperatures of an M5 Pro, and longer on
/// a busy Mac. It gives no counters, so a late reading of it is still right, while a counter
/// read after it would hold work of the next second.
pub(crate) fn read_smc(smc: &mut Smc, meter: &mut Meter) -> io::Result<()> {
    meter.measure(Source::Smc, || {
        if let Err(error) = smc.read() {
            crate::diagnostics::error(format_args!("collector: SMC read failed: {error:?}"));
        }
        Ok(())
    })
}

fn event_buffers(
    capacity: usize,
    streaming: bool,
) -> io::Result<(Rows<Event>, Rows<EventIdentity>)> {
    if streaming {
        Ok((Rows::mapped(capacity)?, Rows::mapped(capacity)?))
    } else {
        Ok((Rows::with_capacity(capacity), Rows::with_capacity(capacity)))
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

fn new_footprints(process_limit: usize) -> Option<Footprints> {
    match Footprints::open(process_limit) {
        Ok(footprints) => Some(footprints),
        Err(error) => {
            crate::diagnostics::error(format_args!(
                "collector: footprint listing setup failed: {error:?}"
            ));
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
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;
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

    /// Hold a child on its input until discovery sees it.
    pub(super) fn held_child() -> OwnedChild {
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
    fn the_previous_ticks_limit_cannot_drop_a_start_during_its_append() {
        // Goal: a smaller event allowance lasts only until that tick's drain.
        // Method: allow no events in the first tick. Start and reap a child in the
        // next batch before the second wait can give the tracker its full allowance.
        let (mut collector, _) = Collector::new_with_identity(Timebase::read().unwrap()).unwrap();
        let mut meter = Meter::default();
        collector
            .wait_until(crate::clock::now(), 0, &mut meter)
            .unwrap();
        collector.read(&mut meter).unwrap();
        assert!(collector.events().is_empty());
        let mut child = held_child();
        let pid = child.child.id().cast_signed();

        collector.follower.wait_for_start(pid);
        drop(child.child.stdin.take());
        assert!(child.wait(Duration::from_secs(10)).success());
        collector
            .wait_until(crate::clock::now(), EVENTS_PER_TICK_MAX, &mut meter)
            .unwrap();
        collector.read_last(&mut meter).unwrap();

        assert_eq!(starts_of(collector.events(), pid), 1);
    }

    #[test]
    fn a_borrowed_dictionary_stays_with_its_caller() {
        // Goal: a borrowed program entry must never reach an unrelated dictionary.
        // Method: give a numeric collector a dictionary for one read. Both appending
        // from an owned dictionary and reclaiming one must still be refused.
        let mut collector = collector_now();
        let fill = SecondFill::new(&collector, processes::own_pid().unwrap());
        collector
            .read_with_identity(&mut Meter::default(), &mut FilesDictionary::new())
            .unwrap();

        let reclaim = collector.reclaim_programs(&Second::new(), &fill);

        assert_eq!(reclaim.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        let programs = collector.programs();
        assert!(matches!(programs, Err(error) if error.kind() == io::ErrorKind::InvalidInput));
    }

    #[test]
    fn a_coalition_is_named_in_the_dictionary_lent_for_the_tick() {
        // Goal: a program's number means nothing in another dictionary.
        // Method: lend one dictionary, then another that numbered a program of its own first,
        // and look up launchd's coalition, which holds only launchd and the kernel, in it.
        let mut collector = collector_now();
        let mut meter = Meter::default();
        collector
            .read_with_identity(&mut meter, &mut FilesDictionary::new())
            .unwrap();
        let mut dictionary = FilesDictionary::new();
        let other = crate::identity::ProgramBytes {
            executable_name: b"other",
            app_path: None,
        };
        dictionary.intern_program(&other, &mut None).unwrap();

        collector
            .read_with_identity(&mut meter, &mut dictionary)
            .unwrap();

        let launchd = coalitions::coalition_of(1).unwrap().unwrap();
        let program = collector.coalition_program(launchd).unwrap();
        let name = dictionary.program(program.number()).executable_name;
        assert_eq!(name, b"kernel_task");
    }

    #[test]
    fn a_process_is_named_in_the_dictionary_lent_for_the_tick() {
        // Goal: a program kept from one tick to the next is not kept from one dictionary to
        // another.
        // Method: lend one dictionary until this process's program is kept, then another that
        // numbered a program of its own first, and look this process up in it.
        let mut collector = collector_now();
        let mut meter = Meter::default();
        let mut before = FilesDictionary::new();
        for _tick in 0..3 {
            collector
                .read_with_identity(&mut meter, &mut before)
                .unwrap();
        }
        let mut dictionary = FilesDictionary::new();
        let other = crate::identity::ProgramBytes {
            executable_name: b"other",
            app_path: None,
        };
        dictionary.intern_program(&other, &mut None).unwrap();

        collector
            .read_with_identity(&mut meter, &mut dictionary)
            .unwrap();

        let own = processes::own_pid().unwrap();
        let mut observations = collector.identities.observations().iter();
        let observed = observations.find(|observed| observed.pid == own).unwrap();
        let program = dictionary.program(observed.program().unwrap().number());
        let executable = std::env::current_exe().unwrap();
        let name = executable.file_name().unwrap().as_encoded_bytes();
        assert_eq!(program.executable_name, name);
    }

    #[test]
    fn a_recording_refuses_a_second_dictionary_and_keeps_following() {
        // Goal: a start and its sweep always name programs in the same dictionary.
        // Method: offer a recording a caller's dictionary, then read the same tick normally.
        let (mut collector, _) = Collector::new_with_identity(Timebase::read().unwrap()).unwrap();
        let mut meter = Meter::default();
        let mut dictionary = FilesDictionary::new();

        let calls = crate::allocator_count::allocator_calls_in(|| {
            let refused = collector.read_with_identity(&mut meter, &mut dictionary);
            assert_eq!(refused.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        });

        assert_eq!(calls, 0);
        collector.read_last(&mut meter).unwrap();
        assert!(!collector.identities.observations().is_empty());
    }

    #[test]
    fn a_borrowed_dictionary_still_sees_starts_between_sources() {
        // Goal: a caller lending its dictionary for just one tick has no worker.
        // Method: leave a start pending before the interface read. With IOReport and
        // SMC off, the recorder must have polled before it lists processes.
        let mut collector = collector_now();
        let mut dictionary = FilesDictionary::new();
        let mut child = held_child();
        let pid = child.child.id().cast_signed();

        let mut meter = Meter::default();
        for _attempt in 0..POLLS_MAX {
            collector
                .read_inner_optional(&mut meter, Some(&mut dictionary))
                .unwrap();
            let tracking = collector.follower.acquire().unwrap();
            if tracking.tracker.observations().iter().any(
                |item| matches!(item.event, Event::Start { pid: started, .. } if started == pid),
            ) {
                break;
            }
        }
        collector.read_inner_events(&mut meter).unwrap();
        assert_eq!(starts_of(collector.events(), pid), 1);
        drop(child.child.stdin.take());
        assert!(child.wait(Duration::from_secs(10)).success());
    }

    #[test]
    fn the_report_excludes_discovery_before_its_first_mark() {
        // Goal: a child's start may belong to tick two even though the work of finding
        // it during tick one's append predates the report's CPU interval.
        // Method: hold the child through the mark. Join before the mark so only the
        // transfer of the earlier batch can add start reads to the next drain.
        use crate::run_report::{Mark, Span};

        let timebase = Timebase::read().unwrap();
        let (mut collector, _) = Collector::new_with_identity(timebase).unwrap();
        let mut meter = Meter::default();
        let mut child = held_child();
        let pid = child.child.id().cast_signed();
        collector.follower.wait_for_start(pid);
        collector.stop_following().unwrap();
        let span = Span::begin(Mark::take(&meter, timebase, &collector).unwrap(), 2);

        collector.read_inner_events(&mut meter).unwrap();
        let end = Mark::take(&meter, timebase, &collector).unwrap();
        let cost = span.cost_until(&end).unwrap();

        assert_eq!(starts_of(collector.events(), pid), 1);
        assert!(cost.ms_per_second(Source::StartReads).abs() < f64::EPSILON);
        drop(child.child.stdin.take());
        assert!(child.wait(Duration::from_secs(10)).success());
    }

    #[test]
    fn records_a_child_reaped_after_opening_before_the_first_tick() {
        // Goal: a start survives even when the recorder is still preparing its files.
        // Method: hold acquisition after opening the sources, wait for the child's start,
        // then reap it before the recorder can list a single process for its first tick.
        let timebase = Timebase::read().unwrap();
        let mut meter = Meter::default();
        let (mut collector, _) = Collector::new_with_identity(timebase).unwrap();
        let mut child = collector.follower.after_exec(held_child);
        let pid = child.child.id().cast_signed();
        let mut expected = Err(programs::CreationError::NotRead);
        programs::read_creation(pid, false, &mut expected);

        collector.follower.wait_for_start(pid);
        drop(child.child.stdin.take());
        assert!(child.wait(Duration::from_secs(10)).success());
        collector.read(&mut meter).unwrap();

        assert_eq!(starts_of(collector.events(), pid), 1);
        let expected = expected.unwrap();
        assert!(collector.event_identities().iter().any(|identity| {
            identity.pid == pid
                && matches!(
                    identity.creation,
                    EventCreation::Program(ProcessIdentity::Measured { creation, .. }, _)
                        if creation == expected
                )
        }));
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
            .read_processes_with_identity(
                &mut Meter::default(),
                Some(&mut dictionary),
                |_, _, _, _| {
                    polls += 1;
                    Ok(())
                },
            )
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
                Some(&mut dictionary),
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
                Some(&mut dictionary),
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
        let mut tracking = collector.follower.acquire().unwrap();
        let mut events = tracking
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
                Some(&mut dictionary),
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
                &collector
                    .follower
                    .acquire()
                    .unwrap()
                    .tracker
                    .drain_events()
                    .collect::<Vec<_>>(),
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
                Some(&mut dictionary),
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
    fn slow_sensors_delay_no_reading_of_a_process_or_a_coalition() {
        // Goal: each counter is read close to the tick's clock however long the SMC takes, since
        // a counter read late holds work of the next second and its rate is wrong in both.
        // Method: have the SMC note the CPU time this process and its coalition have used and
        // answer only once both have used more, then check the tick read neither past the note.
        let timebase = Timebase::read().unwrap();
        let own_pid = processes::own_pid().unwrap();
        let own_coalition = coalitions::coalition_of(own_pid).unwrap().unwrap();
        let used_ns = move || {
            let own = processes::read_usage(timebase, own_pid).unwrap().unwrap();
            let mut coalitions = Coalitions::new(timebase, 1);
            coalitions.add(own_coalition).unwrap();
            coalitions.read().unwrap();
            [own.user_ns + own.system_ns, coalitions.readings[0].cpu_ns]
        };
        let noted = Rc::new(Cell::new([0; 2]));
        let mut collector = collector_now();
        collector.smc = Some(crate::smc::tests::m5_pro_smc({
            let noted = Rc::clone(&noted);
            move || {
                let before = used_ns();
                noted.set(before);
                let grown = (0..POLLS_MAX * 1_000).any(|_| {
                    let after = used_ns();
                    after[0] > before[0] && after[1] > before[1]
                });
                assert!(grown);
            }
        }));

        collector.read(&mut Meter::default()).unwrap();

        let [own_ns, coalition_ns] = noted.get();
        let own = collector
            .processes
            .readings
            .iter()
            .find(|process| process.pid == own_pid)
            .unwrap();
        let coalition = collector
            .coalitions
            .readings
            .iter()
            .find(|coalition| coalition.id == own_coalition)
            .unwrap();
        assert!(own.usage.user_ns + own.usage.system_ns <= own_ns);
        assert!(coalition.cpu_ns <= coalition_ns);
        assert!(collector.smc.unwrap().reading().is_some());
    }

    #[test]
    fn a_tick_with_a_failed_ioreport_read_leaves_no_previous_reading() {
        // A missing sample must clear the previous reading while the tick continues.
        let mut collector = collector_now();
        collector.ioreport = Some(crate::ioreport::tests::one_core());
        collector.read(&mut Meter::default()).unwrap();
        let report = collector.ioreport.as_mut().unwrap();
        assert!(report.reading().is_some());
        crate::ioreport::tests::fail_read(report);

        collector.read(&mut Meter::default()).unwrap();

        assert!(collector.ioreport.unwrap().reading().is_none());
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
        let own = std::process::id().cast_signed();
        let launchd = coalitions::coalition_of(1).unwrap().unwrap();
        {
            let mut tracking = collector.follower.acquire().unwrap();
            let tracker = &mut tracking.tracker;
            *tracker = crate::tracker::tests::tracker_with_event_capacity(1);
            collector.counts_previous = tracker.counts();
            tracker.observe(&[], &mut Meter::default()).unwrap();
            tracker.observe(&[own, 1], &mut Meter::default()).unwrap();
        }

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
