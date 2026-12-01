//! Finite startup work owned by the existing Store thread. Native batches never escape a step.
use std::mem;
use std::path::Path;
use std::sync::Arc;

use model::programs::Programs;
use persistence::engine::{AdmissionRefusal, AdmittedTable};
use persistence::sealed_apps::PROGRAMS_CAPACITY;
use persistence::{Error, Manifest};

use super::{CheckedCatalog, Found, LoadWindow, MINUTES_MAX, Parts, RowsKept, catalog, payload};
use crate::byte_budget::{ByteBudget, ByteReservation};
use crate::cancellation::Operation;
use crate::live_app_response::{Observation, Sample};
use crate::live_apps::committed::Endpoint;
use crate::recording::{
    Before, InputCapture, MachineMinute, MinuteTick, MinuteTicks, Refused, ScopedSealedMinute,
    SealedSource, read_machine_and_endpoints,
};
use crate::store::apps::TickApps;
use crate::store::{AppsSecond, Held, Missing};

#[cfg(test)]
#[path = "recording_startup_tests.rs"]
mod tests;

/// The loaders that decode the App parts of the launch's minutes at once, while the store's thread
/// reads the processes of the newest minute. One more brings the first View sooner, while cores
/// are free, and takes the footprint higher while they run, which the read benchmark's
/// `launching_costs` measures. A third took the footprint past that of a launch that reads every
/// minute's processes before its first View.
pub(in crate::store) const PARTS_LOADERS_MAX: usize = 2;

pub(in crate::store) struct Startup {
    minutes: Vec<MinuteWork>,
    phase: Phase,
    selected: Option<usize>,
    cursor: payload::Cursor,
    history_index: usize,
    /// The minute the history reads before the others it has left, since a query waits for its
    /// processes.
    ahead: Option<usize>,
    /// The persister's App rule, which derives each minute the fill reads, from the first minute
    /// of the fill to its last.
    rule: Option<Box<Rule>>,
    checked: Option<CheckedCatalog>,
    control: Option<ByteReservation>,
    /// How the launch reads each file of a minute it opens through the minute's witness: each
    /// minute of the history, the minute before the boundary and each minute the check before
    /// the launch completes. The first open of a minute, which finds its witness in `machine` or
    /// `predecessor`, reads its files directly.
    capture: &'static InputCapture<'static>,
}

struct MinuteWork {
    found: Found,
    witness: Option<Witness>,
    next_endpoint: usize,
    boundary_path: Option<ByteReservation>,
}

struct Witness {
    manifest: Manifest,
    endpoints: Vec<Endpoint>,
    reservation: ByteReservation,
}

/// The App rule the persister seals App parts with, and the ticks it reads.
struct Rule {
    ticks: MinuteTicks,
    programs: Programs,
    apps: model::apps::Apps,
    /// The minute whose last tick `ticks` holds as the one before the next, with that tick's
    /// endpoint, or `None` where they hold no tick.
    after: Option<(usize, Endpoint)>,
    /// What the buffers above take of the store's budget: all they took at startup, since the
    /// fill may fill them to their capacity and they never grow past it.
    reservation: ByteReservation,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Discover,
    Machine,
    Parts,
    Terminal,
    Barrier,
    Selected,
    History,
    Complete,
}

pub(in crate::store) struct Input<'a> {
    pub root: &'a Path,
    pub budget: &'a Arc<ByteBudget>,
    pub operation: &'a Operation,
}

pub(in crate::store) enum Advance {
    Progress,
    Blocked,
    Primary,
    Complete,
}

#[derive(Debug)]
pub(in crate::store) enum Failure {
    Blocked,
    /// The budget cannot hold the App rule's buffers, so the fill reads no more processes.
    RuleRefused,
    Read(Refused),
    Catalog(crate::store::Failure),
}

