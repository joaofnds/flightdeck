//! Exact process observations, independent of the wall-second summaries the charts rank.
use std::ops::Range;
use std::path::Path;

use model::programs::AppKey;

use super::{Place, ReadingName};
use crate::apps::{KeyKind, program_of};
use crate::bounds::{EVENTS_MAX, NAME_BYTES_MAX, PROCESS_ROWS_MAX};
use crate::convert::{f64_from_u64, u32_from_usize, usize_from_u32};
use crate::exit::ExitEvidence;
use crate::open_file::DecodedFile;
use crate::retention::stamp_of;
use crate::second::{
    Absence, Attribution, NetworkBytes, PROCESS_READINGS, ProcessIdentity, SYSTEM_NS, Tick,
    USER_NS, Usage,
};
use crate::{ReadError, Refusal};

pub mod flow;
mod lifetime;
mod memory;
mod parts;
pub mod search;
use lifetime::Focus;
pub use lifetime::{Counter, LifetimeCPU};
pub use memory::{INCIDENT_BYTES_MAX, OPEN_CACHE_BYTES_MAX};
#[cfg(test)]
mod tests;
#[cfg(test)]
mod watched_tests;

#[cfg(feature = "fixtures")]
pub use parts::visit_trial;
use parts::{Decoder, Parts};

/// One selection and its generation. The continuation owns the decoder, so a busy tick
/// can span pages without decoding the part again or pinning any other part.
pub struct Incident<'a> {
    path: &'a Path,
    selection: Selection<'a>,
    parts: Parts,
    reader: Decoder,
    file: DecodedFile,
    position: Position,
    sampled: SampledCPU,
    first_stamp: Option<u64>,
    focus: Option<Focus>,
    previous: Previous,
}

pub struct Selection<'a> {
    pub kind: KeyKind,
    pub app: &'a [u8],
    pub executable: &'a [u8],
    /// Half-open wall seconds, up to one hour. A hold further restricts the interval.
    pub seconds: Range<u64>,
    pub held: Option<ReadingName>,
}

pub struct Page<'a> {
    pub rows: Vec<Observation>,
    /// Provisional until the last page rechecks the entire recording generation.
    pub sampled: SampledCPU,
    /// The oldest second read so far, on the recording's clock, none before the first. The rows
    /// stand until the recording deletes it.
    pub first_stamp: Option<u64>,
    /// Available on the last page of a process query with matching observations.
    pub lifetime: Option<LifetimeCPU>,
    /// Even an empty page may lead to another part.
    pub continuation: Option<Incident<'a>>,
}

pub const PAGE_ROWS_MAX: usize = 256;

/// Only disposable recordings may use the full trial journal. Settings
/// needs its normal recording name so the permission checks still apply.
#[cfg(feature = "fixtures")]
#[must_use]
pub fn history_trial(path: &Path) -> bool {
    path.ends_with("history-trial/recording")
}

/// Sample parts and event pages share one incident search budget.
#[cfg(feature = "fixtures")]
pub const TRIAL_PARTS_MAX: usize = parts::PARTS_MAX;

/// The isolated replay drains this many events at a time, independently of ticks.
#[cfg(feature = "fixtures")]
pub const TRIAL_PAGE_EVENTS: usize = crate::bounds::EVENT_PAGE_EVENTS;

#[derive(Debug, PartialEq, Eq)]
pub struct Observation {
    pub place: Place,
    pub identity: ProcessIdentity,
    pub continuous_ns: u64,
    pub awake_ns: u64,
    pub elapsed_ns: Option<u64>,
    /// Bytes for this sample's interval. Exits and unmeasured samples have none.
    pub network: Option<NetworkBytes>,
    pub record: Record,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Record {
    Sample {
        usage: Usage<PROCESS_READINGS>,
        /// A difference needs a valid baseline on the preceding tick.
        /// Keep the recorded value but exclude that change from calculations.
        invalid_cpu: [bool; 2],
        attribution: Attribution,
    },
    Exit {
        number: u64,
        noticed: u8,
        evidence: Option<ExitEvidence>,
    },
}

#[derive(Default)]
struct Position {
    part: usize,
    tick: usize,
    row: usize,
    duration_counted: bool,
}

/// Changes attributable to the selected program. Count elapsed time once per measured
/// tick, however many members reported it. Lifetime counters never enter this rate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SampledCPU {
    pub measured: u64,
    pub unavailable: u64,
    pub change_ns: u64,
    /// What the kernel spent of `change_ns`.
    pub kernel_ns: u64,
    pub elapsed_ns: u64,
}

