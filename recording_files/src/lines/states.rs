//! Changes belong to individual ticks, even when a read starts on the change.
use super::{SecondReadings, reading_value};
use crate::machine::{code, detail};
use crate::read::Evidence;

pub(crate) const READINGS: [u16; 6] = [
    code("memory_pressure"),
    code("thermal_pressure"),
    detail::THERMAL_STATE,
    detail::THERMAL_STATE_CHANGED,
    detail::THERMAL_PRESSURE_CHANGED,
    detail::MEMORY_PRESSURE_CHANGED,
];

/// The Foundation reading and change markers that accompany the two pressure lines.
/// Only an explicit marker agreeing with its own reading establishes a change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct States {
    pub thermal_state: Option<u8>,
    pub thermal_state_evidence: Evidence,
    pub thermal_state_changed: bool,
    pub thermal_pressure_changed: bool,
    pub memory_pressure_changed: bool,
}

impl SecondReadings<'_> {
    pub(crate) fn states(&self) -> States {
        let machine = self.machine;
        let level = |reading, highest| {
            u8::try_from(reading_value(machine, reading)?)
                .ok()
                .filter(|value| *value <= highest)
        };
        let changed = |reading: Option<u8>, marker| {
            self.tick.elapsed_ns.is_some()
                && reading
                    .is_some_and(|value| reading_value(machine, marker) == Some(i64::from(value)))
        };
        let thermal_state = level(detail::THERMAL_STATE, 3);
        let mut thermal_state_evidence = self.machine_evidence(thermal_state.is_some());
        if self.refused.contains(&detail::THERMAL_STATE)
            || (thermal_state.is_none() && reading_value(machine, detail::THERMAL_STATE).is_some())
        {
            thermal_state_evidence.missing = 0;
            thermal_state_evidence.refused = thermal_state_evidence.refused.strict_add(1);
        }
        States {
            thermal_state,
            thermal_state_evidence,
            thermal_state_changed: changed(thermal_state, detail::THERMAL_STATE_CHANGED),
            thermal_pressure_changed: changed(
                level(code("thermal_pressure"), 4),
                detail::THERMAL_PRESSURE_CHANGED,
            ),
            memory_pressure_changed: changed(
                level(code("memory_pressure"), 2),
                detail::MEMORY_PRESSURE_CHANGED,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directory::tests::Scratch;
    use crate::level::Level;
    use crate::lifecycle::harness::{Mac, Process, recording_path, second_at};
    use crate::lifecycle::{Outcome, no_steps};
    use crate::read::{Points, Reader};
    use crate::second::{MachineValue, Second, Series, Tick};

    fn value(reading: u16, value: i64) -> MachineValue {
        MachineValue {
            series: Series {
                reading,
                instance: 0,
            },
            value,
        }
    }

    #[test]
    fn a_change_back_to_zero_survives_sealing_and_a_cached_read_without_states() {
        // Goal: a change is visible on the tick that recorded it, including a return to zero.
        // Method: read across a minute boundary before and after sealing the first tick.
        let scratch = Scratch::new("states");
        let path = recording_path(&scratch.0);
        let start = 1_796_119_200;
        let mut mac = Mac::booted_at(start);
        mac.wait(59);
        let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
        let mut second = Second::new();
        second_at(&mut second, &mac, 1, 0);
        second.machine.extend(READINGS.map(|code| value(code, 0)));
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
        second_at(&mut second, &mac, 2, 0);
        second.machine.push(value(detail::THERMAL_STATE, 0));
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
        let seconds = start + 119..start + 121;
        let mut reader = Reader::new();
        let mut plain = Points::new(&[]);
        let mut picked = Points::new(&[]).with_states();

        reader
            .read_seconds(&path, seconds.clone(), &mut picked)
            .unwrap();
        let open = picked.states(0);
        process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
        reader
            .read_seconds(&path, seconds.clone(), &mut plain)
            .unwrap();
        reader
            .read_seconds(&path, seconds.clone(), &mut picked)
            .unwrap();

        assert_eq!(plain.states(0), None);
        assert_eq!(
            open,
            Some(States {
                thermal_state: Some(0),
                thermal_state_evidence: Evidence {
                    measured: 1,
                    ..Evidence::default()
                },
                thermal_state_changed: true,
                thermal_pressure_changed: true,
                memory_pressure_changed: true,
            })
        );
        assert_eq!(picked.states(0), open);
        assert_eq!(
            picked.states(1),
            Some(States {
                thermal_state: Some(0),
                thermal_state_evidence: Evidence {
                    measured: 1,
                    ..Evidence::default()
                },
                ..States::default()
            })
        );
        reader
            .read_at(&path, seconds, Level::Minute, &mut picked)
            .unwrap();
        assert_eq!(picked.states(0), None);
    }

    #[test]
    fn invalid_or_contradictory_levels_cannot_establish_a_change() {
        // Goal: an invalid state, an absent reading and a conflicting marker stay distinct.
        // Method: pair a valid pressure with the wrong level and exercise both missing cases.
        let machine = [
            value(code("thermal_pressure"), 4),
            value(detail::THERMAL_STATE, 4),
            value(detail::THERMAL_STATE_CHANGED, 4),
            value(detail::THERMAL_PRESSURE_CHANGED, 3),
            value(detail::MEMORY_PRESSURE_CHANGED, 0),
        ];

        let tick = Tick {
            elapsed_ns: Some(1),
            ..Second::new().tick
        };
        let readings = SecondReadings::new(&tick, &machine, None, &[]);
        let states = readings.states();

        assert_eq!(
            states,
            States {
                thermal_state_evidence: Evidence {
                    refused: 1,
                    ..Evidence::default()
                },
                ..States::default()
            }
        );
    }

    #[test]
    fn a_tick_without_a_baseline_cannot_establish_a_change() {
        // Goal: a first observation remains a reading even beside stray change markers.
        // Method: read matching markers without an elapsed interval.
        let tick = Second::new().tick;
        let mut machine = READINGS.map(|code| value(code, 1));
        machine.sort_by_key(|item| item.series);
        let readings = SecondReadings::new(&tick, &machine, None, &[]);
        let states = readings.states();

        assert_eq!(states.thermal_state, Some(1));
        assert!(!states.thermal_state_changed);
        assert!(!states.thermal_pressure_changed);
        assert!(!states.memory_pressure_changed);
    }
}
