//! The store's ring adapter. It follows the newest run the recording registers and derives a
//! second and its Apps from each tick the run's ring publishes.

use std::io::ErrorKind;
use std::mem;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use collector::recording::{Registry, RegistryBuffer, read_identity};
use collector::ring::{
    Found, FoundEvent, IdentityObservation, RingReader, RingWaker, RunIdentity, Shape, Tick,
};
use collector::tracker::{EVENTS_PER_TICK_MAX, Event};
use persistence::{Error, NumberedEvent};

use super::Failure;
use super::native::{Input, OwnedFrame, PrepareError, Prepared};
use crate::cancellation::Operation;
use crate::live_apps::{Frame, Publication, PublicationEvents};
use crate::recording::MachineMinute;
#[path = "native_workspace.rs"]
mod native_workspace;

#[cfg(test)]
#[path = "handoff_tests.rs"]
mod handoff_tests;

/// The ticks one read takes in, well above the ticks a ring publishes between two steps.
pub(super) const TICKS_PER_READ_MAX: usize = 256;

/// The steps between two looks at the runs registry for a newer run than the one the store
/// follows, so a step between two of the ring's ticks reads no file.
pub(super) const FOLLOW_STEPS: u32 = 10;

/// The largest ring the store maps.
const MAPPED_BYTES_MAX: usize = 1 << 30;

pub(super) struct Ring {
    root: PathBuf,
    budget: Arc<super::ByteBudget>,
    runs: PathBuf,
    registry: RegistryBuffer,
    source: Option<Source>,
    terminal: Option<super::recording::Terminal>,
    /// The steps since the store last looked at the runs registry, and what it found there.
    unlooked_steps: u32,
    followed: Result<(), Failure>,
    registered: bool,
    /// Whether the ring the store follows published a tick since the store last looked.
    published: bool,
    /// Whether the Store took a tick whose pages of the ring it has not given back.
    pages_held: bool,
    delta: Option<Delta>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Delta {
    Covered,
    Overrun,
}

enum EventCapture {
    Ready,
    TooMany,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Status {
    pub identity: RunIdentity,
    pub completed: bool,
    pub losses: persistence::Losses,
}

/// The ring of one run, and the room to take its ticks in.
struct Source {
    reader: RingReader,
    /// What ends a wait on the ring, while the ring can still be mapped.
    waker: Option<Arc<RingWaker>>,
    identity: RunIdentity,
    complete: bool,
    /// Whether the ring follows on from the last reading of a saved minute.
    follows_saved: bool,
    tick: Tick,
    /// The identities of the processes of the tick just read, where the ring holds them.
    identities: Vec<IdentityObservation>,
    /// The events of the tick just read, with their identities where the ring holds them.
    events: Vec<(u64, u64, Event)>,
    event_identities: Vec<IdentityObservation>,
    /// The tick read last and the one before it, each as a machine minute of one tick, so a
    /// second from the ring is derived as one from a sealed minute is.
    current: MachineMinute,
    previous: MachineMinute,
    /// The App rule's frame of the saved minute before the ring's first tick.
    previous_frame: Option<Box<Frame>>,
    native_pending: Option<Prepared>,
    process_names: Option<super::payload::ProcessNames>,
    native_frame: Option<OwnedFrame>,
    native_events_ready: bool,
    native_workspace: Option<super::ByteReservation>,
    /// Saved minute capacities exceeding the two existing native machine buffers.
    terminal_workspace: Option<super::ByteReservation>,
    machine_workspace_bytes: usize,
    losses: persistence::Losses,
}

impl Ring {
    pub(super) fn with_budget(root: PathBuf, budget: Arc<super::ByteBudget>) -> Self {
        Self {
            budget,
            runs: root.join("runs"),
            root,
            registry: [0; _],
            source: None,
            terminal: None,
            unlooked_steps: FOLLOW_STEPS,
            followed: Ok(()),
            registered: false,
            published: false,
            pages_held: false,
            delta: None,
        }
    }

    /// A ring with a budget of its own, which a test that reads no publication into a store through
    /// it gives it.
    #[cfg(test)]
    pub(super) fn new(root: PathBuf) -> Self {
        Self::with_budget(root, Arc::new(super::ByteBudget::new(super::BYTES_MAX)))
    }