impl SampledCPU {
    #[must_use]
    pub fn percent_one_core(&self) -> Option<f64> {
        (self.elapsed_ns > 0)
            .then(|| f64_from_u64(self.change_ns) * 100.0 / f64_from_u64(self.elapsed_ns))
    }

    fn add(&mut self, row: &Observation, duration_counted: &mut bool) -> Result<(), Refusal> {
        let Record::Sample {
            usage,
            attribution,
            invalid_cpu,
        } = &row.record
        else {
            return Ok(());
        };

        let Some(elapsed) = row.elapsed_ns.filter(|&elapsed| {
            elapsed > 0
                && *attribution == Attribution::App
                && *invalid_cpu == [false; 2]
                && usage.has(USER_NS)
                && usage.has(SYSTEM_NS)
        }) else {
            self.unavailable = self.unavailable.strict_add(1);
            return Ok(());
        };

        for field in [USER_NS, SYSTEM_NS] {
            let change = u64::try_from(usage.values[field]).map_err(|_| Refusal)?;
            self.change_ns = self.change_ns.checked_add(change).ok_or(Refusal)?;
            if field == SYSTEM_NS {
                self.kernel_ns = self.kernel_ns.checked_add(change).ok_or(Refusal)?;
            }
        }
        assert!(self.kernel_ns <= self.change_ns);
        self.measured = self.measured.strict_add(1);
        if !*duration_counted {
            self.elapsed_ns = self.elapsed_ns.checked_add(elapsed).ok_or(Refusal)?;
            *duration_counted = true;
        }

        Ok(())
    }
}

impl<'a> Incident<'a> {
    /// Retain the same directory identity that the last incident page rechecks.
    /// Use only after that page confirms the process and sample.
    #[cfg(feature = "process-history")]
    #[must_use]
    pub fn descriptor_history(
        &self,
    ) -> Option<crate::lifecycle::sensitive::descriptors::minutes::History> {
        crate::lifecycle::sensitive::descriptors::minutes::History::open(self.path, self.parts.root)
    }

    /// # Errors
    ///
    /// Refuses an invalid selection or a recording whose parts cannot be listed safely.
    pub fn open(path: &'a Path, selection: Selection<'a>) -> Result<Self, ReadError> {
        let seconds = &selection.seconds;
        if selection
            .held
            .is_some_and(|name| !seconds.contains(&name.wall_second))
            || selection.app.len() > NAME_BYTES_MAX
            || selection.executable.len() > NAME_BYTES_MAX
        {
            return Err(ReadError::Refused);
        }

        let parts = Parts::read(path, seconds, selection.held.as_ref())?;
        Ok(Self {
            path,
            selection,
            parts,
            reader: Decoder::new(),
            file: DecodedFile::for_detail(),
            position: Position::default(),
            sampled: SampledCPU::default(),
            first_stamp: None,
            focus: None,
            previous: Previous::default(),
        })
    }

    /// Restrict the rows to one creation and reconcile its saved CPU evidence.
    ///
    /// # Errors
    ///
    /// As for `open`. A PID without a kernel unique ID cannot select a lifetime.
    pub fn for_process(
        path: &'a Path,
        selection: Selection<'a>,
        boot: u128,
        identity: &ProcessIdentity,
    ) -> Result<Self, ReadError> {
        if identity.unique_id == 0 {
            return Err(ReadError::Refused);
        }

        let mut incident = Self::open(path, selection)?;
        incident.focus = Some(Focus::new(boot, identity));
        Ok(incident)
    }

    #[must_use]
    pub fn pages_max(&self) -> usize {
        const PER_PART: usize = (PROCESS_ROWS_MAX + EVENTS_MAX).div_ceil(PAGE_ROWS_MAX) + 1;
        self.parts.len().max(1).strict_mul(PER_PART)
    }

