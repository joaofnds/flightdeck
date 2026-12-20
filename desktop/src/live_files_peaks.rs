//! The Data table uses the owners chosen for the plot, even when the exact
//! seconds would rank them differently. In particular, Other keeps its members.
use std::ops::Range;

use num_traits::ToPrimitive;
use recording_files::level::Level;
use recording_files::read::{High, ReadingName};

use super::{MEASURES, OwnerLine, OwnersDrawn, Panel, Points, ReadError};
use crate::data::{NamedReading, OwnerData};

#[derive(Clone, Copy, Default)]
struct Readings {
    highest: Option<(High, bool)>,
    latest: Option<(High, bool)>,
}

impl Readings {
    fn observe(&mut self, place: &ReadingName, value: f64, partial: bool) {
        self.latest = Some((
            High {
                value,
                name: *place,
            },
            partial,
        ));
        if self.highest.is_none_or(|(high, _)| value > high.value) {
            self.highest = self.latest;
        }
    }

    fn on_chart(&self, divisor: f32) -> OwnerData {
        let convert = |(reading, partial): (High, bool)| {
            Some(NamedReading {
                value: reading.value.to_f32()? / divisor,
                place: reading.name,
                partial,
            })
        };
        OwnerData {
            peak: self.highest.and_then(convert),
            latest: self.latest.and_then(convert),
            selected: None,
        }
    }
}

impl OwnersDrawn {
    pub(crate) fn id(&self) -> &'static str {
        self.specification.id
    }

    /// The page already read this tick for its readouts. Match its owners to
    /// the chart's channels, including the owners that make up Other.
    pub(crate) fn put_selected(
        &self,
        panel: &mut Panel,
        exact: &Points,
        name: &ReadingName,
    ) -> Result<(), ReadError> {
        assert_eq!(exact.level(), Level::Second);
        for (measure, _) in &self.points {
            let mut readings = vec![Readings::default(); self.keys.len() + 1];
            self.observe_tick(exact, *measure, name, &mut readings)?;

            for (line, reading) in panel.lines.iter_mut().zip(&self.specification.lines) {
                if reading.key == MEASURES[*measure].name
                    && let Some(data) = &mut line.owner
                {
                    let row = &readings[reading.channel.unwrap_or(self.keys.len())];
                    data.selected = row.on_chart(reading.divisor).latest;
                }
            }
        }

        Ok(())
    }

    /// Ask for only this chart's measures when the page read summaries.
    pub(crate) fn peak_request(&self, points: &Points) -> Option<Points> {
        if points.level() == Level::Second || self.points.is_empty() {
            return None;
        }

        let measures: Vec<_> = self.points.iter().map(|(measure, _)| *measure).collect();
        Some(if self.owner.is_some() {
            Points::with_app_alone(&[], self.keys[0].clone(), &measures)
        } else if let Some(app) = points.grouped_app() {
            Points::new(&[]).with_groups(app.clone(), &measures)
        } else {
            Points::with_apps(&[], &measures)
        })
    }

    pub(crate) fn put_peaks(
        &self,
        panel: &mut Panel,
        plotted: &Points,
        lookup: Option<&Points>,
        seconds: &Range<u64>,
    ) -> Result<(), ReadError> {
        if self.points.is_empty() || panel.window.is_none() {
            return Ok(());
        }

        let exact = lookup.unwrap_or(plotted);
        assert_eq!(exact.level(), Level::Second);
        let groups = self.owner.is_none() && exact.grouped_app().is_some();
        for (measure, drawn) in &self.points {
            let looked_up = match lookup {
                Some(points) if groups => Some(points.group_points(*measure, &self.keys)?),
                Some(points) => Some(points.app_points(*measure, &self.keys)?),
                None => None,
            };
            let owners = looked_up.as_ref().unwrap_or(drawn);
            // The final slot collects Other. Exact points are ordered by
            // ReadingName, so a tie retains the first tick of the first run.
            let mut readings = vec![Readings::default(); self.keys.len() + 1];
            for index in 0..exact.count() {
                let name = exact.place(index).name();
                if !seconds.contains(&name.wall_second) {
                    continue;
                }

                let Some(place) = owners.index_at(name.wall_second) else {
                    continue;
                };
                let repeated = owners.ticks(place) > 1
                    || (index > 0 && exact.wall_second(index - 1) == name.wall_second)
                    || (index + 1 < exact.count()
                        && exact.wall_second(index + 1) == name.wall_second);
                if repeated {
                    self.observe_tick(exact, *measure, &name, &mut readings)?;
                    continue;
                }

                for (index, row) in readings.iter_mut().enumerate() {
                    let channel = if index == self.keys.len() {
                        OwnerLine::Other
                    } else {
                        OwnerLine::Drawn(index)
                    };
                    if let Some(value) = owners.value(place, channel) {
                        row.observe(&name, value, owners.evidence(place, channel).incomplete());
                    }
                }
            }

            for (line, reading) in panel.lines.iter_mut().zip(&self.specification.lines) {
                if reading.key != MEASURES[*measure].name {
                    continue;
                }

                let row = &readings[reading.channel.unwrap_or(self.keys.len())];
                line.owner = Some(row.on_chart(reading.divisor));
            }
        }

        Ok(())
    }

    /// A wall second can repeat even within one run. Only that tick's
    /// members contribute to its subtotal, including those in Other.
    fn observe_tick(
        &self,
        exact: &Points,
        measure: usize,
        name: &ReadingName,
        readings: &mut [Readings],
    ) -> Result<(), ReadError> {
        let ranked = if self.owner.is_none() && exact.grouped_app().is_some() {
            exact.ranked_groups_of(measure, *name)?
        } else {
            exact.ranked_apps_of(measure, *name)?
        };
        let mut total = None;
        let mut partial = false;
        for owner in ranked.ranked() {
            let key = self
                .keys
                .iter()
                .position(|(kind, key)| *kind == owner.kind && *key == owner.key);
            let reading = ranked.reading(owner);
            if let Some(index) = key {
                if let Some(value) = reading.value {
                    readings[index].observe(name, value, reading.evidence.incomplete());
                }
            } else {
                partial |= reading.evidence.incomplete();
                if let Some(value) = reading.value {
                    *total.get_or_insert(0.0) += value;
                }
            }
        }

        if let Some(value) = total {
            readings[self.keys.len()].observe(name, value, partial);
        }

        Ok(())
    }
}
