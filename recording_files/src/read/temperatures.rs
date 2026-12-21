//! The latest SMC temperature survey at one recorded second.
use std::cmp::Reverse;

use super::open_cache::allocated;
use super::{Points, SECOND_NS};
use crate::lines::{reading_value, readings_of};
use crate::machine::detail::{
    SENSOR_LIST_COMPLETE, TEMPERATURE_AGE_NS, TEMPERATURE_CELSIUS, TEMPERATURE_COUNT,
};
use crate::second::MachineValue;

pub(super) const READINGS: [u16; 4] = [
    SENSOR_LIST_COMPLETE,
    TEMPERATURE_CELSIUS,
    TEMPERATURE_AGE_NS,
    TEMPERATURE_COUNT,
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Temperature {
    /// Four bytes in big-endian order, independent of the inferred chip families.
    pub key: u32,
    pub celsius: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Temperatures {
    pub age_ns: u64,
    /// Whether all keys were listed and retained. A listed key may still be unreadable.
    pub complete: bool,
    pub readings: Vec<Temperature>,
}

impl Temperatures {
    pub(super) fn read(machine: &[MachineValue]) -> Option<Self> {
        // A sealed file bounds the sum across ticks. Also bound this individual list
        // before allocating storage or making rows for the page.
        if machine.len() > crate::bounds::MACHINE_VALUES_PER_SECOND_MAX {
            return None;
        }
        let age_ns = u64::try_from(reading_value(machine, TEMPERATURE_AGE_NS)?).ok()?;
        if age_ns > 10 * SECOND_NS {
            return None;
        }
        let count = usize::try_from(reading_value(machine, TEMPERATURE_COUNT)?).ok()?;
        let values = readings_of(machine, TEMPERATURE_CELSIUS);
        if values.len() > count || (values.is_empty() && count > 0) {
            return None;
        }
        let mut readings = Vec::with_capacity(values.len());
        for value in values {
            let key = value.series.instance;
            let celsius = u32::try_from(value.value)
                .ok()
                .map(f32::from_bits)
                .filter(|t| t.is_finite() && *t > 0.0);
            readings.push(Temperature { key, celsius });
        }
        // Positive IEEE floats sort by their bits. Keep equal and unavailable sensors stable.
        readings.sort_unstable_by_key(|t| (Reverse(t.celsius.map(f32::to_bits)), t.key));
        let complete =
            readings.len() == count && reading_value(machine, SENSOR_LIST_COMPLETE) == Some(1);
        Some(Self {
            age_ns,
            complete,
            readings,
        })
    }
}

impl Points {
    /// Include individual SMC readings when reading exact seconds.
    #[must_use]
    pub fn with_temperatures(mut self) -> Self {
        self.temperatures.get_or_insert_default();
        self
    }

    /// The survey held by this tick, hottest first. Summaries hold no individual sensors.
    #[must_use]
    pub fn temperatures(&self, index: usize) -> Option<&Temperatures> {
        self.temperatures.as_ref()?.get(index)?.as_deref()
    }

    pub(super) fn temperature_bytes(&self) -> usize {
        let Some(surveys) = &self.temperatures else {
            return 0;
        };
        let mut bytes = allocated(surveys);
        for survey in surveys.iter().flatten() {
            bytes = bytes
                .strict_add(size_of::<Temperatures>())
                .strict_add(allocated(&survey.readings))
                .strict_add(size_of::<[usize; 2]>());
        }
        bytes
    }
}

#[cfg(test)]
mod tests;