    /// One part at most, in run, part and tick order, samples before exits.
    ///
    /// # Errors
    ///
    /// Discard earlier pages and start over on error. A seal or an expiry can invalidate even a
    /// continuation in the middle of a decoded tick. An append does not, since the pages end where
    /// the recording did when `open` listed it.
    pub fn page(mut self) -> Result<Page<'a>, ReadError> {
        let mut rows = Vec::with_capacity(PAGE_ROWS_MAX);
        if self.position.part < self.parts.len() {
            self.read_part()?;
            self.page_rows(&mut rows)?;
            if self.position.tick == self.file.seconds.len() {
                self.position = Position {
                    part: self.position.part.strict_add(1),
                    ..Position::default()
                };
            }
        }

        // Each page checked its own part. Recheck all parts once before publishing
        // the result, avoiding a full directory scan for every intermediate page.
        let complete = self.position.part == self.parts.len();
        if complete {
            let now = Parts::read(
                self.path,
                &self.selection.seconds,
                self.selection.held.as_ref(),
            )?;
            if !self.parts.held_by(&now) {
                return Err(ReadError::Refused);
            }
        }

        let lifetime = if complete {
            self.focus
                .take()
                .and_then(|focus| focus.finish(&mut self.sampled))
        } else {
            None
        };
        Ok(Page {
            rows,
            lifetime,
            sampled: self.sampled,
            first_stamp: self.first_stamp,
            continuation: (!complete).then_some(self),
        })
    }

    fn read_part(&mut self) -> Result<(), ReadError> {
        let index = self.position.part;
        if self.position.tick != 0 || self.position.row != 0 {
            self.parts.checked_file(self.path, index)?;
            return Ok(());
        }

        let read = self
            .parts
            .decode(self.path, index, &mut self.reader, &mut self.file);
        if read.is_err() && self.parts.is_predecessor(index) {
            // A hold can still use two ticks of its own intact part. Without a
            // predecessor, its first tick has no verifiable sampled change.
            self.file.clear();
            return Ok(());
        }

        read
    }

    fn page_rows(&mut self, rows: &mut Vec<Observation>) -> Result<(), ReadError> {
        let file = &self.file;
        let tables = &file.tables;
        let position = &mut self.position;
        // Event pages extend an existing tick. They cannot establish a CPU
        // baseline or replace the last sample before a part change.
        let sampling = self.parts.is_sample_part(position.part);

        for index in position.tick..file.seconds.len() {
            if rows.len() == PAGE_ROWS_MAX {
                return Ok(());
            }

            let tick = &tables.ticks[index];
            let place = place_of(tables, tick);
            let stamp = stamp_of(tables.retention_offset_ns, tick.continuous_ns);
            if self.selection.takes(&place.name()) && stamp >= self.parts.kept_from() {
                self.first_stamp = Some(self.first_stamp.unwrap_or(stamp).min(stamp));
                if sampling
                    && position.row == 0
                    && let Some(focus) = &mut self.focus
                {
                    focus.tick(&place, tick);
                }
                let second = &file.seconds[index];
                check_events(file, second)?;
                let count = second.processes.len().strict_add(second.events.len());
                for offset in position.row..count {
                    if rows.len() == PAGE_ROWS_MAX {
                        return Ok(());
                    }

                    position.row = offset.strict_add(1);
                    let Some(row) = page_row(
                        file,
                        &place,
                        index,
                        offset,
                        &self.selection,
                        &self.previous,
                        &mut self.focus,
                    )?
                    else {
                        continue;
                    };

                    self.sampled.add(&row, &mut position.duration_counted)?;
                    rows.push(row);
                }
            }

            if sampling {
                self.previous.remember(file, index, &self.selection);
            }
            position.tick = index.strict_add(1);
            position.row = 0;
            position.duration_counted = false;
        }

        Ok(())
    }
}

