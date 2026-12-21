//! Foundation thermal state and system thermal pressure use independent scales.

use serde_json::Value;

/// Foundation's assessment. A pressure reading cannot stand in for a missing state.
#[must_use]
pub fn thermal_state_text(point: &Value) -> &'static str {
    match point["thermal_state"].as_u64() {
        Some(0) => "Nominal",
        Some(1) => "Fair",
        Some(2) => "Serious",
        Some(3) => "Critical",
        _ => "Unavailable",
    }
}

/// The thermal pressure the collector read at a reading, by macOS's name, or "Unavailable".
#[must_use]
pub fn thermal_pressure_text(point: &Value) -> &'static str {
    thermal_pressure_level_text(point["thermal_pressure"].as_u64())
}

/// macOS's name for the thermal pressure `level`, or "Unavailable" where the collector read none.
#[must_use]
pub fn thermal_pressure_level_text(level: Option<u64>) -> &'static str {
    level
        .and_then(thermal_pressure_name)
        .unwrap_or("Unavailable")
}

/// macOS's name for a thermal pressure level, as `OSThermalNotification.h` lists them.
#[must_use]
pub fn thermal_pressure_name(level: u64) -> Option<&'static str> {
    match level {
        0 => Some("Nominal"),
        1 => Some("Moderate"),
        2 => Some("Heavy"),
        3 => Some("Trapping"),
        4 => Some("Sleeping"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thermal_pressure_names_follow_the_header() {
        // Goal: each level macOS defines reads by its name and an unknown one by none.
        // Method: every defined level and the first past them.
        let names = [0, 1, 2, 3, 4, 5].map(thermal_pressure_name);

        assert_eq!(
            names,
            [
                Some("Nominal"),
                Some("Moderate"),
                Some("Heavy"),
                Some("Trapping"),
                Some("Sleeping"),
                None
            ]
        );
    }
}
