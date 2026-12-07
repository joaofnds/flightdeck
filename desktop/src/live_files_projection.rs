//! The Overview's CPU chart drawn from the recording's files, which a test build given `--files`
//! shows in place of the chart its other readings draw.
use std::rc::Rc;

use num_traits::ToPrimitive;
use recording_files::lines::{CpuLevel, Line};
use recording_files::read::{Place, Points};

use super::{
    Coordinates, Domain, LineReach, NANOSECONDS_PER_SECOND, Observations, Panel, PerformanceLevel,
    Reading,
};
use crate::data::MachinePlace;

#[cfg(test)]
#[path = "live_files_projection_tests.rs"]
pub(crate) mod tests;

/// The lines the Overview's CPU chart reads of the files.
pub const FILES_LINES: [Line; 3] = [
    Line::CpuBusy,
    Line::CpuLevelBusy(CpuLevel::Fastest),
    Line::CpuLevelBusy(CpuLevel::Slower),
];

/// The Overview's CPU chart of `points`, which hold `FILES_LINES`, following their newest point
/// over the seconds a chart draws in full detail. Its levels are named as the facts of the file
/// that holds the newest point name them.
pub fn overview_cpu_panel(points: &Points) -> Result<Rc<Panel>, String> {
    let levels = points.levels().map(|levels| {
        levels
            .each_ref()
            .map(|level| PerformanceLevel::named(&level.name, level.logical_cpus))
    });
    let specification = super::cpu(levels.as_ref(), super::cpu_level_name);
    let Some(newest) = points.count().checked_sub(1) else {
        return Ok(Rc::new(super::empty_panel(&specification)?));
    };

    let domain = Domain::ending_at(points.place(newest).wall_ns / NANOSECONDS_PER_SECOND, None)?;
    // The points run oldest first, so those before the chart's first second come first.
    let first = (0..points.count())
        .take_while(|&index| points.place(index).wall_ns / NANOSECONDS_PER_SECOND < domain.first)
        .count();
    let drawn = FilesPoints { points, first };
    let coordinates = overview_cpu_panel_coordinates(&drawn, &domain)?;

    let panel = super::panels_panel(&specification, &domain, &drawn, &coordinates)?;
    Ok(Rc::new(panel))
}

/// Where each of `points` sits in `domain`, its segment, numbered from zero and one more at each
/// change of run, since a chart breaks its line only where neighbouring points' segments differ,
/// and the reading it is. The newest point is selected.
fn overview_cpu_panel_coordinates(
    points: &FilesPoints<'_>,
    domain: &Domain,
) -> Result<Coordinates, String> {
    let count = points.count();
    let mut positions = Vec::with_capacity(count);
    let mut segments = Vec::with_capacity(count);
    let mut places = Vec::with_capacity(count);
    let mut segment_count = 0_u64;
    let mut previous: Option<&Place> = None;
    for index in 0..count {
        let place = points.place(index);
        positions.push(domain.position(place.wall_ns)?);
        places.push(overview_cpu_panel_coordinates_place(place));
        if previous.is_none_or(|previous| previous.run != place.run) {
            segment_count += 1;
        }
        segments.push(segment_count - 1);
        previous = Some(place);
    }

    Ok(Coordinates {
        window: crate::chart_axes::TimeWindow {
            first: domain.first,
            span: u64::from(domain.span),
        },
        detail_first: domain.recent_first,
        positions,
        segments,
        places: places.into(),
        selected_index: count.checked_sub(1),
    })
}

/// The reading at `place`, named as the charts name a reading: its boot and run as two words
/// each, the more significant first, and its tick as the run's publication.
fn overview_cpu_panel_coordinates_place(place: &Place) -> MachinePlace {
    MachinePlace {
        boot: overview_cpu_panel_coordinates_place_words(place.boot.to_be_bytes()),
        run: overview_cpu_panel_coordinates_place_words(place.run),
        publication: place.tick,
        wall_ns: place.wall_ns,
    }
}

/// The sixteen bytes `bytes` as two big-endian words, the first eight bytes first.
fn overview_cpu_panel_coordinates_place_words(bytes: [u8; 16]) -> [u64; 2] {
    let (high, low) = bytes.split_at(8);
    [high, low].map(|half| {
        let Ok(half) = <[u8; 8]>::try_from(half) else {
            unreachable!("sixteen bytes split into two halves of eight");
        };
        u64::from_be_bytes(half)
    })
}

/// The points the chart draws: those of `points` from `first`.
struct FilesPoints<'points> {
    points: &'points Points,
    first: usize,
}

impl FilesPoints<'_> {
    fn place(&self, index: usize) -> &Place {
        self.points.place(self.first + index)
    }
}

impl Observations for FilesPoints<'_> {
    fn count(&self) -> usize {
        self.points.count() - self.first
    }

    fn wall_ns(&self, index: usize) -> Result<u64, String> {
        Ok(self.place(index).wall_ns)
    }

    fn value(&self, reading: &Reading, index: usize) -> Result<Option<f32>, String> {
        let line = match (reading.resource, reading.key, reading.channel) {
            (None, "cpu_percent", None) => Line::CpuBusy,
            (None, "cpu_level_percent", Some(0)) => Line::CpuLevelBusy(CpuLevel::Fastest),
            (None, "cpu_level_percent", Some(1)) => Line::CpuLevelBusy(CpuLevel::Slower),
            _ => unreachable!("the CPU chart draws no {} line", reading.key),
        };

        // A share in percent is finite and fits an f32.
        let value = self.points.value(self.first + index, line);
        Ok(value.and_then(|value| value.to_f32()))
    }

    /// Each point stands for its own second alone.
    fn reach(&self, _: &Reading, _: usize) -> Result<Option<LineReach>, String> {
        Ok(None)
    }
}