// A published overflow replaces the inline range. If a positive omission
// count still accompanies a full prefix, its suffix is pending or lost.
// Only refuse a query that actually selected this tick.
fn check_events(
    file: &DecodedFile,
    second: &crate::open_file::DecodedSecond,
) -> Result<(), Refusal> {
    if second.events.len() == crate::bounds::SECOND_EVENTS_MAX
        && event_omissions(file, second)? != 0
    {
        return Err(Refusal);
    }
    Ok(())
}

fn event_omissions(
    file: &DecodedFile,
    second: &crate::open_file::DecodedSecond,
) -> Result<u32, Refusal> {
    let mut total = 0_u32;
    for index in second.machine.clone() {
        let value = file.machine[usize_from_u32(index)];
        if crate::machine::EVENT_OMISSIONS.contains(&value.series.reading) {
            let count = u32::try_from(value.value).map_err(|_| Refusal)?;
            total = total.checked_add(count).ok_or(Refusal)?;
        }
    }
    Ok(total)
}

fn place_of(tables: &crate::open_file::OpenTables, tick: &Tick) -> Place {
    Place {
        wall_ns: tick.wall_ns,
        boot: tables.boot,
        run: tables.run,
        part: tables.part,
        tick: tick.tick,
    }
}

fn page_row(
    file: &DecodedFile,
    place: &Place,
    tick_index: usize,
    offset: usize,
    selection: &Selection<'_>,
    previous: &Previous,
    focus: &mut Option<Focus>,
) -> Result<Option<Observation>, Refusal> {
    let second = &file.seconds[tick_index];
    let count = second.processes.len();
    let sample_index =
        (offset < count).then(|| second.processes.start.strict_add(u32_from_usize(offset)));
    let sample = sample_index.map(|index| &file.process_rows[usize_from_u32(index)]);
    let event = (offset >= count).then(|| {
        &file.events[usize_from_u32(second.events.start).strict_add(offset.strict_sub(count))]
    });
    let index = match (sample, event) {
        (Some(row), _) => row.process,
        (_, Some(exit)) if exit.kind == 3 => exit.process,
        (_, Some(image)) if matches!(image.kind, 1 | 2) => {
            page_row_image_start(file, place, image.process, selection, focus);
            return Ok(None);
        }
        _ => return Ok(None),
    };
    let process = &file.tables.processes[usize_from_u32(index)];
    let watched = event.and_then(|exit| exit.exit?.watched_unique_id);
    if focus
        .as_ref()
        .is_some_and(|focus| !focus.takes(place, &process.identity, watched))
    {
        return Ok(None);
    }

    let matched = selection.matches(file, process.program);
    if !matched && focus.is_none() {
        return Ok(None);
    }

    let record = match (sample, event) {
        (Some(row), _) => Record::Sample {
            usage: row.usage,
            invalid_cpu: previous.invalid(place, &file.tables.ticks[tick_index], &process.identity),
            attribution: row.attribution,
        },
        (_, Some(exit)) => Record::Exit {
            number: exit.number,
            noticed: exit.noticed,
            evidence: exit.exit,
        },
        _ => unreachable!("a position names a process or an event"),
    };
    let network = sample_index.and_then(|sample| page_row_network(file, sample));
    let row = page_row_observation(
        place,
        &file.tables.ticks[tick_index],
        &process.identity,
        network,
        record,
    );
    if let Some(focus) = focus
        && !focus.observe(&row, matched)?
    {
        return Ok(None);
    }

    Ok(matched.then_some(row))
}

fn page_row_observation(
    place: &Place,
    tick: &Tick,
    identity: &ProcessIdentity,
    network: Option<NetworkBytes>,
    record: Record,
) -> Observation {
    Observation {
        place: *place,
        identity: *identity,
        continuous_ns: tick.continuous_ns,
        awake_ns: tick.awake_ns,
        elapsed_ns: tick.elapsed_ns,
        network,
        record,
    }
}

fn page_row_network(file: &DecodedFile, sample: u32) -> Option<NetworkBytes> {
    match file.network.binary_search_by_key(&sample, |row| row.row) {
        Ok(index) => Some(file.network[index].bytes),
        Err(_) => None,
    }
}