    /// Hands `push` the run, the second and the Apps of each tick the ring published since the
    /// last read, oldest first, as the store's read prepares them, until the ring has no more or
    /// `push` refuses one, which the next read hands it again.
    #[cfg(test)]
    pub(super) fn read<Push>(&mut self, mut push: Push) -> Result<(), Failure>
    where
        Push: FnMut(&RunIdentity, &super::MachineSecond, super::apps::TickApps<'_>) -> bool,
    {
        let budget = Arc::clone(&self.budget);
        let operation = Arc::new(crate::cancellation::Cancellation::default())
            .operation(0)
            .unwrap();
        for _ in 0..TICKS_PER_READ_MAX {
            let read =
                self.read_prepared(&budget, &operation, None, |run, prepared| {
                    match &prepared.machine {
                        Some(machine) => push(
                            run,
                            machine,
                            super::apps::TickApps::Loaded(&mut prepared.apps),
                        ),
                        None => true,
                    }
                });
            match read.map_err(super::native_acceptance::read_failure)? {
                super::native::NativeRead::Accepted | super::native::NativeRead::Missed => {}
                super::native::NativeRead::Idle | super::native::NativeRead::Blocked => {
                    return Ok(());
                }
            }
        }

        Ok(())
    }

    /// Prepares at most one publication so its payload sees the newest accepted App names.
    pub(super) fn read_prepared(
        &mut self,
        budget: &Arc<super::ByteBudget>,
        operation: &Operation,
        previous_apps: Option<&super::AppsSecond>,
        mut push: impl FnMut(&RunIdentity, &mut Prepared) -> bool,
    ) -> Result<super::native::NativeRead, PrepareError> {
        use super::native::NativeRead;
        assert!(Arc::ptr_eq(&self.budget, budget));
        let Some(source) = &mut self.source else {
            return Ok(NativeRead::Idle);
        };
        assert!(source.native_workspace.is_some());
        operation.check().map_err(PrepareError::Source)?;
        if source.native_pending.is_none() {
            match source.read_tick().map_err(|error| {
                source.complete = false;
                PrepareError::Source(error.into())
            })? {
                Found::Publication { publication, .. } => {
                    self.published = true;
                    source.begin_native(publication)?;
                }
                Found::Missed { .. } => {
                    source.complete = false;
                    if self.delta.is_some() {
                        self.delta = Some(Delta::Overrun);
                    }
                    return Ok(NativeRead::Missed);
                }
                Found::Nothing => return Ok(NativeRead::Idle),
            }
        }
        source.prepare_native(budget, operation, previous_apps)?;
        let prepared = source
            .native_pending
            .as_mut()
            .unwrap_or_else(|| unreachable!("native candidate"));
        prepared.apps.metadata.origin = super::native::Origin::Live(source.losses);
        if !push(&source.identity, prepared) {
            return Ok(NativeRead::Blocked);
        }
        let mut accepted = source
            .native_pending
            .take()
            .unwrap_or_else(|| unreachable!("accepted native candidate"));
        accepted.commit_names(
            source
                .process_names
                .as_mut()
                .unwrap_or_else(|| unreachable!("native captured-name namespace")),
        );
        source.native_frame = accepted.into_frame();
        mem::swap(&mut source.current, &mut source.previous);
        self.pages_held = true;
        Ok(NativeRead::Accepted)
    }

    /// Gives back the pages of the ring that the ticks the Store took since the last call were
    /// read from. The Store keeps its own copy of each tick, and macOS charges the app for a
    /// page of the ring it read for as long as the page stays mapped. A mapping macOS refuses
    /// leaves the reader the one it has, so the refusal is reported and the Store reads on.
    pub(super) fn release_pages(&mut self) {
        let Some(source) = &mut self.source else {
            return;
        };

        if self.pages_held {
            self.pages_held = false;
            match source.reader.release_pages() {
                Ok(()) => persistence::work::ingestion::record(
                    persistence::work::ingestion::Key::Unattributed {
                        recording: source.identity.recording,
                    },
                    persistence::work::ingestion::Kind::RingPagesReleased,
                ),
                Err(error) => {
                    collector::diagnostics::error(format_args!("ring page release: {error}"));
                }
            }
        }
    }

    pub(super) fn accept(&mut self, terminal: Option<super::recording::Terminal>) {
        assert!(self.source.is_none());
        self.terminal = terminal;
    }

    /// Follows the newest run the recording registers, from the oldest tick its ring holds,
    /// once that ring can be read. Until then the store follows the run it followed before. It
    /// looks at the registry once in `FOLLOW_STEPS` steps and otherwise answers what it found
    /// there, so the steps between two of the ring's ticks read no file. A run starts only once
    /// the collector of the run before it stops, so while the ring the store follows publishes,
    /// the store skips the look unless the last one failed.
    pub(super) fn follow(&mut self) -> Result<(), Failure> {
        if self.unlooked_steps < FOLLOW_STEPS {
            self.unlooked_steps += 1;
            return self.followed;
        }

        self.unlooked_steps = 1;
        let published = mem::replace(&mut self.published, false);
        if published {
            if self.followed.is_ok() {
                return self.followed;
            }
        }

        self.followed = self.follow_newest();
        self.followed
    }

    /// Whether the store follows the newest run the registry named at the last look.
    pub(super) fn follows_newest(&self) -> bool {
        self.followed.is_ok() && self.registered
    }

    /// Whether the next `follow` looks at the registry rather than answer the last look.
    pub(super) fn follow_looks(&self) -> bool {
        self.unlooked_steps >= FOLLOW_STEPS
    }

    pub(super) fn caught_up(&mut self) -> Result<bool, Failure> {
        self.caught_up_read(RingReader::publication_newest)
    }

    pub(super) fn caught_up_read(
        &mut self,
        read: impl FnOnce(&RingReader) -> std::io::Result<u64>,
    ) -> Result<bool, Failure> {
        if self.reload_required() {
            return Ok(false);
        }
        if self
            .source
            .as_ref()
            .is_some_and(|source| source.native_pending.is_some())
        {
            return Ok(false);
        }

        let Some(source) = &mut self.source else {
            return Ok(true);
        };

        let newest = match read(&source.reader) {
            Ok(newest) => newest,
            Err(error) => {
                source.complete = false;
                return Err(Failure::Ring(error.kind()));
            }
        };

        Ok(source.reader.next_publication() > newest)
    }

    pub(super) fn complete(&self, recording: &collector::ring::Identity) -> bool {
        if self.followed.is_err() {
            return false;
        }
        if !self.registered {
            return false;
        }

        let Some(source) = &self.source else {
            return false;
        };
        if source.identity.recording != *recording {
            return false;
        }

        source.complete
    }

    /// Whether the run's ring follows on from the last reading of a saved minute, so its
    /// completeness proves it misses no reading the recording did not save.
    pub(super) fn follows_saved(&self) -> bool {
        self.source
            .as_ref()
            .is_some_and(|source| source.follows_saved)
    }

    #[cfg(test)]
    pub(super) fn name_observation(&self) -> Option<(usize, String, usize)> {
        self.source
            .as_ref()?
            .process_names
            .as_ref()
            .map(super::payload::ProcessNames::observation)
    }

    pub(super) fn identity(&self) -> Option<RunIdentity> {
        self.source.as_ref().map(|source| source.identity)
    }

    pub(super) fn status(&self) -> Option<Status> {
        self.source.as_ref().map(|source| Status {
            identity: source.identity,
            completed: source.reader.completed(),
            losses: source.losses,
        })
    }

    /// Makes the next `follow` look at the runs registry, which it otherwise does once in
    /// `FOLLOW_STEPS` steps and then only where the ring published nothing since the last look.
    pub(super) fn look_at_registry_next(&mut self) {
        self.unlooked_steps = FOLLOW_STEPS;
        self.published = false;
    }

    /// Rechecks the source on show while keeping the current run's reader and rate predecessor.
    pub(super) fn resume(&mut self) -> Result<(), Failure> {
        self.finish_resume();
        self.look_at_registry_next();
        self.follow()
    }

    /// Reuses a checkpoint only when this generation still retains every unread publication.
    pub(super) fn covers(&mut self, checkpoint: &super::Newest) -> Result<bool, Failure> {
        self.registered = false;
        let Some(source) = &self.source else {
            return Ok(false);
        };
        if source.identity != checkpoint.run {
            return Ok(false);
        }
        let recording =
            read_identity(&self.root).map_err(|error| Failure::Recording(error.kind()))?;
        if recording != checkpoint.run.recording {
            return Err(Failure::ForeignRecording);
        }
        let registry = Registry::read_into(&self.runs, &mut self.registry)
            .map_err(|error| Failure::Registry(error.kind()))?;
        let Some(newest) = registry.runs().last() else {
            return Ok(false);
        };
        let newest = newest.map_err(|error| Failure::Registry(error.kind()))?;
        if newest.identity != source.identity {
            return Ok(false);
        }
        if newest.ring_name != source.reader.name() {
            return Ok(false);
        }
        if source.reader.identity() != Some(source.identity) {
            return Err(Failure::ChangedIdentity);
        }
        let latest = source
            .reader
            .publication_newest()
            .map_err(|error| Failure::Ring(error.kind()))?;
        if latest < checkpoint.publication {
            return Err(Failure::ChangedIdentity);
        }
        let first = latest
            .saturating_sub(source.reader.shape().slot_count)
            .saturating_add(1)
            .max(source.reader.publication_first());
        let cursor = source.native_pending.as_ref().map_or_else(
            || source.reader.next_publication(),
            |prepared| prepared.observation.stamp.publication,
        );
        if cursor
            != checkpoint
                .publication
                .checked_add(1)
                .ok_or(Failure::TickShape)?
        {
            return Ok(false);
        }
        if cursor < first {
            return Ok(false);
        }
        self.unlooked_steps = 1;
        self.followed = Ok(());
        self.registered = true;
        self.delta = Some(Delta::Covered);
        Ok(true)
    }

    pub(super) fn reload_required(&self) -> bool {
        self.delta == Some(Delta::Overrun)
    }

    pub(super) fn finish_resume(&mut self) {
        self.delta = None;
    }

    /// Rechecks the recording identity and follows the newest registered generation.
    fn follow_newest(&mut self) -> Result<(), Failure> {
        self.registered = false;
        let recording =
            read_identity(&self.root).map_err(|error| Failure::Recording(error.kind()))?;
        if let Some(source) = &self.source {
            if source.identity.recording != recording {
                return Err(Failure::ForeignRecording);
            }
        }

        if self.follow_newest_followed()? {
            self.registered = true;
            return Ok(());
        }
        if !self.caught_up()? {
            return Ok(());
        }

        let registry = Registry::read_into(&self.runs, &mut self.registry)
            .map_err(|error| Failure::Registry(error.kind()))?;
        let Some(newest) = registry.runs().last() else {
            return Ok(());
        };
        let newest = newest.map_err(|error| Failure::Registry(error.kind()))?;
        if newest.identity.recording != recording {
            return Err(Failure::ForeignRecording);
        }

        let reader = match RingReader::open_generation(newest.ring_name) {
            Ok(reader) => reader,
            Err(error) => {
                if error.kind() == ErrorKind::NotFound {
                    return Ok(());
                }
                return Err(Failure::Ring(error.kind()));
            }
        };
        // A ring from before rings carried their run's identity cannot be told from another
        // run's, so the store does not follow it.
        let Some(identity) = reader.identity() else {
            return Ok(());
        };
        if identity != newest.identity {
            return Err(Failure::ChangedIdentity);
        }
        if reader.mapped_size_bytes() > MAPPED_BYTES_MAX {
            return Err(Failure::MappingSize);
        }

        if let Some(source) = &mut self.source {
            if source.identity == identity {
                source.follow(reader)?;
                self.registered = true;
                return Ok(());
            }
        }

        let mut source = Source::open(reader, identity, &self.budget)?;
        source.accept(&mut self.terminal, &self.budget)?;
        self.source = Some(source);
        self.registered = true;
        Ok(())
    }

    /// Whether the registry's newest run is the run the store follows.
    fn follow_newest_followed(&mut self) -> Result<bool, Failure> {
        let Some(source) = &self.source else {
            return Ok(false);
        };
        let registry = Registry::read_into(&self.runs, &mut self.registry)
            .map_err(|error| Failure::Registry(error.kind()))?;
        let Some(newest) = registry.runs().last() else {
            return Ok(false);
        };

        let newest = newest.map_err(|error| Failure::Registry(error.kind()))?;
        if newest.identity != source.identity {
            return Ok(false);
        }
        Ok(newest.ring_name == source.reader.name())
    }

    /// Whether a wait on the ring ends at its next publication and at a consumer's wake: the
    /// store follows a ring it can wake and holds no second it could not take, where `wait`
    /// would sleep its whole bound.
    pub(super) fn wakes_on_publication(&self) -> bool {
        let Some(source) = &self.source else {
            return false;
        };
        if source.native_pending.is_some() {
            return false;
        }

        source.waker.is_some()
    }

    /// What ends a wait on the ring the store follows.
    pub(super) fn waker(&self) -> Option<Arc<RingWaker>> {
        self.source.as_ref()?.waker.clone()
    }

    /// Sleeps until the ring publishes past what the store read, for at most `timeout`. Where
    /// the store follows no ring yet, or holds a second it could not take, the ring would not
    /// wake it, so it sleeps all of `timeout`. A wait that fails sleeps at most `WAIT`, since
    /// nothing ends that sleep.
    pub(super) fn wait(&self, timeout: Duration) -> Result<(), Failure> {
        let Some(source) = &self.source else {
            thread::sleep(timeout);
            return Ok(());
        };
        if source.native_pending.is_some() {
            thread::sleep(timeout);
            return Ok(());
        }

        if let Err(error) = source.reader.wait(timeout) {
            thread::sleep(timeout.min(super::WAIT));
            return Err(Failure::Ring(error.kind()));
        }
        Ok(())
    }
}

/// What ends a wait on the reader's ring. A ring that can no longer be mapped has a writer gone,
/// so a request lasts at most the rest of that wait.
fn source_waker(reader: &RingReader) -> Option<Arc<RingWaker>> {
    match reader.waker() {
        Ok(waker) => Some(Arc::new(waker)),
        Err(error) => {
            eprintln!("flightdeck Store ring waker: {error}");
            None
        }
    }
}

impl Source {
    fn follow(&mut self, mut reader: RingReader) -> Result<(), Failure> {
        if reader.shape() != self.reader.shape() {
            return Err(Failure::TickShape);
        }

        let next = self.reader.next_publication();
        if reader.publication_first() < next {
            return Err(Failure::ChangedIdentity);
        }

        if next < reader.next_publication() {
            self.complete = false;
        }
        reader
            .seek_publication(next)
            .map_err(|error| Failure::Ring(error.kind()))?;
        assert!(self.native_pending.is_none());
        self.waker = source_waker(&reader);
        self.reader = reader;
        self.process_names = None;

        Ok(())
    }

