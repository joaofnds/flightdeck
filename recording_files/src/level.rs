//! The levels the recording keeps its readings at, and the rule that picks one for a chart
//! (docs/recording-format.md, Which level a chart reads): the coarsest level whose span is no
//! wider than the time one pixel of the chart covers, so a read decodes about as many points as
//! the chart has pixels, and never fewer.

#[cfg(test)]
mod tests;

/// A level of the recording: each second, or summaries of ten seconds, a minute, ten minutes or
/// an hour. Minute and open files hold the seconds and their ten-second spans, hour files the
/// ten-second and minute spans of an ended hour, and day files the ten-minute and hour spans of an
/// ended day.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Second,
    TenSeconds,
    Minute,
    TenMinutes,
    Hour,
}

impl Level {
    /// Every level, the finest first.
    pub const ALL: [Self; 5] = [
        Self::Second,
        Self::TenSeconds,
        Self::Minute,
        Self::TenMinutes,
        Self::Hour,
    ];

    /// The wall seconds one span of the level covers.
    #[must_use]
    pub const fn span_seconds(self) -> u64 {
        match self {
            Self::Second => 1,
            Self::TenSeconds => 10,
            Self::Minute => 60,
            Self::TenMinutes => 600,
            Self::Hour => 3_600,
        }
    }
}

/// The widest plot a level is picked for, in device pixels, about fourteen times the 568 of the
/// Overview's plots at the default window. A wider plot reads as one this wide, so a read at the
/// second level covers fewer than 81,920 seconds, about 23 hours of minute files, whatever plot
/// asks.
pub const PLOT_PIXELS_MAX: u32 = 8_192;

/// The level a chart of `range_seconds` drawn over `plot_pixels` pixels reads: the coarsest whose
/// span is no wider than the time one pixel covers, and each second where even a second is wider.
/// A plot wider than `PLOT_PIXELS_MAX` reads as one that wide. A summary keeps its span's first
/// and highest reading, so a peak stays exact at every level.
#[must_use]
pub fn level_for(range_seconds: u64, plot_pixels: u32) -> Level {
    assert!(plot_pixels > 0, "a chart has at least one pixel");
    let plot_pixels = plot_pixels.min(PLOT_PIXELS_MAX);
    let mut chosen = Level::Second;
    for level in Level::ALL {
        // A u64 times a u32 always fits a u128.
        let covered = u128::from(level.span_seconds()).strict_mul(u128::from(plot_pixels));
        if covered <= u128::from(range_seconds) {
            chosen = level;
        }
    }
    chosen
}

const _: () = {
    let mut index = 1;
    while index < Level::ALL.len() {
        let (finer, coarser) = (Level::ALL[index - 1], Level::ALL[index]);
        assert!(finer.span_seconds() < coarser.span_seconds());
        assert!(coarser.span_seconds() % finer.span_seconds() == 0);
        index += 1;
    }
};