/// A start or an exec names the program without a sample, so it can select the lifetime
/// but is never a row.
fn page_row_image_start(
    file: &DecodedFile,
    place: &Place,
    index: u32,
    selection: &Selection<'_>,
    focus: &mut Option<Focus>,
) {
    let Some(focus) = focus else {
        return;
    };
    let process = &file.tables.processes[usize_from_u32(index)];
    if focus.takes(place, &process.identity, None) {
        focus.image_start(&process.identity, selection.matches(file, process.program));
    }
}

/// Only the immediately preceding tick can disqualify an otherwise valid sampled change: it
/// read the process as the change expects, or began before the process started.
/// Index at most one tick, including the predecessor of a held row at rollover.
#[derive(Default)]
struct Previous {
    last: Option<(u128, [u8; 16], Tick)>,
    samples: Vec<(ProcessIdentity, [bool; 2])>,
}

impl Previous {
    fn remember(&mut self, file: &DecodedFile, index: usize, selection: &Selection<'_>) {
        let tick = &file.tables.ticks[index];
        self.last = Some((file.tables.boot, file.tables.run, *tick));
        self.samples.clear();
        for index in file.seconds[index].processes.clone() {
            let sample = &file.process_rows[usize_from_u32(index)];
            let process = &file.tables.processes[usize_from_u32(sample.process)];
            if process.identity.unique_id == 0 {
                continue;
            }

            if selection.matches(file, process.program) {
                let overflow = [USER_NS, SYSTEM_NS]
                    .map(|field| sample.usage.absences[field] == Some(Absence::Overflow));
                self.samples.push((process.identity, overflow));
            } else if process.identity.start_awake_ns == 0
                || started_since(tick, process.identity.start_awake_ns)
            {
                // The next tick would otherwise take the change since this reading for all the
                // process did since it started.
                self.samples.push((process.identity, [true; 2]));
            }
        }
        self.samples.sort_unstable_by_key(|(id, _)| id.unique_id);
    }

    fn invalid(&self, place: &Place, tick: &Tick, id: &ProcessIdentity) -> [bool; 2] {
        if id.unique_id == 0 {
            return [true; 2];
        }

        let Some((_, _, prior)) = self
            .last
            .filter(|(boot, run, _)| *boot == place.boot && *run == place.run)
        else {
            return [true; 2];
        };
        if !lifetime::adjacent(&prior, tick) {
            return [true; 2];
        }

        let index = self
            .samples
            .partition_point(|(before, _)| before.unique_id < id.unique_id);
        let Some(&(before, overflow)) = self
            .samples
            .get(index)
            .filter(|(before, _)| before.unique_id == id.unique_id)
        else {
            return [!started_since(&prior, id.start_awake_ns); 2];
        };
        if self
            .samples
            .get(index.strict_add(1))
            .is_some_and(|(next, _)| next.unique_id == id.unique_id)
            || before.pid != id.pid
            || before.pid_version != id.pid_version
            || before.start_awake_ns != 0
                && id.start_awake_ns != 0
                && before.start_awake_ns != id.start_awake_ns
        {
            return [true; 2];
        }

        overflow
    }
}

/// Whether a process that started at `start`, zero where unknown, had yet to start at `tick`'s
/// clock, so a reading at the next tick holds all it did since then.
fn started_since(tick: &Tick, start: u64) -> bool {
    start != 0 && start >= tick.awake_ns
}

impl Selection<'_> {
    fn takes(&self, name: &ReadingName) -> bool {
        self.seconds.contains(&name.wall_second) && self.held.is_none_or(|held| held == *name)
    }

    fn matches(&self, file: &DecodedFile, program: Option<u32>) -> bool {
        let Some(index) = program else {
            return self.kind == KeyKind::Ungrouped
                && self.app.is_empty()
                && self.executable.is_empty();
        };

        let tables = &file.tables;
        let program = program_of(
            &tables.program_text,
            &tables.programs[usize_from_u32(index)],
        );
        let key = match self.kind {
            KeyKind::Bundle => AppKey::Bundle(self.app),
            KeyKind::Executable => AppKey::Executable(self.app),
            KeyKind::Ungrouped | KeyKind::Process | KeyKind::Started => return false,
        };

        program.key() == key && program.executable_name == self.executable
    }
}