    fn accept(
        &mut self,
        terminal: &mut Option<super::recording::Terminal>,
        budget: &Arc<super::ByteBudget>,
    ) -> Result<(), Failure> {
        let Some(incoming) = terminal.as_ref() else {
            return Ok(());
        };
        if incoming.run != self.identity {
            drop(terminal.take());
            return Ok(());
        }
        assert_eq!(incoming.machine.ticks.len(), 1);
        let publication = incoming.machine.ticks[0].publication;
        let next = publication.checked_add(1).ok_or(Failure::TickShape)?;
        let complete = next >= self.reader.next_publication();
        let machine = if incoming.machine_reservation.is_some() {
            None
        } else {
            Some(
                budget
                    .reserve(incoming.machine.heap_bytes())
                    .ok_or(Failure::Budget)?,
            )
        };
        let frame_reservation = if incoming
            .process
            .as_ref()
            .is_some_and(crate::recording::Before::is_admitted)
        {
            None
        } else {
            incoming
                .process
                .as_ref()
                .map(|before| budget.reserve(before.bytes()).ok_or(Failure::Budget))
                .transpose()?
        };
        self.reader
            .seek_publication(next)
            .map_err(|error| Failure::Ring(error.kind()))?;
        let mut terminal = terminal
            .take()
            .unwrap_or_else(|| unreachable!("admitted terminal"));
        self.complete = complete;
        self.follows_saved = true;
        self.previous = terminal.machine;
        self.terminal_workspace = terminal.machine_reservation.take().or(machine);
        self.shrink_terminal_workspace();
        if let Some(mut before) = terminal.process {
            let frame_reservation = before.take_reservation().or(frame_reservation);
            let (_endpoint, frame) = before.into_parts();
            match frame_reservation {
                Some(reservation) => {
                    self.native_frame = Some(OwnedFrame::from_reserved(frame, reservation));
                }
                None => self.previous_frame = Some(frame),
            }
        }

        Ok(())
    }