impl From<Refused> for Failure {
    fn from(error: Refused) -> Self {
        if matches!(error, Refused::Input(AdmissionRefusal::Budget)) {
            Self::Blocked
        } else {
            Self::Read(error)
        }
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Read(Refused::Decode(error))
    }
}

impl Startup {
    /// Derives with the rule the Apps of each second of the minute at `index` that the live span
    /// holds and the launch has not installed, and installs them, and says whether it did. Where
    /// the minute's first second needs the tick before it and the rule holds none, it reads the
    /// minute before instead, so a step reads at most one minute.
    fn process(
        &mut self,
        input: &Input<'_>,
        held: &mut Held,
        index: usize,
    ) -> Result<bool, Failure> {
        let witness = self.minutes[index]
            .witness
            .as_ref()
            .unwrap_or_else(|| unreachable!("machine witness"));
        if self.minutes[index].next_endpoint == witness.endpoints.len() {
            // The launch derived every second of the minute already, though the history still
            // checks it is the minute the launch read.
            let minute = &self.minutes[index];
            witness
                .open(input, &minute.found, self.capture)?
                .revalidate_full()?;
            input.operation.check()?;
            return Ok(true);
        }

        let boundary = self.process_boundary(input, held, index)?;
        if self.rule.is_none() {
            self.rule = Some(Rule::new(input.budget)?);
        }
        let Some(rule) = &mut self.rule else {
            unreachable!("the rule was just made");
        };
        let read = match boundary {
            Some(boundary) if rule.follows(boundary) => process_derive(
                rule,
                &mut self.minutes[index],
                index,
                input,
                self.capture,
                held,
            )
            .map(|()| true),
            Some(boundary) => {
                rule.forget();
                process_seed(rule, &self.minutes[boundary], boundary, input, self.capture)
                    .map(|()| false)
            }
            None => {
                rule.forget();
                process_derive(
                    rule,
                    &mut self.minutes[index],
                    index,
                    input,
                    self.capture,
                    held,
                )
                .map(|()| true)
            }
        };
        if read.is_err() {
            rule.forget();
        }
        read
    }

    /// The minute whose last tick gives the first second of the minute at `index` its rates,
    /// which the launch adds to its minutes where it has not found it, or `None` where that
    /// second is not one the fill derives or no minute comes before it.
    fn process_boundary(
        &mut self,
        input: &Input<'_>,
        held: &Held,
        index: usize,
    ) -> Result<Option<usize>, Failure> {
        let minute = &self.minutes[index];
        let first_is_recent = minute
            .witness
            .as_ref()
            .and_then(|witness| witness.endpoints.first())
            .is_some_and(|endpoint| recent_index(held, &endpoint.observation()).is_some());
        if !first_is_recent {
            return Ok(None);
        }
        let Some(key) = &minute.found.previous_source else {
            return Ok(None);
        };

        if let Some(existing) = self
            .minutes
            .iter()
            .position(|minute| minute.found.marker == key.marker)
        {
            self.admit_witness(input, existing)?;
            return Ok(Some(existing));
        }
        if self.minutes.len() == MINUTES_MAX {
            return Err(Error::Bound("startup boundary minutes").into());
        }

        let boundary_path = input
            .budget
            .reserve(key.marker.capacity())
            .ok_or(Failure::Blocked)?;
        let found = Found {
            run: key.run,
            marker: key.marker.clone(),
            publication_end: key.publication_end,
            wall_ns_max: None,
            previous_source: None,
        };
        assert!(found.marker.capacity() <= boundary_path.bytes());
        self.minutes.push(MinuteWork {
            found,
            witness: None,
            next_endpoint: 0,
            boundary_path: Some(boundary_path),
        });
        let boundary = self.minutes.len() - 1;
        self.admit_witness(input, boundary)?;
        Ok(Some(boundary))
    }

