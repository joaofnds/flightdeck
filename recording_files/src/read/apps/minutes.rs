//! An hour file already visits Apps in key order and each App's minutes in time order.
//! Keep that order so a day of histories needs no second copy for sorting or merging.
use std::fs::File;
use std::ops::Range;

use super::{FileOwners, FilePoint, FileReadings, Owners, OwnersTotal, read_apps_span_start};
use crate::apps::KeyKind;
use crate::convert::{u32_from_usize, usize_from_u32};
use crate::level::Level;
use crate::minute::SpanTotals;
use crate::period::{Period, PeriodFile};
use crate::read::Evidence;
use crate::summary::{AppSummary, Name, Named, Reading};
use crate::{ReadError, Refusal};

#[cfg(test)]
mod tests;

impl FileOwners {
    /// Each ten-second span has passed the minute's checks. The summary already
    /// computed for ranking is the single point a coarser chart needs. Leave
    /// exact seconds and losses alone, including those from a mixed minute.
    pub(in super::super) fn one_minute(&self, start: u64) -> Result<Option<Self>, ReadError> {
        if !matches!(self.readings, FileReadings::Spans { .. }) || self.points.is_empty() {
            return Ok(None);
        }
        let mut totals = SpanTotals::default();
        for point in &self.points {
            totals.add(point.totals)?;
        }
        let mut starts = Vec::with_capacity(self.whole.len().strict_add(1));
        let mut rows = Vec::new();
        let mut details = Vec::new();
        let mut owners_total = OwnersTotal::default();
        for summary in &self.whole {
            starts.push(u32_from_usize(rows.len()));
            if let Some(summary) = summary {
                owners_total.add(summary)?;
                rows.push(Row::new(0, summary, &mut details));
            }
        }
        starts.push(u32_from_usize(rows.len()));
        Ok(Some(Self {
            measure: self.measure,
            held: super::OwnersHeld::of(self.held.owners()),
            keys: self.keys.clone(),
            points: vec![FilePoint {
                second: start,
                totals,
                owners_total,
            }],
            starts,
            readings: FileReadings::Minutes(Minutes {
                rows: rows.into_boxed_slice(),
                details: details.into_boxed_slice(),
            }),
            whole: Vec::new(),
            run_part: None,
        }))
    }
}

pub(super) fn read(
    reader: &mut PeriodFile,
    file: &File,
    measure: usize,
    keys: Vec<(KeyKind, Vec<u8>)>,
    start: u64,
    totals: &[SpanTotals],
) -> Result<FileOwners, ReadError> {
    assert_eq!(totals.len(), Period::Hour.spans(Level::Minute));
    let mut present: Vec<_> = totals.iter().map(|total| total.seconds > 0).collect();
    let mut starts = vec![0_u32; keys.len().strict_add(1)];
    let mut rows = Vec::new();
    let mut details = Vec::new();

    // PeriodFile iterates each pair of indexes once, even for an untrusted file.
    reader.owner_summaries_rows(
        file,
        Level::Minute,
        (measure, false),
        0..keys.len(),
        |owner, span, summary| {
            present[span] = true;
            let count = &mut starts[owner.strict_add(1)];
            *count = count.strict_add(1);
            rows.push(Row::new(minute_index(span), summary, &mut details));
        },
    )?;

    for index in 1..starts.len() {
        starts[index] = starts[index].strict_add(starts[index.strict_sub(1)]);
    }
    let points = read_points(start, totals, &present, &mut rows);
    let minutes = Minutes {
        rows: rows.into_boxed_slice(),
        details: details.into_boxed_slice(),
    };

    FileOwners::of(
        (measure, Owners::Apps),
        keys,
        (points, starts, FileReadings::Minutes(minutes)),
        None,
    )
}

// As in FileOwners::spans, an empty minute takes a point only if it carries a reading.
fn read_points(
    start: u64,
    totals: &[SpanTotals],
    present: &[bool],
    rows: &mut [Row],
) -> Vec<FilePoint> {
    let mut points = Vec::with_capacity(present.iter().filter(|&&held| held).count());
    let mut indexes = vec![0; totals.len()];
    for (span, &total) in totals.iter().enumerate() {
        if present[span] {
            indexes[span] = minute_index(points.len());
            points.push(FilePoint {
                second: read_apps_span_start(start, Level::Minute, span),
                // A header cannot contribute elapsed time without a recorded second.
                totals: if total.seconds == 0 {
                    SpanTotals::default()
                } else {
                    total
                },
                owners_total: OwnersTotal::default(),
            });
        }
    }

    if points.len() < totals.len() {
        for row in rows {
            row.point = indexes[usize::from(row.point)];
        }
    }

    points
}