    /// The run's ring with room for its ticks, allocated once, as the run is followed.
    fn open(
        reader: RingReader,
        identity: RunIdentity,
        budget: &Arc<super::ByteBudget>,
    ) -> Result<Self, Failure> {
        let shape = reader.shape();
        let bytes =
            native_workspace::bytes(&shape).map_err(|_| Failure::TickShape)? + size_of::<Self>();
        let native_workspace = Some(budget.reserve(bytes).ok_or(Failure::Budget)?);
        let tick = persistence::tick_buffer(&shape).map_err(|_| Failure::TickShape)?;

        let processes = count(shape.process_capacity)?;
        let complete = reader.next_publication() == reader.publication_first();

        let current = minute_of(&shape)?;
        let previous = minute_of(&shape)?;
        let machine_workspace_bytes = current.heap_bytes() + previous.heap_bytes();
        Ok(Self {
            waker: source_waker(&reader),
            reader,
            identity,
            complete,
            tick,
            identities: Vec::with_capacity(processes),
            events: Vec::with_capacity(EVENTS_PER_TICK_MAX),
            event_identities: Vec::with_capacity(EVENTS_PER_TICK_MAX),
            current,
            previous,
            follows_saved: false,
            previous_frame: None,
            native_pending: None,
            process_names: None,
            native_frame: None,
            native_events_ready: false,
            native_workspace,
            terminal_workspace: None,
            machine_workspace_bytes,
            losses: persistence::Losses::default(),
        })
    }

