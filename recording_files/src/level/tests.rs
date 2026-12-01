use super::{Level, level_for};

/// The Overview plot's width at the app's default window of 1320 by 900 points, 284 points, in
/// the device pixels of a Retina display.
const OVERVIEW_PIXELS: u32 = 568;
const MINUTE: u64 = 60;
const HOUR: u64 = 3_600;
const DAY: u64 = 86_400;

macro_rules! level_cases {
    ($($name:ident: $range:expr, $pixels:expr => $level:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a chart reads the coarsest level whose span fits in one pixel's time.
                // Method: pick the level for the range and the plot's width.
                assert_eq!(level_for($range, $pixels), $level);
            }
        )*
    };
}

level_cases! {
    sixteen_minutes_read_each_second: 16 * MINUTE, OVERVIEW_PIXELS => Level::Second;
    an_hour_reads_each_second: HOUR, OVERVIEW_PIXELS => Level::Second;
    six_hours_read_ten_second_spans: 6 * HOUR, OVERVIEW_PIXELS => Level::TenSeconds;
    a_day_reads_minute_spans: DAY, OVERVIEW_PIXELS => Level::Minute;
    a_day_on_a_display_of_points_reads_minute_spans: DAY, 284 => Level::Minute;
    a_week_reads_ten_minute_spans: 7 * DAY, OVERVIEW_PIXELS => Level::TenMinutes;
    thirty_days_read_ten_minute_spans: 30 * DAY, OVERVIEW_PIXELS => Level::TenMinutes;
    a_span_exactly_one_pixel_wide_is_taken: 600 * u64::from(OVERVIEW_PIXELS), OVERVIEW_PIXELS
        => Level::TenMinutes;
    a_span_a_second_wider_than_a_pixel_is_not: 600 * u64::from(OVERVIEW_PIXELS) - 1,
        OVERVIEW_PIXELS => Level::Minute;
    a_range_narrower_than_its_pixels_reads_each_second: 100, OVERVIEW_PIXELS => Level::Second;
    the_widest_range_reads_ten_minute_spans: u64::MAX, 1 => Level::TenMinutes;
}

#[test]
fn each_level_s_span_divides_the_next() {
    // Goal: a coarser span is an exact merge of whole finer spans, so a reader can make any
    // level from a finer one.
    // Method: compare each level's span with the next one's.
    for pair in Level::ALL.windows(2) {
        assert_eq!(pair[1].span_seconds() % pair[0].span_seconds(), 0);
    }
}
