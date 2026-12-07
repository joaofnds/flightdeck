use std::time::Duration;

use serde_json::json;

use super::{DRAWS_MAX, FilesTiming, FilesTimings};

#[test]
fn reports_a_drawn_second_with_its_append_and_its_draw() {
    // Goal: a reader of a timed run's report learns, for each second the chart drew, how long
    // after its tick it was appended and how long after the append it was drawn.
    // Method: record one drawn second and read the report.
    let mut timings = FilesTimings::new();

    timings.push(FilesTiming {
        second: 999,
        append: Some(Duration::from_micros(250_500)),
        draw: Some(Duration::from_micros(12_250)),
    });

    assert_eq!(
        timings.report(),
        json!({"count":1,"latest":[{"second":999,"append_ms":250.5,"draw_ms":12.25}]})
    );
}

#[test]
fn reports_a_second_no_watch_saw_appended_without_its_times() {
    // Goal: a second a tick drew before the watch saw it does not pass for a fast one.
    // Method: record a drawn second with no times and read the report.
    let mut timings = FilesTimings::new();

    timings.push(FilesTiming {
        second: 999,
        append: None,
        draw: None,
    });

    assert_eq!(
        timings.report(),
        json!({"count":1,"latest":[{"second":999,"append_ms":null,"draw_ms":null}]})
    );
}

#[test]
fn reports_the_latest_drawn_seconds_oldest_first_and_counts_every_one() {
    // Goal: the report stays bounded and still tells a reader how many drawn seconds it dropped.
    // Method: record one drawn second more than the report keeps, then read its first and last.
    let mut timings = FilesTimings::new();
    let draws = u64::try_from(DRAWS_MAX).unwrap() + 1;

    for second in 1..=draws {
        timings.push(FilesTiming {
            second,
            append: None,
            draw: None,
        });
    }

    let report = timings.report();
    assert_eq!(report["count"], draws);
    assert_eq!(report["latest"].as_array().unwrap().len(), DRAWS_MAX);
    assert_eq!(report["latest"][0]["second"], 2);
    assert_eq!(report["latest"][DRAWS_MAX - 1]["second"], draws);
}