    fn begin_native(&mut self, publication: u64) -> Result<(), PrepareError> {
        if self.tick.times.is_none() {
            self.losses.unknown = true;
        }
        self.current.clear();
        self.current.push_tick(publication, &self.tick);
        self.shrink_terminal_workspace();
        self.native_pending = Some(Prepared::new(&Publication {
            reader: &self.reader,
            tick: &self.tick,
            identities: &self.identities,
            publication,
        })?);
        self.native_events_ready = false;
        Ok(())
    }

    fn shrink_terminal_workspace(&mut self) {
        if let Some(reservation) = &mut self.terminal_workspace {
            let bytes = (self.current.heap_bytes() + self.previous.heap_bytes())
                .saturating_sub(self.machine_workspace_bytes);
            reservation.shrink_to(bytes);
        }
    }

    fn prepare_native_names(
        &mut self,
        budget: &Arc<super::ByteBudget>,
    ) -> Result<(), PrepareError> {
        if let Some(names) = &self.process_names {
            if !Arc::ptr_eq(names.budget(), budget) {
                return Err(PrepareError::Source(Error::Bound("name budget owner")));
            }

            return Ok(());
        }

        let dictionary = self
            .reader
            .dictionary_capacity()
            .map_or(0, |capacity| capacity.entries);
        let dictionary = usize::try_from(dictionary)
            .map_err(|_| PrepareError::Source(Error::Bound("native name count")))?;
        let inherited = self
            .native_frame
            .as_ref()
            .map_or(0, |frame| frame.get().program_count());
        let count = dictionary
            .checked_add(inherited)
            .ok_or(PrepareError::Source(Error::Bound("native name count")))?;
        self.process_names = Some(
            super::payload::ProcessNames::new(count, budget)
                .map_err(|_| PrepareError::Admission(super::native::Admission::NameIndex))?,
        );
        Ok(())
    }

