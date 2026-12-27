//! The Data table uses the owners chosen for the plot, even when the exact
//! seconds would rank them differently. In particular, Other keeps its members.
use std::ops::Range;

use num_traits::ToPrimitive;
use recording_files::level::Level;
use recording_files::lines::Line;
use recording_files::read::{
    High, OwnerHigh, OwnerReading, RankedOwner, RankedOwners, ReadingName,
};

use super::board::{NO_OWNER_KEY, StackPoint};
use super::{
    OwnerLine, OwnerPoints, Owners, OwnersDrawn, Panel, Points, ReadError, Reading,
    files_spans_over, files_whole_spans, measure, owner_line,
};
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
        OwnerData {
            peak: named_reading(self.highest, divisor),
            latest: named_reading(self.latest, divisor),
            selected: None,
        }
    }
}

/// `reading` in the unit of a line that divides by `divisor`, and whether it is partial.
fn named_reading(reading: Option<(High, bool)>, divisor: f32) -> Option<NamedReading> {
    let (reading, partial) = reading?;
    Some(NamedReading {
        value: reading.value.to_f32()? / divisor,
        place: reading.name,
        partial,
    })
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

/// The higher of `one` and `other`, and the earlier where they are as high.
fn higher(one: Option<OwnerHigh>, other: Option<OwnerHigh>) -> Option<OwnerHigh> {
    let (Some(first), Some(second)) = (one, other) else {
        return one.or(other);
    };
    let ordered = (first.high.value.total_cmp(&second.high.value))
        .then_with(|| second.high.name.cmp(&first.high.name));
    Some(if ordered.is_lt() { second } else { first })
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
            let ranked = self.owners.ranked_of(exact, index, *name)?;
            let everyone = self.observe_tick(&ranked, name, &mut readings);
            if everyone.is_some() {
                self.observe_idle(&ranked, name, &mut readings);
            }
            let read = (0..exact.count()).find(|&index| exact.place(index).name() == *name);
            if let Some(read) = read {
                self.observe_no_owner((exact, read), everyone, &mut readings);
            }

            for (line, reading) in panel.lines.iter_mut().zip(&self.specification.lines) {
                if let Some((row, divisor)) = self.row_of(reading, measure(index).name)
                    && let Some(data) = &mut line.owner
                {
                    data.selected = readings[row].on_chart(divisor).latest;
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

        let mac: Vec<_> = self.mac().map(|(_, line)| line).into_iter().collect();
        Some(self.request(&mac))
    }

    /// Points that ask for `lines` of the whole Mac and for the owners this chart draws.
    pub(crate) fn request(&self, lines: &[Line]) -> Points {
        if self.points.is_empty() {
            return Points::new(lines);
        }

        let measures: Vec<_> = self.points.iter().map(|(measure, _)| *measure).collect();
        match &self.owners {
            Owners::Apps => Points::with_apps(lines, &measures),
            Owners::Asked(question) => Points::new(lines).asking(question.clone()),
        }
    }

    /// Puts the highest second of each owner the chart draws over wall seconds `view`: that of the
    /// spans of `points` that lie whole in it, which keep it, or that of the seconds or the shorter
    /// spans beside them, which `edges` read. What stands for several owners has none, since a span
    /// keeps only each owner's own.
    pub(crate) fn put_highs(
        &self,
        panel: &mut Panel,
        points: &Points,
        (edges, view): (&[Points], &Range<u64>),
    ) -> Result<(), ReadError> {
        assert!(points.level() > Level::Second);
        let whole = files_whole_spans(points, view);
        for &(index, _) in &self.points {
            let asked = |seconds| (self.keys.as_slice(), seconds);
            let mut highs = self.owners.highs_in(points, index, asked(whole.clone()))?;
            for edge in edges {
                let over = files_spans_over(edge.level(), view);
                let inside = files_whole_spans(edge, view);
                // A span that reaches past the view may name a second outside it, which would
                // hide the highest of the spans inside, so each is asked for alone.
                for seconds in [
                    over.start..inside.start,
                    inside.clone(),
                    inside.end..over.end,
                ] {
                    let beside = self.owners.highs_in(edge, index, asked(seconds))?;
                    for (high, beside) in highs.iter_mut().zip(beside) {
                        let beside =
                            beside.filter(|found| view.contains(&found.high.name.wall_second));
                        *high = higher(*high, beside);
                    }
                }
            }

            let key = measure(index).name;
            for (line, reading) in panel.lines.iter_mut().zip(&self.specification.lines) {
                if reading.key == key
                    && let OwnerLine::Drawn(place) = owner_line(reading)
                    && let Some(owner) = &mut line.owner
                {
                    let high = highs[place].map(|found| (found.high, found.evidence.incomplete()));
                    owner.peak = named_reading(high, reading.divisor);
                }
            }
        }

        Ok(())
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

                let repeated = |place| {
                    owners.ticks(place) > 1
                        || (index > 0 && exact.wall_second(index - 1) == name.wall_second)
                        || (index + 1 < exact.count()
                            && exact.wall_second(index + 1) == name.wall_second)
                };
                let everyone = match owners.index_at(name.wall_second) {
                    None => None,
                    Some(place) if repeated(place) => {
                        let ranked = self.owners.ranked_of(exact, measure, name)?;
                        self.observe_tick(&ranked, &name, &mut readings)
                    }
                    Some(place) => self.observe_point((owners, place), &name, &mut readings),
                };
                self.observe_no_owner((exact, index), everyone, &mut readings);
            }

            for (line, reading) in panel.lines.iter_mut().zip(&self.specification.lines) {
                if let Some((row, divisor)) = self.row_of(reading, key) {
                    line.owner = Some(readings[row].on_chart(divisor));
                }
            }
        }

        Ok(())
    }

    /// Observes what each line of the owners read at the point `place`, which stands for the tick
    /// `name` alone, and answers what everyone together read.
    fn observe_point(
        &self,
        (owners, place): (&OwnerPoints, usize),
        name: &ReadingName,
        readings: &mut [Readings],
    ) -> Option<f64> {
        let lines = (0..self.keys.len()).map(OwnerLine::Drawn);
        for line in lines.chain([OwnerLine::Other, OwnerLine::Everyone]) {
            if let Some(value) = owners.value(place, line) {
                let partial = owners.evidence(place, line).incomplete();
                readings[self.row(line)].observe(name, value, partial);
            }
        }
        owners.value(place, OwnerLine::Everyone)
    }

    /// Observes what no owner accounts for of the whole Mac's reading in the tick at `index` of
    /// `exact`, in which everyone together read `everyone`.
    fn observe_no_owner(
        &self,
        (exact, index): (&Points, usize),
        everyone: Option<f64>,
        readings: &mut [Readings],
    ) {
        let Some((total, line)) = self.mac() else {
            return;
        };
        let on_chart = |value: Option<f64>, divisor| Some(value?.to_f32()? / divisor);
        let point = StackPoint {
            owners: on_chart(everyone, self.specification.lines[0].divisor),
            total: on_chart(exact.value(index, line), total.divisor),
        };

        if let Some(no_owner) = point.no_owner() {
            let name = exact.place(index).name();
            readings[self.row_no_owner()].observe(&name, no_owner.into(), false);
        }
    }

    /// The line of the whole Mac's own reading the stack ends at, none where it ends at what
    /// everyone read.
    pub(super) fn mac(&self) -> Option<(&Reading, Line)> {
        let total = self.specification.lines.last()?;
        let owners = |(index, _): &(usize, OwnerPoints)| measure(*index).name == total.key;
        (!self.points.iter().any(owners)).then(|| (total, total.file_line(&total.key)))
    }

    /// A wall second can repeat even within one run. Only that tick's
    /// members contribute to its subtotal, including those in Other. Answers what
    /// everyone together read.
    fn observe_tick(
        &self,
        ranked: &RankedOwners,
        name: &ReadingName,
        readings: &mut [Readings],
    ) -> Option<f64> {
        let mut others = Together::default();
        let mut everyone = Together::default();
        for owner in ranked.ranked() {
            let reading = ranked.reading(owner);
            everyone.add(&reading);
            match (self.drawn_place(owner), reading.value) {
                (Some(index), Some(value)) => {
                    readings[index].observe(name, value, reading.evidence.incomplete());
                }
                (Some(_), None) => {}
                (None, _) => others.add(&reading),
            }
        }

        let read = everyone.value;
        for (line, together) in [(OwnerLine::Other, others), (OwnerLine::Everyone, everyone)] {
            if let Some(value) = together.value {
                readings[self.row(line)].observe(name, value, together.partial);
            }
        }

        read
    }

    /// Observes a zero for each line no owner of the tick `ranked` stands on, since what did not
    /// run used nothing. An owner that ran without a value stands on its line and leaves it
    /// missing.
    fn observe_idle(&self, ranked: &RankedOwners, name: &ReadingName, readings: &mut [Readings]) {
        let mut idle = vec![true; self.keys.len() + 1];
        for owner in ranked.ranked() {
            let line = self
                .drawn_place(owner)
                .map_or(OwnerLine::Other, OwnerLine::Drawn);
            idle[self.row(line)] = false;
        }

        let partial = ranked.losses().incomplete();
        for (row, _) in idle.iter().enumerate().filter(|(_, idle)| **idle) {
            readings[row].observe(name, 0.0, partial);
        }
    }

    /// The place of `owner` among the owners the chart draws, none where it is one of the others.
    fn drawn_place(&self, owner: &RankedOwner) -> Option<usize> {
        self.keys
            .iter()
            .position(|(kind, key)| *kind == owner.kind && *key == owner.key)
    }

    /// The rows of the chart: each owner it draws, then the others, everyone and what no owner
    /// accounts for.
    fn rows(&self) -> usize {
        self.keys.len() + 3
    }

    fn row_no_owner(&self) -> usize {
        self.keys.len() + 2
    }

    /// The row the line `reading` reads where its owners' lines are keyed `key`, and what turns
    /// the row's readings into the chart's unit, none for the whole Mac's own line.
    fn row_of(&self, reading: &Reading, key: &str) -> Option<(usize, f32)> {
        if reading.key == key {
            Some((self.row(owner_line(reading)), reading.divisor))
        } else if reading.key == NO_OWNER_KEY {
            Some((self.row_no_owner(), 1.0))
        } else {
            None
        }
    }

    fn row(&self, line: OwnerLine) -> usize {
        match line {
            OwnerLine::Drawn(place) => place,
            OwnerLine::Other => self.keys.len(),
            OwnerLine::Everyone => self.keys.len() + 1,
        }
    }
}
