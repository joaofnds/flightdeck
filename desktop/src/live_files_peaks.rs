//! The Data table uses the owners chosen for the plot, even when the exact
//! seconds would rank them differently. In particular, Other keeps its members.
use std::ops::Range;

use num_traits::ToPrimitive;
use recording_files::level::Level;
use recording_files::read::{High, OwnerReading, ReadingName};

use super::{OwnerLine, Owners, OwnersDrawn, Panel, Points, ReadError, measure, owner_line};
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

/// What several owners read in one tick, none where none of them had a value.
#[derive(Default)]
struct Together {
    value: Option<f64>,
    partial: bool,
}

impl Together {
    fn add(&mut self, reading: &OwnerReading) {
        self.partial |= reading.evidence.incomplete();
        if let Some(value) = reading.value {
            *self.value.get_or_insert(0.0) += value;
        }
    }
}

impl OwnersDrawn {
    pub(crate) fn id(&self) -> &str {
        &self.specification.id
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
        for &(index, _) in &self.points {
            let mut readings = vec![Readings::default(); self.rows()];
            self.observe_tick(exact, index, name, &mut readings)?;

            for (line, reading) in panel.lines.iter_mut().zip(&self.specification.lines) {
                if reading.key == measure(index).name
                    && let Some(data) = &mut line.owner
                {
                    let row = &readings[self.row(owner_line(reading))];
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
        Some(match &self.owners {
            Owners::Apps if self.owner.is_some() => {
                Points::with_app_alone(&[], self.keys[0].clone(), &measures)
            }
            Owners::Apps => Points::with_apps(&[], &measures),
            Owners::Groups => {
                let Some(app) = points.grouped_app() else {
                    unreachable!("the points rank the groups the chart draws");
                };
                Points::new(&[]).with_groups(app.clone(), &measures)
            }
            Owners::Asked(question) => Points::new(&[]).asking(question.clone()),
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
        for (index, drawn) in &self.points {
            let looked_up = lookup
                .map(|points| self.owners.points(points, *index, &self.keys))
                .transpose()?;
            let owners = looked_up.as_ref().unwrap_or(drawn);
            let key = measure(*index).name;
            let measure = *index;
            // Exact points are ordered by ReadingName, so a tie retains the first
            // tick of the first run.
            let mut readings = vec![Readings::default(); self.rows()];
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
                    self.observe_tick(exact, measure, &name, &mut readings)?;
                    continue;
                }

                let lines = (0..self.keys.len()).map(OwnerLine::Drawn);
                for line in lines.chain([OwnerLine::Other, OwnerLine::Everyone]) {
                    if let Some(value) = owners.value(place, line) {
                        let partial = owners.evidence(place, line).incomplete();
                        readings[self.row(line)].observe(&name, value, partial);
                    }
                }
            }

            for (line, reading) in panel.lines.iter_mut().zip(&self.specification.lines) {
                if reading.key != key {
                    continue;
                }

                let row = &readings[self.row(owner_line(reading))];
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
        let ranked = self.owners.ranked_of(exact, measure, *name)?;
        let mut others = Together::default();
        let mut everyone = Together::default();
        for owner in ranked.ranked() {
            let key = self
                .keys
                .iter()
                .position(|(kind, key)| *kind == owner.kind && *key == owner.key);
            let reading = ranked.reading(owner);
            everyone.add(&reading);
            match (key, reading.value) {
                (Some(index), Some(value)) => {
                    readings[index].observe(name, value, reading.evidence.incomplete());
                }
                (Some(_), None) => {}
                (None, _) => others.add(&reading),
            }
        }

        for (line, together) in [(OwnerLine::Other, others), (OwnerLine::Everyone, everyone)] {
            if let Some(value) = together.value {
                readings[self.row(line)].observe(name, value, together.partial);
            }
        }

        Ok(())
    }

    /// The rows of the chart's owners: each it draws, then the others and everyone.
    fn rows(&self) -> usize {
        self.keys.len() + 2
    }

    fn row(&self, line: OwnerLine) -> usize {
        match line {
            OwnerLine::Drawn(place) => place,
            OwnerLine::Other => self.keys.len(),
            OwnerLine::Everyone => self.keys.len() + 1,
        }
    }
}