    /// Opens the minute at `index` and keeps its witness, unless the launch already holds it.
    fn admit_witness(&mut self, input: &Input<'_>, index: usize) -> Result<(), Failure> {
        let minute = &mut self.minutes[index];
        if minute.witness.is_some() {
            return Ok(());
        }

        let sealed = payload::open_minute(
            input.root,
            &minute.found,
            input.budget,
            input.operation,
            &AdmittedTable::from_file_budgeted,
        )?;
        let endpoints = sealed.endpoints()?;
        sealed.revalidate_full()?;

        minute.witness = Some(Witness::admit(
            sealed.into_manifest(),
            endpoints,
            input.budget,
        )?);
        Ok(())
    }

    pub(in crate::store) fn new() -> Self {
        Self {
            minutes: Vec::new(),
            phase: Phase::Discover,
            selected: None,
            cursor: payload::Cursor::new(0),
            history_index: 0,
            ahead: None,
            rule: None,
            checked: None,
            control: None,
            capture: &AdmittedTable::from_file_budgeted,
        }
    }

    /// Whether the launch has taken nothing in, as `new` leaves it: it has found no minute,
    /// checked no catalog and left the discovery of its first step.
    pub(in crate::store) fn took_nothing_in(&self) -> bool {
        self.phase == Phase::Discover
            && self.minutes.is_empty()
            && self.checked.is_none()
            && self.control.is_none()
    }

    pub(in crate::store) fn advance(
        &mut self,
        input: &Input<'_>,
        held: &mut Held,
        ring: &mut crate::store::Ring,
    ) -> Result<Advance, Failure> {
        input.operation.check()?;
        held.release_views();
        let result = match self.phase {
            Phase::Discover => self.discover(input),
            Phase::Machine => self.machine(input, held),
            Phase::Parts => self.parts(input, held),
            Phase::Terminal => self.terminal(input, ring),
            Phase::Barrier => return Ok(Advance::Primary),
            Phase::Selected => self.selected(input, held),
            Phase::History => self.history(input, held),
            Phase::Complete => return Ok(Advance::Complete),
        };
        match result {
            Ok(()) => Ok(Advance::Progress),
            Err(Failure::Blocked) => Ok(Advance::Blocked),
            Err(Failure::RuleRefused) => {
                self.advance_refuse(input, held)?;
                Ok(Advance::Progress)
            }
            Err(error) => Err(error),
        }
    }

    /// Ends the fill where the budget cannot hold the App rule, and says of each second whose
    /// processes the fill has not read that the budget refused them. A fill that waited for room
    /// would leave every question for such a second waiting with it.
    fn advance_refuse(&mut self, input: &Input<'_>, held: &mut Held) -> Result<(), Failure> {
        for recent in 0..held.apps.span().len() {
            let second = held.apps.span().second(recent);
            let unread = second.missing() == Some(&Missing::Unread)
                || matches!(second.processes(), Err(Missing::Unread));
            if unread {
                let refused = held
                    .apps
                    .stored(recent)
                    .unwrap_or_else(|| unreachable!("a second of the span"))
                    .refused_copy(input.budget);
                install(recent, refused, held);
            }
        }

        self.history_end(input, held)
    }

    fn discover(&mut self, input: &Input<'_>) -> Result<(), Failure> {
        let initial = input
            .budget
            .reserve(size_of::<Self>())
            .ok_or(Failure::Blocked)?;
        let mut found = Vec::with_capacity(MINUTES_MAX);
        let checked = match catalog::find(
            input.root,
            &mut found,
            &LoadWindow::all(None),
            input.operation,
        ) {
            Ok(checked) => checked,
            Err(failure) => {
                // A canceled listing reports its cancellation rather than the catalog.
                input.operation.check()?;
                return Err(Failure::Catalog(failure));
            }
        };
        found.reverse();
        let path_bytes: usize = found
            .iter()
            .map(|found| {
                found.marker.capacity()
                    + found
                        .previous_source
                        .as_ref()
                        .map_or(0, |key| key.marker.capacity())
            })
            .sum();
        let control = input
            .budget
            .reserve(size_of::<Self>() + MINUTES_MAX * size_of::<MinuteWork>() + path_bytes)
            .ok_or(Failure::Blocked)?;
        self.minutes = Vec::with_capacity(MINUTES_MAX);
        self.minutes
            .extend(found.into_iter().map(|found| MinuteWork {
                found,
                witness: None,
                next_endpoint: 0,
                boundary_path: None,
            }));
        self.cursor = payload::Cursor::new(self.minutes.len());
        self.checked = Some(checked);
        self.control = Some(control);
        drop(initial);
        self.phase = Phase::Machine;
        Ok(())
    }