    fn prepare_native(
        &mut self,
        budget: &Arc<super::ByteBudget>,
        operation: &Operation,
        previous_apps: Option<&super::AppsSecond>,
    ) -> Result<(), PrepareError> {
        if self.native_frame.is_none() {
            self.native_frame = OwnedFrame::adopt(&mut self.previous_frame, budget)?;
        }
        self.prepare_native_names(budget)?;
        if !self.native_events_ready {
            match self.capture_events().map_err(PrepareError::Source)? {
                EventCapture::Ready => {}
                EventCapture::TooMany => {
                    self.events.clear();
                    self.event_identities.clear();
                    self.native_pending
                        .as_mut()
                        .unwrap_or_else(|| unreachable!("candidate"))
                        .refuse_events();
                }
            }
            self.native_events_ready = true;
        }
        let prepared = self
            .native_pending
            .as_mut()
            .unwrap_or_else(|| unreachable!("native candidate"));
        if prepared.ready() {
            return operation.check().map_err(PrepareError::Source);
        }
        let numbered: Vec<_> = self
            .events
            .iter()
            .map(|(number, tick, event)| NumberedEvent {
                number: *number,
                tick: *tick,
                event,
            })
            .collect();
        prepared.resume(
            &Input {
                names: self
                    .process_names
                    .as_ref()
                    .unwrap_or_else(|| unreachable!("admitted native name namespace")),
                source: Publication {
                    reader: &self.reader,
                    tick: &self.tick,
                    identities: &self.identities,
                    publication: prepared.observation.stamp.publication,
                },
                events: PublicationEvents {
                    events: &numbered,
                    identities: &self.event_identities,
                },
                current: &self.current,
                previous: &self.previous,
                previous_frame: self.native_frame.as_ref().map(OwnedFrame::get),
                previous_apps,
            },
            budget,
            operation,
        )
    }

