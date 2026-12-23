use super::{BATTERY_WATTS_MIN, StateRow, paint_states_runs};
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
    assert_eq!(battery, [Some("In use"), Some("At rest"), Some("Charging")]);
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
fn a_battery_at_rest_reads_a_little_either_way() {
    // Goal: the noise of a full battery is not taken for work. Method: the readings beside the
    // least that counts.
    let under = BATTERY_WATTS_MIN - 0.01;

    assert_eq!(word(StateRow::Battery, -under), Some("At rest"));
    assert_eq!(word(StateRow::Battery, under), Some("At rest"));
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