    fn machine(&mut self, input: &Input<'_>, held: &mut Held) -> Result<(), Failure> {
        assert!(held.startup == crate::store::StartupState::Loading);
        if self.cursor.is_complete() {
            if let Some(checked) = &mut self.checked {
                if checked.decoded_is_whole
                    && self.cursor.decoder.decoded_catalog.windows == checked.windows
                {
                    checked.first_known_second =
                        self.cursor.decoder.decoded_catalog.first_known_second;
                    checked.last_known_second =
                        self.cursor.decoder.decoded_catalog.last_known_second;
                    checked.unknown_clock_ticks =
                        Some(self.cursor.decoder.decoded_catalog.unknown_clock_ticks);
                }
            }
            self.phase = Phase::Parts;
            return Ok(());
        }

        let minute = &mut self.minutes[self.cursor.next_minute_index];
        let sealed = payload::open_minute(
            input.root,
            &minute.found,
            input.budget,
            input.operation,
            &AdmittedTable::from_file_budgeted,
        )?;
        let mut machine = MachineMinute::default();
        let endpoints = read_machine_and_endpoints(&sealed, &mut machine)?;
        let machine_reservation = input
            .budget
            .reserve(machine.heap_bytes())
            .ok_or(Failure::Blocked)?;
        let mut seconds = Vec::with_capacity(crate::live_apps::committed::ENDPOINTS_MAX);
        let decoded = self
            .cursor
            .decoder
            .project_machine(&minute.found, &machine, input.budget, |second| {
                seconds.push(second);
            })
            .map_err(machine_failure)?;
        sealed.revalidate_full()?;
        input.operation.check()?;
        let witness = Witness::admit(sealed.into_manifest(), endpoints, input.budget)?;
        for second in &seconds {
            input.operation.check()?;
            let mut apps = AppsSecond {
                observation: Some(crate::store::take_observation(&minute.found.run, second)),
                ..AppsSecond::default()
            };
            apps.metadata.origin = crate::store::native::Origin::Saved(witness.manifest.losses);
            // Unread sampling cannot refuse, and the pools write a new buffer where a View still
            // holds every one, as one handed over before a restart does.
            assert!(held.take(&minute.found.run, second, TickApps::Awaiting(&mut apps)));
        }
        if !seconds.is_empty() {
            self.selected = Some(self.cursor.next_minute_index);
        }
        self.cursor.decoder.accept_machine(
            minute.found.run,
            &machine,
            &decoded,
            Some(machine_reservation),
        );
        minute.witness = Some(witness);
        self.cursor.accept_minute();
        Ok(())
    }

    fn predecessor(&mut self, input: &Input<'_>, index: usize) -> Result<Option<Before>, Failure> {
        let _purpose = persistence::work::ingestion::purpose(
            persistence::work::ingestion::Purpose::Predecessor,
        );
        self.admit_witness(input, index)?;
        let minute = &self.minutes[index];
        let witness = minute
            .witness
            .as_ref()
            .unwrap_or_else(|| unreachable!("boundary witness"));
        let sealed = witness.open(input, &minute.found, self.capture)?;
        let batch = crate::recording::processes::read_processes_batch_with_endpoints(
            &sealed,
            witness.endpoints.clone(),
        )?;
        self.cursor.decoder.predecessor = None;
        let mut next = 0;
        self.cursor.decoder.replay(
            &batch,
            &mut payload::replay::Input {
                next: &mut next,
                operation: input.operation,
                budget: Some(input.budget),
            },
            &mut payload::replay::Predecessor,
        )?;
        sealed.revalidate_full()?;
        Ok(self.cursor.decoder.predecessor.take())
    }

