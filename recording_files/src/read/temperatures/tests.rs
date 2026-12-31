use super::{Points, Temperature, Temperatures};
use crate::directory::tests::Scratch;
use crate::level::Level;
use crate::lifecycle::harness::{Mac, Process, recording_path, second_at};
use crate::lifecycle::{Outcome, no_steps};
use crate::machine::detail::{
    SENSOR_LIST_COMPLETE, TEMPERATURE_AGE_NS, TEMPERATURE_CELSIUS, TEMPERATURE_COUNT,
};
use crate::read::{By, Question, Reader};
use crate::second::{MachineValue, Second, Series};

const START: u64 = 1_796_119_200;
const COOL: u32 = u32::from_be_bytes(*b"TA01");
const HOT: u32 = u32::from_be_bytes(*b"TZ12");
const UNREAD: u32 = u32::from_be_bytes(*b"TC02");

fn value(reading: u16, instance: u32, value: i64) -> MachineValue {
    MachineValue {
        series: Series { reading, instance },
        value,
    }
}

/// What the sensors read in the first test, hottest first, `age_ns` after they were read.
fn survey(age_ns: u64) -> Temperatures {
    let read = |key, celsius| Temperature { key, celsius };
    Temperatures {
        age_ns,
        complete: true,
        readings: vec![
            read(HOT, Some(64.5)),
            read(COOL, Some(30.25)),
            read(UNREAD, None),
        ],
    }
}

#[test]
fn the_same_survey_reaches_a_pick_on_either_side_of_a_seal() {
    // Goal: a pick shows all sensors in temperature order even if the survey began a file ago.
    // Method: warm an ordinary read, then inspect an ended minute and its open successor. Both
    // reads rank the same Apps, as those of a page do, so the second takes them from the first.
    let scratch = Scratch::new("temperatures");
    let path = recording_path(&scratch.0);
    let mut mac = Mac::booted_at(START);
    mac.wait(59);
    let mut process = Process::start(&path, &mac, [1; 16], &mut no_steps).unwrap();
    let mut second = Second::new();
    for tick in 0..=1 {
        second_at(&mut second, &mac, tick, 0);
        second.machine.extend([
            value(SENSOR_LIST_COMPLETE, 0, 1),
            value(TEMPERATURE_CELSIUS, COOL, i64::from(30.25_f32.to_bits())),
            value(TEMPERATURE_CELSIUS, UNREAD, -1),
            value(TEMPERATURE_CELSIUS, HOT, i64::from(64.5_f32.to_bits())),
            value(
                TEMPERATURE_AGE_NS,
                0,
                i64::try_from(tick).unwrap() * 1_000_000_000,
            ),
            value(TEMPERATURE_COUNT, 0, 3),
        ]);
        assert_eq!(process.append(&second), Outcome::Written);
        mac.wait(1);
    }
    process.sealer.pass(&mac.reading(), &mut no_steps).unwrap();
    let mut reader = Reader::new();
    let seconds = START + 119..START + 121;
    let page = || Points::new(&[]).asking(Question::new(By::App, &[0]));
    let mut plain = page();
    reader
        .read_seconds(&path, seconds.clone(), &mut plain)
        .unwrap();
    let mut picked = page().with_temperatures();

    reader
        .read_seconds(&path, seconds.clone(), &mut picked)
        .unwrap();

    assert_eq!(picked.temperatures(0), Some(&survey(0)));
    assert_eq!(picked.temperatures(1), Some(&survey(1_000_000_000)));
    reader
        .read_seconds(&path, seconds.clone(), &mut plain)
        .unwrap();
    assert_eq!(plain.temperatures(0), None);
    reader
        .read_at(&path, seconds, Level::TenSeconds, &mut picked)
        .unwrap();
    assert_eq!(picked.temperatures(0), None);
}

#[test]
fn the_age_limit_includes_exactly_ten_seconds() {
    // Goal: a stale survey cannot appear at the picked second.
    // Method: advance the age a single nanosecond past the limit.
    let mut machine = [
        value(SENSOR_LIST_COMPLETE, 0, 1),
        value(TEMPERATURE_CELSIUS, COOL, i64::from(30.25_f32.to_bits())),
        value(TEMPERATURE_AGE_NS, 0, 10_000_000_000),
        value(TEMPERATURE_COUNT, 0, 1),
    ];
    assert!(Temperatures::read(&machine).is_some());

    machine[2].value += 1;

    assert_eq!(Temperatures::read(&machine), None);
}

#[test]
fn a_missing_age_leaves_no_survey() {
    // Goal: values alone cannot establish that the survey is fresh.
    // Method: omit just the age column.
    let machine = [
        value(SENSOR_LIST_COMPLETE, 0, 1),
        value(TEMPERATURE_CELSIUS, COOL, i64::from(30.25_f32.to_bits())),
        value(TEMPERATURE_COUNT, 0, 1),
    ];

    assert_eq!(Temperatures::read(&machine), None);
}

#[test]
fn a_truncated_list_preserves_surviving_keys_and_marks_the_survey_incomplete() {
    // Goal: successful enumeration alone cannot promise that all sensors fit the tick.
    // Method: retain two keys of three, one with unusable bits.
    let machine = [
        value(SENSOR_LIST_COMPLETE, 0, 1),
        value(TEMPERATURE_CELSIUS, COOL, i64::from(f32::NAN.to_bits())),
        value(TEMPERATURE_CELSIUS, HOT, i64::from(61.5_f32.to_bits())),
        value(TEMPERATURE_AGE_NS, 0, 0),
        value(TEMPERATURE_COUNT, 0, 3),
    ];

    let survey = Temperatures::read(&machine).unwrap();

    assert!(!survey.complete);
    assert_eq!(
        survey.readings,
        [
            Temperature {
                key: HOT,
                celsius: Some(61.5)
            },
            Temperature {
                key: COOL,
                celsius: None
            },
        ]
    );
}

#[test]
fn a_sealed_tick_cannot_give_the_page_an_oversized_sensor_list() {
    // Goal: a forged count cannot admit more keys than fit in one tick.
    // Method: keep the file total within bounds but put all the columns on one tick.
    let count = u32::try_from(crate::bounds::MACHINE_VALUES_PER_SECOND_MAX).unwrap() + 1;
    let mut machine = vec![value(SENSOR_LIST_COMPLETE, 0, 1)];
    machine.extend((0..count).map(|key| value(TEMPERATURE_CELSIUS, key, -1)));
    machine.push(value(TEMPERATURE_AGE_NS, 0, 0));
    machine.push(value(TEMPERATURE_COUNT, 0, i64::from(count)));

    assert!(Temperatures::read(&machine).is_none());
}
