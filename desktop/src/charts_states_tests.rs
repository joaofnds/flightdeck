use gpui::px;

use super::{
    BATTERY_WATTS_MIN, CALM, RAISED, Run, StateRow, WORKING, paint_states_names, paint_states_runs,
};
use crate::charts::Inspection;

/// The word `row` shows for a `reading`.
fn word(row: StateRow, reading: f32) -> Option<&'static str> {
    let (word, _) = row.shown(row.state(reading))?;
    Some(word)
}

#[test]
fn a_reading_shows_the_state_it_puts_its_row_in() {
    // Goal: each row says in a word what its reading means. Method: a reading of each state.
    let pressure = [0.0, 1.0, 2.0].map(|level| word(StateRow::MemoryPressure, level));
    let fans = [0.0, 1200.0].map(|speed| word(StateRow::Fans, speed));
    let battery = [-14.0, 0.0, 32.0].map(|watts| word(StateRow::Battery, watts));

    assert_eq!(
        pressure,
        [Some("Normal"), Some("Warning"), Some("Critical")]
    );
    assert_eq!(fans, [Some("Off"), Some("Running")]);
    assert_eq!(
        battery,
        [Some("In use"), Some("Not in use"), Some("Charging")]
    );
}

#[test]
fn the_heat_row_takes_the_names_macos_gives_its_levels() {
    // Goal: the words of the row and of the rest of the app never part. Method: every level.
    for level in 0_u8..=4 {
        let named = crate::live_thermal_pressure::thermal_pressure_name(u64::from(level));
        assert_eq!(word(StateRow::HeatPressure, f32::from(level)), named);
    }
}

#[test]
fn a_level_macos_does_not_name_shows_no_state() {
    // Goal: an unknown level is not taken for a calm one. Method: levels past, below and between.
    for level in [3.0, -1.0, 0.5, f32::NAN] {
        assert_eq!(word(StateRow::MemoryPressure, level), None, "{level}");
    }
}

#[test]
fn a_battery_not_in_use_reads_a_little_either_way() {
    // Goal: the noise of a full battery is not taken for work. Method: the readings beside the
    // least that counts.
    let under = BATTERY_WATTS_MIN - 0.01;

    assert_eq!(word(StateRow::Battery, -under), Some("Not in use"));
    assert_eq!(word(StateRow::Battery, under), Some("Not in use"));
    assert_eq!(word(StateRow::Battery, -BATTERY_WATTS_MIN), Some("In use"));
    assert_eq!(word(StateRow::Battery, BATTERY_WATTS_MIN), Some("Charging"));
}

#[test]
fn a_run_ends_where_a_reading_is_missing() {
    // Goal: a missed second stays empty between two equal states. Method: a gap among equal
    // cells, and cells out of view at each end.
    let calm = Some(0.0);
    let values = [calm, calm, calm, None, calm, Some(1.0), Some(1.0)];
    let view = Inspection {
        lower: 1,
        selected: 5,
        upper: 5,
    };

    let runs = paint_states_runs(&values, view);

    assert_eq!(runs, [(1..3, 0.0), (4..5, 0.0), (5..6, 1.0)]);
}

/// A run from `start` to `end` across the plot, whose word takes forty pixels.
fn run((start, end): (f32, f32), color: u32, word: &'static str) -> Run {
    Run {
        across: px(start)..px(end),
        color,
        word,
        word_width: px(40.0),
    }
}

/// The words of `runs` and where each starts.
fn names(runs: &[Run]) -> Vec<(&'static str, f32)> {
    let names = paint_states_names(runs).into_iter();
    names
        .map(|(word, left, _)| (word, f32::from(left)))
        .collect()
}

#[test]
fn a_short_warning_takes_room_from_the_calm_before_it() {
    // Goal: a second of high pressure in a calm day is found, and no calm one hides it.
    // Method: ask how far back a state may reach after a calm stretch and after a warning.
    let calm = run((0.0, 100.0), CALM, "Nominal");
    let warning = run((0.0, 100.0), RAISED, "Moderate");

    assert_eq!(calm.room_after(RAISED), px(0.0));
    assert_eq!(calm.room_after(WORKING), px(100.0));
    assert_eq!(warning.room_after(CALM), px(100.0));
    assert_eq!(warning.room_after(RAISED), px(100.0));
}

#[test]
fn a_state_too_short_for_its_name_has_it_just_after() {
    // Goal: a short warning says what it is, and nothing after it reads as its name.
    // Method: put one between two calm stretches, first short and then long enough for its name.
    let between = |end: f32| {
        [
            run((0.0, 100.0), CALM, "Nominal"),
            run((100.0, end), RAISED, "Moderate"),
            run((end, 300.0), CALM, "Nominal"),
        ]
    };

    assert_eq!(
        names(&between(110.0)),
        [("Nominal", 8.0), ("Moderate", 118.0)]
    );
    assert_eq!(
        names(&between(160.0)),
        [("Nominal", 8.0), ("Moderate", 108.0), ("Nominal", 168.0)]
    );
}

#[test]
fn a_short_state_without_the_room_after_it_stays_without_a_name() {
    // Goal: a name never runs into another state or over a stretch nobody read.
    // Method: end the row with it, leave a gap after it, and follow it with another warning.
    let short = || run((0.0, 10.0), RAISED, "Moderate");
    let calm = |start| run((start, 200.0), CALM, "Nominal");

    assert_eq!(names(&[short()]), []);
    assert_eq!(names(&[short(), calm(20.0)]), [("Nominal", 28.0)]);
    let raised = run((10.0, 200.0), RAISED, "Heavy");
    assert_eq!(names(&[short(), raised]), [("Heavy", 18.0)]);
    let working = run((0.0, 10.0), WORKING, "Charging");
    assert_eq!(names(&[working, calm(10.0)]), [("Nominal", 18.0)]);
}