    /// Reads the App parts of every minute on loaders of their own while this thread reads the
    /// processes of the newest minute, which rate the ring's first tick. Puts the App rows of each
    /// second of the live span in place, adds each second's Apps to its stretch and ranks each
    /// second older than the span, so the first View holds them and the fill adds none. A
    /// budget that refuses a second's rows leaves all of it to the next step.
    fn parts(&mut self, input: &Input<'_>, held: &mut Held) -> Result<(), Failure> {
        let found: Vec<Found> = self
            .minutes
            .iter()
            .map(|minute| minute.found.clone())
            .collect();
        let rows_kept = match held.span.held().next() {
            Some(first) => RowsKept::Since {
                wall_ns: first.wall_ns,
                budget: input.budget,
            },
            None => RowsKept::Never,
        };
        let parts = Parts {
            root: input.root,
            found: &found,
            loaders_max: PARTS_LOADERS_MAX,
            rows_kept,
        };
        let terminal_index = self.cursor.next_minute_index.checked_sub(1);
        let (loaded, predecessor) = super::load_parts(&parts, || match terminal_index {
            Some(index) => self.predecessor(input, index),
            None => Ok(None),
        });
        let predecessor = predecessor?;
        if loaded.rows_refused() {
            return Err(Failure::Blocked);
        }
        input.operation.check()?;

        held.apps.launch_wait();
        let mut walk = crate::store::PartsWalk::default();
        let left_out = loaded.take(|run, tick, apps| {
            crate::store::parts_take(held, &mut walk, run, tick, &apps);
        });
        crate::store::parts_left_out(held, left_out);
        self.cursor.decoder.predecessor = predecessor;
        self.phase = Phase::Terminal;
        Ok(())
    }

    fn selected(&mut self, input: &Input<'_>, held: &mut Held) -> Result<(), Failure> {
        let _purpose =
            persistence::work::ingestion::purpose(persistence::work::ingestion::Purpose::Selection);
        if let Some(index) = self.selected {
            if !self.process(input, held, index)? {
                return Ok(());
            }
        }
        self.history_index = self.history_first(held);
        self.phase = Phase::History;
        Ok(())
    }

    /// Hands the ring the last tick of the newest minute, rated by the processes `parts` read.
    fn terminal(
        &mut self,
        input: &Input<'_>,
        ring: &mut crate::store::Ring,
    ) -> Result<(), Failure> {
        self.revalidate(input)?;
        input.operation.check()?;
        let terminal = self.cursor.decoder.terminal();
        ring.accept(terminal);
        self.phase = Phase::Barrier;
        Ok(())
    }

    /// Whether the launch reads the App parts of its minutes at its next step, as a test that
    /// changes a minute between the machine readings and the App parts waits for.
    #[cfg(test)]
    pub(in crate::store) fn reads_parts_next(&self) -> bool {
        self.phase == Phase::Parts
    }

    /// Whether the launch has read the processes of the selected minute, as a test that queries
    /// the selected second's processes past Primary waits for.
    #[cfg(test)]
    pub(in crate::store) fn selected_loaded(&self) -> bool {
        matches!(self.phase, Phase::History | Phase::Complete)
    }

    pub(in crate::store) fn primary(&mut self, held: &mut Held) -> Result<(), Failure> {
        assert!(self.phase == Phase::Barrier);
        crate::store::coverage::accept_catalog(held, self.checked)?;
        // Here, once every phase that may leave a minute out has run.
        held.resumes_from_newest = crate::store::resumes_from_newest_leaving_out(held.left_out);
        held.startup = crate::store::StartupState::Primary;
        self.phase = Phase::Selected;
        Ok(())
    }