pub(super) struct Minutes {
    rows: Box<[Row]>,
    details: Box<[Details]>,
}

// A row keeps either a measured count or an index into the extra counts. Even when
// every row has losses we never store its peak or its sum twice.
struct Row {
    sum: i64,
    peak: Reading,
    tick: u64,
    run: u32,
    part: u32,
    offset: u16,
    point: u8,
    coverage: Coverage,
    members: u32,
}

enum Coverage {
    Measured,
    Mixed,
    Missing,
}

struct Details {
    evidence: Evidence,
    partial: u64,
    withheld: u64,
}

const _: () = {
    assert!(size_of::<Row>() <= 48);
    assert!(size_of::<Row>() + size_of::<Details>() <= 96);
};

impl Minutes {
    pub(super) fn kept_bytes(&self) -> usize {
        size_of_val(&*self.rows).strict_add(size_of_val(&*self.details))
    }

    pub(super) fn highs_match(&self, valid: impl Fn(Name) -> bool) -> bool {
        self.rows
            .iter()
            .all(|row| row.high().is_none_or(|high| valid(high.name)))
    }

    pub(super) fn read(
        &self,
        readings: Range<usize>,
        taken: Range<usize>,
        mut each: impl FnMut(usize, &AppSummary) -> Result<(), Refusal>,
    ) -> Result<(), Refusal> {
        let rows = &self.rows[readings];
        let first = rows.partition_point(|row| usize::from(row.point) < taken.start);
        let end = rows.partition_point(|row| usize::from(row.point) < taken.end);

        for row in &rows[first..end] {
            each(usize::from(row.point), &row.summary(&self.details))?;
        }

        Ok(())
    }
}

impl Row {
    fn new(point: u8, summary: &AppSummary, details: &mut Vec<Details>) -> Self {
        let (coverage, members) = Self::new_members(summary, details);
        // Missing readings have no peak. Only high() exposes these fields.
        let mut row = Self {
            sum: summary.sum,
            peak: Reading {
                value: 0,
                elapsed: 0,
            },
            tick: 0,
            run: 0,
            part: 0,
            offset: 0,
            point,
            coverage,
            members,
        };

        if let Some(high) = summary.high {
            row.peak = high.reading;
            row.tick = high.name.tick;
            row.run = high.name.run;
            row.part = high.name.part;
            // The period decoder checks each offset against its span before passing it on.
            row.offset = match u16::try_from(high.name.offset) {
                Ok(offset) => offset,
                Err(error) => unreachable!("offset within the hour: {error}"),
            };
        }

        row
    }

    fn new_members(summary: &AppSummary, details: &mut Vec<Details>) -> (Coverage, u32) {
        if summary.high.is_some()
            && !summary.evidence.incomplete()
            && summary.partial == 0
            && summary.withheld == 0
            && let Ok(measured) = u32::try_from(summary.evidence.measured)
        {
            return (Coverage::Measured, measured);
        }

        let index = u32_from_usize(details.len());
        details.push(Details {
            evidence: summary.evidence,
            partial: summary.partial,
            withheld: summary.withheld,
        });
        let coverage = if summary.high.is_some() {
            Coverage::Mixed
        } else {
            Coverage::Missing
        };

        (coverage, index)
    }

    fn high(&self) -> Option<Named> {
        if matches!(self.coverage, Coverage::Missing) {
            return None;
        }

        Some(Named {
            name: Name {
                offset: u32::from(self.offset),
                run: self.run,
                part: self.part,
                tick: self.tick,
            },
            reading: self.peak,
        })
    }

    fn summary(&self, details: &[Details]) -> AppSummary {
        let mut summary = AppSummary {
            sum: self.sum,
            high: self.high(),
            ..AppSummary::default()
        };
        match self.coverage {
            Coverage::Measured => summary.evidence.measured = u64::from(self.members),
            Coverage::Mixed | Coverage::Missing => {
                let counts = &details[usize_from_u32(self.members)];
                summary.evidence = counts.evidence;
                summary.partial = counts.partial;
                summary.withheld = counts.withheld;
            }
        }

        summary
    }
}

fn minute_index(index: usize) -> u8 {
    match u8::try_from(index) {
        Ok(index) => index,
        Err(error) => unreachable!("an hour has sixty minutes: {error}"),
    }
}
