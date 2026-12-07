//! A chart of a range longer than sixteen minutes draws its older readings ten seconds apart and
//! its newer ones each second. Where the two meet, its line runs on, and its timeline has no
//! blank cell, unless a tick was missed there. The page draws its charts from the selection the
//! session writes, or from the store's View when it follows the Mac.
use std::rc::Rc;

use viewer::store::MachineSecond;

use crate::charts::drawn_curves::{self, TEN_SECOND_POINTS_WIDTH, run_on_across};
use crate::data::Panel;
use crate::live_store_fixtures::{
    levels, older_tail_and_chart_seconds, overview_panels, reading_at, selection, view,
};

/// The first second of the full-detail readings, where the older tail's last ten seconds end.
const SEAM: u64 = 10_000;

/// The newest second of a context whose charts start `charted_seconds_before_the_seam` seconds
/// before `SEAM`.
fn last_second(charted_seconds_before_the_seam: u64) -> u64 {
    SEAM + viewer::CHARTED_SECONDS - 1 - charted_seconds_before_the_seam
}

/// A reading in each second from thirty seconds before `SEAM` to `last`, except `missed`.
fn readings_across_the_seam(last: u64, missed: Option<u64>) -> Vec<MachineSecond> {
    (SEAM - 30..=last)
        .filter(|second| Some(*second) != missed)
        .map(|second| reading_at(second, 1))
        .collect()
}

/// The Overview's charts of the selection the session writes of `readings`, whose older tail
/// stops at `SEAM`.
fn session_panels(readings: &[MachineSecond]) -> Vec<Rc<Panel>> {
    let last = readings.last().unwrap().wall_ns / 1_000_000_000;
    assert_eq!(viewer::tail_limit_second(last), SEAM);
    let (older, recent) = older_tail_and_chart_seconds(readings);
    let selection = crate::live_store_fixtures::selection_of_json(&selection(&older, &recent));

    crate::live_projection::panels("overview", &selection, None).unwrap()
}

/// The Overview's charts the store draws of a View that holds `readings` in its live span.
fn held_panels(readings: &[MachineSecond]) -> Vec<Rc<Panel>> {
    overview_panels(&view(1, &[], readings), levels().as_ref()).unwrap()
}

/// The seconds of the readings each unbroken curve of the CPU chart's first line stands for.
fn cpu_curves(panels: &[Rc<Panel>]) -> Vec<Vec<u64>> {
    let cpu = panels.iter().find(|panel| panel.id == "live-cpu").unwrap();

    drawn_curves::seconds(cpu, &cpu.lines[0].name, TEN_SECOND_POINTS_WIDTH)
}

/// The seconds from thirty before `SEAM` to ten after it that the memory pressure timeline of
/// `panels` leaves blank.
fn blank_pressure_seconds(panels: &[Rc<Panel>]) -> Vec<u64> {
    let pressure = panels
        .iter()
        .find(|panel| panel.id == "live-memory-pressure")
        .unwrap();
    let first = pressure.window.unwrap().first;

    (SEAM - 30..SEAM + 10)
        .filter(|second| {
            let cell = usize::try_from(second - first).unwrap();
            pressure.lines[0].values[cell].is_none()
        })
        .collect()
}

macro_rules! seam_cases {
    ($($name:ident, $charted_seconds_before_the_seam:expr;)*) => {$(
        mod $name {
            use super::*;

            #[test]
            fn the_session_draws_a_line_that_runs_on_across_the_seam() {
                // Goal: a line runs on from the older tail into the full-detail readings,
                // wherever the charts' first full-detail second falls in its ten seconds.
                // Method: a reading each second across the seam, drawn from the selection the
                // session writes, and the CPU curve that holds an older reading.
                let last = last_second($charted_seconds_before_the_seam);
                let readings = readings_across_the_seam(last, None);

                let curves = cpu_curves(&session_panels(&readings));

                assert!(run_on_across(&curves, SEAM), "{curves:?}");
            }

            #[test]
            fn the_store_draws_a_line_that_runs_on_across_the_seam() {
                // Goal: as the session's charts, the charts the store draws. Method: the same
                // readings in the store's View.
                let last = last_second($charted_seconds_before_the_seam);
                let readings = readings_across_the_seam(last, None);

                let curves = cpu_curves(&held_panels(&readings));

                assert!(run_on_across(&curves, SEAM), "{curves:?}");
            }

            #[test]
            fn the_session_draws_a_timeline_with_no_blank_cell_at_the_seam() {
                // Goal: a state chart fills every second across the seam. Method: a reading each
                // second across the seam, drawn from the selection the session writes, and the
                // memory pressure cells there.
                let last = last_second($charted_seconds_before_the_seam);
                let readings = readings_across_the_seam(last, None);

                let blank = blank_pressure_seconds(&session_panels(&readings));

                assert_eq!(blank, Vec::<u64>::new());
            }

            #[test]
            fn the_store_draws_a_timeline_with_no_blank_cell_at_the_seam() {
                // Goal: as the session's state chart, the store's. Method: the same readings in
                // the store's View.
                let last = last_second($charted_seconds_before_the_seam);
                let readings = readings_across_the_seam(last, None);

                let blank = blank_pressure_seconds(&held_panels(&readings));

                assert_eq!(blank, Vec::<u64>::new());
            }
        }
    )*};
}

seam_cases! {
    charted_from_the_seam, 0;
    charted_from_a_second_before_the_seam, 1;
    charted_from_five_seconds_before_the_seam, 5;
    charted_from_nine_seconds_before_the_seam, 9;
}

#[test]
fn the_session_breaks_its_line_at_a_tick_missed_at_the_seam() {
    // Goal: the line still says where a reading is missing at the seam. Method: readings across
    // the seam but at the seam's own second, drawn from the selection the session writes.
    let readings = readings_across_the_seam(last_second(5), Some(SEAM));

    let curves = cpu_curves(&session_panels(&readings));

    assert!(!run_on_across(&curves, SEAM), "{curves:?}");
}

#[test]
fn the_store_breaks_its_line_at_a_tick_missed_at_the_seam() {
    // Goal: as the session's line, the store's. Method: the same readings in the store's View.
    let readings = readings_across_the_seam(last_second(5), Some(SEAM));

    let curves = cpu_curves(&held_panels(&readings));

    assert!(!run_on_across(&curves, SEAM), "{curves:?}");
}