    /// Has the history read the minute holding `awaited` before the others it has left, where
    /// the launch has not read that second's processes yet.
    pub(in crate::store) fn read_ahead(&mut self, awaited: &Observation) {
        self.ahead = self.minutes.iter().position(|minute| {
            let Some(witness) = &minute.witness else {
                return false;
            };

            witness.endpoints[minute.next_endpoint..]
                .iter()
                .any(|endpoint| endpoint.observation() == *awaited)
        });
    }

    fn history(&mut self, input: &Input<'_>, held: &mut Held) -> Result<(), Failure> {
        if let Some(index) = self.ahead {
            if self.process(input, held, index)? {
                self.ahead = None;
            }
            return Ok(());
        }

        // The minutes go oldest first, so each follows the one before, whose last tick the rule
        // still holds to rate the minute's first second, and no seed minute is read, as one would
        // be for every minute read newest first.
        let end = self.selected.unwrap_or(0);
        if self.history_index < end {
            if self.process(input, held, self.history_index)? {
                self.history_index += 1;
            }
            return Ok(());
        }

        self.history_end(input, held)
    }

    /// Completes the launch, whose fill reads no more processes.
    fn history_end(&mut self, input: &Input<'_>, held: &mut Held) -> Result<(), Failure> {
        self.revalidate(input)?;
        input.operation.check()?;
        held.startup = crate::store::StartupState::Complete;
        // A second whose Apps the load left out waits for none now, so its block packs.
        held.apps.end_awaiting();
        self.cursor.decoder.predecessor = None;
        self.rule = None;
        self.phase = Phase::Complete;
        Ok(())
    }

    /// The oldest minute before the selected one that holds a second of the live span, where the
    /// history starts. The launch ranked the seconds of the minutes before it from the Apps those
    /// minutes sealed, so it reads none of their processes.
    fn history_first(&self, held: &Held) -> usize {
        let end = self.selected.unwrap_or(0);
        let first = self.minutes[..end].iter().position(|minute| {
            minute.witness.as_ref().is_some_and(|witness| {
                witness
                    .endpoints
                    .iter()
                    .any(|endpoint| recent_index(held, &endpoint.observation()).is_some())
            })
        });
        first.unwrap_or(end)
    }

    pub(in crate::store) fn revalidate(&self, input: &Input<'_>) -> Result<(), Failure> {
        if let Some(checked) = &self.checked {
            catalog::revalidate(input.root, checked).map_err(Failure::Catalog)?;
        }
        for minute in &self.minutes {
            if let Some(reservation) = &minute.boundary_path {
                assert!(minute.found.marker.capacity() <= reservation.bytes());
            }
            if let Some(witness) = &minute.witness {
                witness.revalidate(input, &minute.found, self.capture)?;
            }
        }
        input.operation.check()?;
        Ok(())
    }
}

impl Witness {
    fn admit(
        manifest: Manifest,
        endpoints: Vec<Endpoint>,
        budget: &Arc<ByteBudget>,
    ) -> Result<Self, Failure> {
        let bytes = size_of::<Self>()
            + manifest.data_directory.capacity()
            + manifest.tables.capacity() * size_of::<persistence::TableManifest>()
            + endpoints.capacity() * size_of::<Endpoint>();
        let reservation = budget.reserve(bytes).ok_or(Failure::Blocked)?;
        Ok(Self {
            manifest,
            endpoints,
            reservation,
        })
    }

    fn open<'a>(
        &self,
        input: &'a Input<'a>,
        found: &Found,
        capture: &'a InputCapture<'a>,
    ) -> Result<ScopedSealedMinute<'a>, Failure> {
        Ok(ScopedSealedMinute::open_processes_using(
            &SealedSource {
                root: input.root,
                marker: &found.marker,
            },
            &self.manifest,
            input.budget,
            input.operation,
            capture,
        )?)
    }

    fn revalidate(
        &self,
        input: &Input<'_>,
        found: &Found,
        capture: &InputCapture<'_>,
    ) -> Result<(), Failure> {
        assert!(self.reservation.bytes() >= self.endpoints.capacity() * size_of::<Endpoint>());
        let sealed = self.open(input, found, capture)?;
        sealed.revalidate_full()?;
        Ok(())
    }
}

