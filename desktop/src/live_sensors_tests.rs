use recording_files::read::{Temperature, Temperatures};

use super::{sensors, sensors_detail};
use crate::live_let_go::SENSORS_LET_GO;

fn sensor(key: [u8; 4], celsius: Option<f32>) -> Temperature {
    Temperature {
        key: u32::from_be_bytes(key),
        celsius,
    }
}

fn survey(readings: Vec<Temperature>) -> Temperatures {
    Temperatures {
        age_ns: 0,
        complete: true,
        readings,
    }
}

#[test]
fn each_sensor_reads_by_its_key_and_an_unread_one_shows_no_number() {
    // Goal: a sensor that could not be read never looks like a cold one. Method: name three
    // sensors, one unread and one whose key cannot be printed.
    let survey = survey(vec![
        sensor(*b"TCMz", Some(98.26)),
        sensor(*b"T\0a1", Some(0.04)),
        sensor(*b"Tp01", None),
    ]);

    let read: Vec<_> = sensors(&survey).collect();
    let read: Vec<_> = read
        .iter()
        .map(|(name, reading)| (name.as_str(), reading.as_str()))
        .collect();
    assert_eq!(
        read,
        [
            ("TCMz", "98.3 °C"),
            ("0x54006131", "<0.1 °C"),
            ("Tp01", "–"),
        ]
    );
}

#[test]
fn the_heading_says_what_is_missing_from_the_list() {
    // Goal: a list that is short, partly unread or read earlier says so. Method: describe a whole
    // list, then one with each fault, then none at all.
    let whole = survey(vec![
        sensor(*b"TCMz", Some(98.0)),
        sensor(*b"Tp01", Some(60.0)),
    ]);
    assert_eq!(
        sensors_detail(Some(&whole), ("now", false)),
        "now, the hottest of 2 first"
    );

    let mut faulty = survey(vec![sensor(*b"TCMz", Some(98.0)), sensor(*b"Tp01", None)]);
    faulty.complete = false;
    faulty.age_ns = 8_400_000_000;
    assert_eq!(
        sensors_detail(Some(&faulty), ("at the end", false)),
        "at the end, the hottest of 2 first, 1 without a reading, some left out, read 8 s before"
    );
    assert_eq!(sensors_detail(None, ("now", false)), "No reading");
    assert_eq!(sensors_detail(None, ("now", true)), SENSORS_LET_GO);
}
