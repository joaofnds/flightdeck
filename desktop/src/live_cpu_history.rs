use num_traits::ToPrimitive;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::live_cpu::CPUActivity;
use crate::live_hover::Target;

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
    /// The history of `wire`, held to itself.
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

    pub(crate) fn cpus(&self) -> &[CPUHistoryRow] {
        &self.wire.cpus
    }

    pub(crate) fn observation_count(&self) -> usize {
        self.wire.observations.len()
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

    /// The reading `inspection` inspects, as a hover or a hold names it, by the files' name of it.
    /// None where it inspects no reading.
    pub fn target(&self, inspection: CPUInspection) -> Option<Target> {
        let CPUInspection::Sample {
            row,
            observation_index,
        } = inspection
        else {
            return None;
        };

        self.wire.cpus.get(row)?;
        self.wire
            .names
            .get(observation_index)
            .copied()
            .map(Target::of_name)
    }

    /// The inspection of row `row` at the reading `target` names, none where the history holds
    /// no such reading. A target of a second alone names the newest reading the files hold of
    /// it, the one the page shows.
    pub(crate) fn target_inspection(&self, target: &Target, row: usize) -> Option<CPUInspection> {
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