fn machine_failure(error: crate::store::MachineCaptureError) -> Failure {
    match error {
        crate::store::MachineCaptureError::Admission(_) => Failure::Blocked,
        crate::store::MachineCaptureError::Projection(error) => error.into(),
    }
}

impl Rule {
    /// The rule, with what its buffers take reserved in `budget`, or `RuleRefused` where they
    /// do not fit. They are charged once they exist, as a minute's machine readings are, since only
    /// they say what they took.
    fn new(budget: &Arc<ByteBudget>) -> Result<Box<Self>, Failure> {
        let programs = Programs::new(PROGRAMS_CAPACITY);
        let processes = model::u32_from_length(
            crate::apps::PROCESS_INTERVALS_MAX + collector::tracker::EVENTS_PER_TICK_MAX,
        );
        let ticks = MinuteTicks::default();
        let apps = model::apps::Apps::new(processes, &programs);
        let bytes = ticks.heap_bytes() + programs.heap_bytes() + apps.heap_bytes();
        let reservation = budget.reserve(bytes).ok_or(Failure::RuleRefused)?;

        Ok(Box::new(Self {
            ticks,
            programs,
            apps,
            after: None,
            reservation,
        }))
    }

    /// What the rule's buffers took, which `reservation` holds.
    fn heap_bytes(&self) -> usize {
        self.ticks.heap_bytes() + self.programs.heap_bytes() + self.apps.heap_bytes()
    }

    /// Whether the ticks hold the last tick of the minute at `index`.
    fn follows(&self, index: usize) -> bool {
        self.after.is_some_and(|(after, _)| after == index)
    }

    /// Forgets every tick and program the rule read, so the next minute it reads starts again,
    /// also after a read that failed partway, which leaves no tick to follow but may have
    /// indexed some of its minute's programs.
    fn forget(&mut self) {
        self.ticks.clear();
        self.programs.clear();
        self.after = None;
        assert_eq!(self.heap_bytes(), self.reservation.bytes());
    }
}

/// Reads the ticks of `minute`, the one at `index`, so the rule holds its last tick.
fn process_seed(
    rule: &mut Rule,
    minute: &MinuteWork,
    index: usize,
    input: &Input<'_>,
    capture: &InputCapture<'_>,
) -> Result<(), Failure> {
    let _purpose =
        persistence::work::ingestion::purpose(persistence::work::ingestion::Purpose::Predecessor);
    let witness = minute
        .witness
        .as_ref()
        .unwrap_or_else(|| unreachable!("boundary witness"));
    let sealed = witness.open(input, &minute.found, capture)?;
    let endpoints = witness.endpoints.clone();

    let mut last = None;
    rule.ticks
        .read_with_endpoints(&sealed, endpoints, &mut rule.programs, |tick| {
            last = Some(*tick.endpoint);
            Ok::<(), Failure>(())
        })?;
    sealed.revalidate_full()?;
    input.operation.check()?;

    rule.after = last.map(|last| (index, last));
    Ok(())
}

