use super::{Level, PLOT_PIXELS_MAX, level_for};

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
    an_hour_on_a_display_of_points_reads_ten_second_spans: HOUR, 284 => Level::TenSeconds;
    six_hours_on_a_display_of_points_read_minute_spans: 6 * HOUR, 284 => Level::Minute;
    thirty_days_on_a_display_of_points_read_hour_spans: 30 * DAY, 284 => Level::Hour;
    a_week_reads_ten_minute_spans: 7 * DAY, OVERVIEW_PIXELS => Level::TenMinutes;
    twenty_days_read_ten_minute_spans: 20 * DAY, OVERVIEW_PIXELS => Level::TenMinutes;
    thirty_days_read_hour_spans: 30 * DAY, OVERVIEW_PIXELS => Level::Hour;
    a_year_reads_hour_spans: 365 * DAY, OVERVIEW_PIXELS => Level::Hour;
    a_span_exactly_one_pixel_wide_is_taken: 600 * u64::from(OVERVIEW_PIXELS), OVERVIEW_PIXELS
        => Level::TenMinutes;
    a_span_a_second_wider_than_a_pixel_is_not: 600 * u64::from(OVERVIEW_PIXELS) - 1,
        OVERVIEW_PIXELS => Level::Minute;
    an_hour_span_exactly_one_pixel_wide_is_taken: 3_600 * u64::from(OVERVIEW_PIXELS),
        OVERVIEW_PIXELS => Level::Hour;
    an_hour_span_a_second_wider_than_a_pixel_is_not: 3_600 * u64::from(OVERVIEW_PIXELS) - 1,
        OVERVIEW_PIXELS => Level::TenMinutes;
    a_range_narrower_than_its_pixels_reads_each_second: 100, OVERVIEW_PIXELS => Level::Second;
    the_widest_range_reads_hour_spans: u64::MAX, 1 => Level::Hour;
    a_plot_wider_than_the_widest_reads_as_the_widest: 10 * u64::from(PLOT_PIXELS_MAX), u32::MAX
        => Level::TenSeconds;
}
