use num_traits::ToPrimitive;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::live_cpu::CPUActivity;
use crate::live_hover::{Target, TargetReading};

#[derive(Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub struct CPUHistory {
    wire: Box<CPUHistoryWire>,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(PartialEq))]
struct CPUHistoryWire {
    observation: CPUObservation,
    first_ns: u64,
    end_ns: u64,
    offset: u32,
    total: u32,
    restoration_error: Option<String>,
    observations: Vec<CPUSample>,
    cpus: Vec<CPUHistoryRow>,
    context_seconds: u64,
    #[serde(skip)]
    intervals: Vec<CPUInterval>,
    #[serde(skip)]
    selected_index: usize,
    /// The files' name of each of `observations`, where the files read them, and none where the
    /// old recording did.
    #[serde(skip)]
    names: Vec<recording_files::read::ReadingName>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
struct CPUObservation {
    run: String,
    boot: String,
    /// The old recording's number for the reading, none for a reading of the files, which name
    /// it by its run, part and tick.
    publication: Option<u64>,
    run_tick: u64,
    wall_ns: u64,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(PartialEq))]
struct CPUSample {
    observation: CPUObservation,
    previous_observation: Option<CPUObservation>,
    interval_available: bool,
    cpu_count: u32,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(PartialEq))]
pub(crate) struct CPUHistoryRow {
    cpu: u32,
    busy_percent: Vec<Option<f64>>,
}

/// What a CPU history the reader read is held to: the selection it read it with, which names the
/// second the history is read for and the seconds around it.
struct CPUHistoryContext<'a> {
    /// The identity of the second the history is read for.
    selected: &'a Value,
    /// The seconds the context reaches over, which the history must reach over too.
    context_seconds: Option<u64>,
    /// The wall second of the selected reading.
    second: Option<u64>,
    /// The context's last wall second.
    last_second: Option<u64>,
    /// The identity of each second the context holds, oldest first, from a lead-in before the
    /// history's first second on, or none where the selection holds no points.
    points: Option<Vec<&'a Value>>,
}