    /// Reads the ring's next tick, with its processes' identities where the ring holds them.
    fn read_tick(&mut self) -> std::io::Result<Found> {
        persistence::work::ingestion::record_publication(
            self.identity,
            self.reader.next_publication(),
            persistence::work::ingestion::Kind::RingReadAttempt,
        );
        let found = if self.reader.dictionary_capacity().is_some() {
            self.reader
                .read_identity_into(&mut self.tick, &mut self.identities)
        } else {
            self.identities.clear();
            self.reader.read_into(&mut self.tick)
        }?;
        if let Found::Publication { publication, .. } = found {
            persistence::work::ingestion::record_publication(
                self.identity,
                publication,
                persistence::work::ingestion::Kind::RingRead,
            );
        }
        if let Found::Missed { first, end } = found {
            self.losses.publications += end - first;
        }

        Ok(found)
    }

    fn capture_events(&mut self) -> persistence::Result<EventCapture> {
        self.events.clear();
        self.event_identities.clear();
        let mut losses = self.losses;
        if self.tick.events.is_empty() {
            return Ok(EventCapture::Ready);
        }

        self.reader.seek_event(self.tick.events.start)?;
        let identities = self.reader.dictionary_capacity().is_some();
        for _ in 0..=EVENTS_PER_TICK_MAX {
            if self.reader.next_event() >= self.tick.events.end {
                self.losses = losses;
                return Ok(EventCapture::Ready);
            }

            let mut identity = IdentityObservation::EMPTY;
            let found = if identities {
                self.reader.read_event_identity(&mut identity)?
            } else {
                self.reader.read_event()?
            };
            match found {
                FoundEvent::Nothing => {
                    losses.unknown = true;
                    self.losses = losses;
                    return Ok(EventCapture::Ready);
                }
                FoundEvent::Missed { first, end } => {
                    losses.events += end.min(self.tick.events.end) - first;
                }
                FoundEvent::Event {
                    number,
                    tick,
                    event,
                } => {
                    if self.events.len() == EVENTS_PER_TICK_MAX {
                        self.losses = losses;
                        return Ok(EventCapture::TooMany);
                    }
                    self.events.push((number, tick, event));
                    if identities {
                        self.event_identities.push(identity);
                    }
                }
            }
            if self.reader.next_event() >= self.tick.events.end {
                self.losses = losses;
                return Ok(EventCapture::Ready);
            }
        }

        Err(Error::Bound("store tick events"))
    }
}

/// A machine minute with room for one tick of a ring of `shape`, so taking a tick in
/// allocates nothing.
fn minute_of(shape: &Shape) -> Result<MachineMinute, Failure> {
    let states = count(shape.state_capacity)?;
    let core_states = count(shape.core_capacity)?
        .checked_mul(states)
        .ok_or(Failure::TickShape)?;

    Ok(MachineMinute {
        ticks: Vec::with_capacity(1),
        cpus: Vec::with_capacity(count(shape.cpu_capacity)?),
        memory: Vec::with_capacity(1),
        interfaces: Vec::with_capacity(count(shape.interface_capacity)?),
        gpu_states: Vec::with_capacity(states),
        core_states: Vec::with_capacity(core_states),
        fans: Vec::with_capacity(count(shape.fan_capacity)?),
    })
}

fn count(capacity: u64) -> Result<usize, Failure> {
    usize::try_from(capacity).map_err(|_| Failure::TickShape)
}