/// Derives the Apps of each second of `minute`, the one at `index`, from its endpoint
/// `next_endpoint` on, and installs those of the seconds the live span holds.
fn process_derive(
    rule: &mut Rule,
    minute: &mut MinuteWork,
    index: usize,
    input: &Input<'_>,
    capture: &InputCapture<'_>,
    held: &mut Held,
) -> Result<(), Failure> {
    let witness = minute
        .witness
        .as_ref()
        .unwrap_or_else(|| unreachable!("machine witness"));
    let sealed = witness.open(input, &minute.found, capture)?;
    let endpoints = witness.endpoints.clone();
    held.apps.launch_wait();

    let Rule {
        ticks,
        programs,
        apps,
        after,
        reservation: _,
    } = rule;
    let mut previous = after.take().map(|(_, endpoint)| endpoint);
    let mut names = None;
    let mut position = 0;
    let next_endpoint = &mut minute.next_endpoint;
    ticks.read_with_endpoints(&sealed, endpoints, programs, |tick| {
        let endpoint = *tick.endpoint;
        let before = previous.replace(endpoint);
        if position == *next_endpoint {
            if let Some(recent) = recent_index(held, &endpoint.observation()) {
                let apps =
                    process_derive_apps(apps, tick, before, recent, input, held, &mut names)?;
                input.operation.check()?;
                install(recent, apps, held);
            }
            assert!(*next_endpoint < crate::live_apps::committed::ENDPOINTS_MAX);
            *next_endpoint += 1;
        }
        position += 1;
        Ok::<(), Failure>(())
    })?;
    sealed.revalidate_full()?;
    input.operation.check()?;

    *after = previous.map(|last| (index, last));
    Ok(())
}

/// The Apps the rule derives of `tick`, for the second at `recent` of the live span, whose rows
/// share what the second before it holds. `before` is the endpoint of the tick before it.
fn process_derive_apps(
    apps: &mut model::apps::Apps,
    tick: &MinuteTick<'_>,
    before: Option<Endpoint>,
    recent: usize,
    input: &Input<'_>,
    held: &Held,
    names: &mut Option<crate::store::payload::ProcessNames>,
) -> Result<AppsSecond, Failure> {
    persistence::work::ingestion::record_publication(
        tick.endpoint.identity,
        tick.endpoint.stamp.publication,
        persistence::work::ingestion::Kind::AppDerivation,
    );
    apps.derive(tick.programs, &tick.previous, &tick.selected);

    let observation = tick.endpoint.observation();
    let previous_stamp = before
        .filter(|before| observation.can_use_predecessor(&before.observation()))
        .map(|before| before.stamp);
    let aggregate = crate::apps::Aggregate::of_rule(apps, tick.programs);
    let mut sample = None;
    let captured = Sample::from_rule(
        &observation,
        previous_stamp,
        &aggregate,
        (tick.endpoint.usage_refused, tick.endpoint.usage_gone),
        &mut sample,
    )
    .map(|()| {
        sample
            .as_deref()
            .unwrap_or_else(|| unreachable!("a captured sample"))
    });

    let previous = recent
        .checked_sub(1)
        .and_then(|index| held.apps.stored(index));
    // Each name of the minute's seconds is a program its rows or the tick before it name.
    let names_capacity = tick.minute_rows + tick.previous.processes.pid.len();
    let mut second = AppsSecond::default();
    payload::load_minute_rows(&captured, previous, input.budget, &mut second);
    payload::load_minute_payload(
        &captured,
        previous,
        input.budget,
        names_capacity,
        names,
        &mut second,
    );
    if second.missing == Some(Missing::Budget) {
        return Err(Failure::Blocked);
    }
    if matches!(second.processes, Err(Missing::Budget)) {
        return Err(Failure::Blocked);
    }

    second.observation = Some(observation);
    Ok(second)
}

/// Where the second `observation` names stands among the seconds of the live span, or `None` for
/// a second older than the span, which the launch ranked from its minute's App parts.
fn recent_index(held: &Held, observation: &Observation) -> Option<usize> {
    held.apps
        .span()
        .seconds()
        .position(|apps| apps.observation() == Some(*observation))
}

/// Installs `apps` at the second at `recent` of the live span, in a new block that takes a
/// buffer's slot where every buffer is held.
fn install(recent: usize, mut apps: AppsSecond, held: &mut Held) {
    held.release_views();
    apps.take_place_of(held.apps.span().second(recent));
    held.apps
        .replace(recent, |second| mem::swap(second, &mut apps));
    // The first View went out before the fill, so the next View hands over this second.
    held.unpublished = true;
}