impl<'a> CPUHistoryContext<'a> {
    fn of_selection(selection: &'a viewer::Selection) -> Self {
        Self {
            selected: &selection["selected"],
            context_seconds: selection["context_seconds"].as_u64(),
            second: selection["second"].as_u64(),
            last_second: crate::live_projection::context_last_second(selection),
            points: selection.trends().map(|trends| {
                trends
                    .as_slice()
                    .iter()
                    .map(viewer::TrendPoint::point)
                    .collect()
            }),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CPUInspection {
    Gap,
    Sample {
        row: usize,
        observation_index: usize,
    },
}

#[derive(Debug)]
#[cfg_attr(test, derive(PartialEq))]
struct CPUInterval {
    first_ns: u64,
    end_ns: u64,
    observation_index: usize,
}

pub const PAGE_CPUS: u32 = 32;
pub(crate) const CPUS_MAX: u32 = 1024;
const OBSERVATIONS_MAX: usize = 4096;
const NS: u64 = 1_000_000_000;
/// The seconds of a CPU history's context, which the selection names too.
const CONTEXT_SECONDS: u64 = 900;
const _: () = {
    assert!(PAGE_CPUS < CPUS_MAX);
    assert!(OBSERVATIONS_MAX * 32 == 131_072);
    assert!(size_of::<CPUHistory>() <= 16);
};

impl CPUHistory {
    pub fn decode(value: Value, selection: &viewer::Selection) -> Result<Self, String> {
        validation::preflight(&value)?;
        let wire: Box<CPUHistoryWire> =
            serde_json::from_value(value).map_err(|error| error.to_string())?;
        let history = Self::from_wire(wire)?;
        let context = CPUHistoryContext::of_selection(selection);
        history.wire.validate_context(&context)?;

        Ok(history)
    }

    /// The page's history of the Store's, which takes its identities and rows as they are. It
    /// refuses what `decode` refuses of the same history written as JSON, and three faults more
    /// that the JSON cannot carry: a `selected_index` out of range, or one naming another
    /// observation than the selection's, since the JSON carries no index, and a reading that is
    /// not finite, which the JSON writes as a gap.
    pub fn from_store(
        history: viewer::store::CpuHistory,
        selection: &viewer::Selection,
    ) -> Result<Self, String> {
        let history = Self::from_view(history)?;
        let context = CPUHistoryContext::of_selection(selection);
        history.wire.validate_context(&context)?;

        Ok(history)
    }

    /// The page's history of the one the store's View built, held to itself alone, since the
    /// View derived the history and its seconds by one rule. `from_store` holds the same
    /// history to the selection a reader read it with too.
    pub(crate) fn from_view(history: viewer::store::CpuHistory) -> Result<Self, String> {
        validation::from_store_preflight(&history)?;
        let wire = Box::new(CPUHistoryWire::from_store(history)?);

        Self::from_wire(wire)
    }

    /// The steps `decode` and `from_view` end in, which hold a history to itself, kept in one
    /// place so a step added later reaches each.
    fn from_wire(mut wire: Box<CPUHistoryWire>) -> Result<Self, String> {
        if !wire.names.is_empty() {
            assert_eq!(wire.names.len(), wire.observations.len());
        }
        wire.validate()?;
        wire.project_intervals();

        Ok(Self { wire })
    }

    /// The identity of the observation the history is read for, as the reader writes it.
    pub(crate) fn selected_identity(&self) -> Value {
        activity_observation(&self.wire.observation)
    }

    pub(crate) fn offset(&self) -> u32 {
        self.wire.offset
    }

    pub(crate) fn total(&self) -> u32 {
        self.wire.total
    }

    pub(crate) fn cpus(&self) -> &[CPUHistoryRow] {
        &self.wire.cpus
    }

    pub(crate) fn observation_count(&self) -> usize {
        self.wire.observations.len()
    }

    #[cfg(test)]
    pub(crate) fn restoration_error(&self) -> Option<&str> {
        self.wire.restoration_error.as_deref()
    }

    pub fn inspect(&self, row: usize, fraction: f64) -> Option<CPUInspection> {
        if row >= self.wire.cpus.len() {
            return None;
        }

        if !fraction.is_finite() {
            return None;
        }

        if !(0.0..1.0).contains(&fraction) {
            return None;
        }

        self.wire.intervals.iter().rev().find_map(|interval| {
            if fraction >= self.fraction(interval.first_ns) {
                if fraction < self.fraction(interval.end_ns) {
                    return Some(CPUInspection::Sample {
                        row,
                        observation_index: interval.observation_index,
                    });
                }
            }

            None
        })
    }

    pub fn selected(&self) -> Option<CPUInspection> {
        if self.wire.cpus.is_empty() {
            return None;
        }

        Some(CPUInspection::Sample {
            row: 0,
            observation_index: self.wire.selected_index,
        })
    }

    /// The cores of the observation `identity` names, as the panel of the selected second reads
    /// them, so a hover shows its second without waiting on the worker. Nothing when this page
    /// lacks some of the observation's logical CPUs or the history holds no reading of it.
    pub fn activity(&self, identity: &Value) -> Result<Option<CPUActivity>, String> {
        let total = usize::try_from(self.wire.total).map_err(|error| error.to_string())?;
        if self.wire.cpus.len() != total {
            return Ok(None);
        }

        let Some(CPUInspection::Sample {
            observation_index, ..
        }) = self.matching_inspection(identity, 0)
        else {
            return Ok(None);
        };

        let sample = &self.wire.observations[observation_index];
        if sample.cpu_count != self.wire.total {
            return Ok(None);
        }

        let cpus = self
            .wire
            .cpus
            .iter()
            .map(|row| json!({"cpu":row.cpu,"busy_percent":row.busy_percent[observation_index]}))
            .collect::<Vec<_>>();
        sample.activity(&cpus).map(Some)
    }

    pub fn value(&self, inspection: CPUInspection) -> Option<f64> {
        let CPUInspection::Sample {
            row,
            observation_index,
        } = inspection
        else {
            return None;
        };

        self.wire
            .cpus
            .get(row)?
            .busy_percent
            .get(observation_index)
            .copied()
            .flatten()
    }

    /// The reading `inspection` inspects, as a hover or a hold names it: by the files' name where
    /// the files read it, and otherwise by its run, boot and publication. None where it inspects
    /// no reading.
    pub fn target(&self, inspection: CPUInspection) -> Option<Result<Target, String>> {
        let CPUInspection::Sample {
            row,
            observation_index,
        } = inspection
        else {
            return None;
        };

        self.wire.cpus.get(row)?;
        let point = &self.wire.observations.get(observation_index)?.observation;

        if let Some(&name) = self.wire.names.get(observation_index) {
            return Some(Ok(Target::of_name(name)));
        }
        let identity = json!({"run":point.run,"boot":point.boot,"publication":point.publication});
        Some(Target::exact(point.wall_ns / NS, &identity))
    }

    /// The inspection of row `row` at the reading `target` names, none where the history holds
    /// no such reading. A target of a second alone names the newest reading the files hold of
    /// it, the one a page the files draw shows.
    pub(crate) fn target_inspection(&self, target: &Target, row: usize) -> Option<CPUInspection> {
        match &target.reading {
            TargetReading::Identity(identity) => self.matching_inspection(identity, row),
            TargetReading::SecondAlone | TargetReading::Name(_) => {
                self.target_inspection_named(target, row)
            }
        }
    }

    /// The inspection of row `row` at the reading of the files `target` names by its name, or by
    /// its second alone.
    fn target_inspection_named(&self, target: &Target, row: usize) -> Option<CPUInspection> {
        self.wire.cpus.get(row)?;
        let names = &self.wire.names;
        let name = match target.name() {
            Some(name) => name,
            None => names
                .iter()
                .filter(|name| name.wall_second == target.second)
                .max()
                .copied()?,
        };
        let observation_index = names.iter().position(|&named| named == name)?;

        Some(CPUInspection::Sample {
            row,
            observation_index,
        })
    }

    pub(crate) fn matching_inspection(
        &self,
        identity: &Value,
        row: usize,
    ) -> Option<CPUInspection> {
        self.wire.cpus.get(row)?;
        let Ok((run, boot, publication)) = crate::live_source::identity_signature(identity) else {
            return None;
        };

        let observation_index = self.wire.observations.iter().position(|sample| {
            (
                sample.observation.run.as_str(),
                sample.observation.boot.as_str(),
                sample.observation.publication,
            ) == (run.as_str(), boot.as_str(), Some(publication))
        })?;

        Some(CPUInspection::Sample {
            row,
            observation_index,
        })
    }

    /// The wall second whose cell holds `fraction` of the history's time: the second that ends
    /// the cell, as a reading's cell runs from the tick before it. None outside the history.
    pub(crate) fn cell_second(&self, fraction: f64) -> Option<u64> {
        if !(0.0..1.0).contains(&fraction) {
            return None;
        }
        let span = (self.wire.end_ns - self.wire.first_ns).to_f64()?;
        let offset = (fraction * span).floor().to_u64()?;

        Some((self.wire.first_ns + offset) / NS + 1)
    }

    pub fn fraction(&self, wall_ns: u64) -> f64 {
        let offset = wall_ns.clamp(self.wire.first_ns, self.wire.end_ns) - self.wire.first_ns;
        let seconds = u32::try_from(offset / NS);
        let nanos = u32::try_from(offset % NS);
        let span = u32::try_from((self.wire.end_ns - self.wire.first_ns) / NS);
        let (Ok(seconds), Ok(nanos), Ok(span)) = (seconds, nanos, span) else {
            unreachable!("Validated CPU history context fits 900 seconds");
        };

        (f64::from(seconds) + f64::from(nanos) / 1_000_000_000.0) / f64::from(span)
    }

    pub fn step(&self, current: Option<CPUInspection>, step: CPUStep) -> Option<CPUInspection> {
        assert!((-1..=1).contains(&step.rows));
        assert!((-1..=1).contains(&step.observations));
        if self.wire.cpus.is_empty() {
            return None;
        }

        let current = current
            .filter(|value| *value != CPUInspection::Gap)
            .or_else(|| self.selected())?;
        let CPUInspection::Sample {
            row,
            observation_index,
        } = current
        else {
            return None;
        };

        Some(CPUInspection::Sample {
            row: row
                .saturating_add_signed(isize::from(step.rows))
                .min(self.wire.cpus.len() - 1),
            observation_index: observation_index
                .saturating_add_signed(isize::from(step.observations))
                .min(self.wire.observations.len() - 1),
        })
    }
}

#[derive(Clone, Copy)]
pub struct CPUStep {
    pub observations: i8,
    pub rows: i8,
}

impl CPUHistoryWire {
    fn project_intervals(&mut self) {
        self.intervals = Vec::with_capacity(self.observations.len());
        for (index, sample) in self.observations.iter().enumerate() {
            if sample.interval_available {
                if let Some(previous) = &sample.previous_observation {
                    let first_ns = self.first_ns.max(previous.wall_ns);
                    let end_ns = self.end_ns.min(sample.observation.wall_ns);
                    if first_ns < end_ns {
                        intervals_remove_occluded(&mut self.intervals, first_ns);
                        self.intervals.push(CPUInterval {
                            first_ns,
                            end_ns,
                            observation_index: index,
                        });
                    }
                }
            }
        }
        assert!(self.intervals.len() <= OBSERVATIONS_MAX);
    }

    fn from_store(history: viewer::store::CpuHistory) -> Result<Self, String> {
        let observations = history
            .observations
            .into_iter()
            .map(CPUSample::from_store)
            .collect::<Vec<_>>();
        if observations.is_empty() {
            return Err("CPU history context is empty".into());
        }

        let observation = observations
            .get(history.selected_index)
            .ok_or("Selected CPU observation is missing from history")?
            .observation
            .clone();
        let cpus = history
            .cpus
            .into_iter()
            .map(|row| CPUHistoryRow {
                cpu: row.cpu,
                busy_percent: row.busy_percent,
            })
            .collect();

        Ok(Self {
            observation,
            first_ns: history.first_ns,
            end_ns: history.end_ns,
            offset: history.offset,
            total: history.total,
            restoration_error: None,
            observations,
            cpus,
            // The Store's history covers the seconds of its context, as the JSON the saved minutes
            // write of the same history says.
            context_seconds: CONTEXT_SECONDS,
            intervals: Vec::new(),
            selected_index: 0,
            names: Vec::new(),
        })
    }
}

impl CPUSample {
    /// The bars of this reading, whose logical CPUs read `cpus`, each written as the reader
    /// writes a logical CPU.
    fn activity(&self, cpus: &[Value]) -> Result<CPUActivity, String> {
        let observation = activity_observation(&self.observation);
        let payload = json!({"observation":observation,
            "previous_observation":self.previous_observation.as_ref().map(activity_observation),
            "interval_available":self.interval_available,"unavailable_reason":null,
            "cpus":cpus});

        CPUActivity::decode(payload, &observation)
    }

    fn from_store(observation: viewer::store::CpuHistoryObservation) -> Self {
        Self {
            observation: CPUObservation::from_store(observation.identity),
            previous_observation: observation.previous.map(CPUObservation::from_store),
            interval_available: observation.interval_available,
            cpu_count: observation.cpu_count,
        }
    }
}

impl CPUObservation {
    fn from_store(identity: viewer::store::CpuHistoryIdentity) -> Self {
        Self {
            run: identity.run,
            boot: identity.boot,
            publication: Some(identity.publication),
            run_tick: identity.run_tick,
            wall_ns: identity.wall_ns,
        }
    }
}

impl CPUHistoryRow {
    pub(crate) fn cpu(&self) -> u32 {
        self.cpu
    }

    pub(crate) fn busy_percent(&self) -> &[Option<f64>] {
        &self.busy_percent
    }
}

fn intervals_remove_occluded(intervals: &mut Vec<CPUInterval>, first_ns: u64) {
    let count = intervals.len();
    for _attempt in 0..count {
        let Some(previous) = intervals.last() else {
            break;
        };
        if previous.end_ns <= first_ns {
            break;
        }
        let previous_first = previous.first_ns;
        let previous_index = previous.observation_index;
        intervals.pop();
        if previous_first < first_ns {
            intervals.push(CPUInterval {
                first_ns: previous_first,
                end_ns: first_ns,
                observation_index: previous_index,
            });
            break;
        }
    }
}

/// `identity` as the reader writes the identity of a CPU reading.
pub(crate) fn identity_value(identity: viewer::store::CpuHistoryIdentity) -> Value {
    activity_observation(&CPUObservation::from_store(identity))
}

fn activity_observation(observation: &CPUObservation) -> Value {
    json!({"run":observation.run,"boot":observation.boot,"publication":observation.publication,
        "run_tick":observation.run_tick,"wall_ns":observation.wall_ns})
}

#[path = "live_cpu_history_files.rs"]
pub(crate) mod files;

#[path = "live_cpu_history_validation.rs"]
mod validation;

#[path = "live_cpu_history_view.rs"]
pub(crate) mod view;

#[cfg(test)]
#[path = "live_cpu_history_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "live_cpu_history_store_tests.rs"]
mod store_tests;

#[cfg(test)]
#[path = "live_cpu_history_input_tests.rs"]
mod input_tests;
