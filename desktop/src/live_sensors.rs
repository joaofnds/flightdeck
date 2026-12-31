//! What every temperature sensor of the Mac read at one second, in words. It draws nothing.
use recording_files::read::{Temperature, Temperatures};

use crate::live_let_go::SENSORS_LET_GO;

/// How long before the second it stands for a list of temperatures may have been read and still
/// count as read at it.
const AGE_NS_MAX: u64 = 1_000_000_000;

/// Which of the sensors a page shows, so a read takes them only for a page that does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SensorsListed {
    None,
    Every,
}

/// What the sensors read, the hottest first, each by the four characters macOS names it by.
pub(crate) fn sensors(survey: &Temperatures) -> impl Iterator<Item = (String, String)> {
    survey.readings.iter().map(|sensor| {
        let reading = match sensor.celsius {
            Some(celsius) if celsius < 0.1 => "<0.1 °C".into(),
            Some(celsius) => format!("{celsius:.1} °C"),
            None => "–".into(),
        };
        (name(sensor), reading)
    })
}

/// When the sensors were read, how many there are and what of them is missing, at the second `when`
/// names, which the recording has let go of where that is `let_go`.
pub(crate) fn sensors_detail(
    survey: Option<&Temperatures>,
    (when, let_go): (&str, bool),
) -> String {
    let Some(survey) = survey else {
        return if let_go { SENSORS_LET_GO } else { "No reading" }.into();
    };
    let count = survey.readings.len();
    let unread = survey.readings.iter();
    let unread = unread.filter(|sensor| sensor.celsius.is_none()).count();
    let mut said = vec![when.to_owned(), format!("the hottest of {count} first")];
    if unread > 0 {
        said.push(format!("{unread} without a reading"));
    }
    if !survey.complete {
        said.push("some left out".into());
    }
    // Flightdeck 0.6.23 and earlier read the sensors every ten seconds and repeated the list.
    if survey.age_ns > AGE_NS_MAX {
        let seconds = survey.age_ns / 1_000_000_000;
        said.push(format!("read {seconds} s before"));
    }
    said.join(", ")
}

/// The four characters of the sensor's key, or its number where they are not all printable.
fn name(sensor: &Temperature) -> String {
    let bytes = sensor.key.to_be_bytes();
    if bytes.iter().all(u8::is_ascii_graphic) {
        return bytes.map(char::from).into_iter().collect();
    }
    format!("0x{:08X}", sensor.key)
}

#[cfg(test)]
#[path = "live_sensors_tests.rs"]
mod tests;
