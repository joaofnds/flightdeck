use super::*;
use crate::allocator_count::allocator_calls_in;

#[test]
fn losing_the_key_count_preserves_power_and_retries_temperatures() {
    // Goal: a temporary enumeration failure must not look like a chip without sensors.
    // Method: restore #KEY after opening, then check the next scheduled discovery.
    let mut fake = FakeSmc::m5_pro();
    fake.failure = Some((KEY_COUNT, Failure::Native));
    let mut smc = Smc::open_with(Controller::Fake(fake)).unwrap();
    let Some(Controller::Fake(fake)) = &mut smc.controller else {
        panic!("expected native-answer fixture");
    };
    fake.failure = None;
    for _ in 1..60 {
        smc.read().unwrap();
        let reading = smc.reading().unwrap();
        assert!(reading.power_watts.is_some());
        assert!(!reading.enumeration_complete);
        assert_eq!(None, reading.soc_key);
    }
    assert_eq!(0, allocator_calls_in(|| smc.read().unwrap()));
    assert!(smc.reading().unwrap().enumeration_complete);
    assert_eq!(
        Some(u32::from_be_bytes(*b"TCMb")),
        smc.reading().unwrap().soc_key
    );
}

#[test]
fn recovers_missing_power_and_fans_after_sixty_ticks_without_reopening() {
    // Goal: a temporary discovery failure leaves temperatures live and can recover.
    // Method: repair PSTR and FNum after discovery, then count ticks until both return.
    let mut fake = FakeSmc::m5_pro();
    fake.failure = Some((FAN_COUNT, Failure::Refused));
    fake.set_type(SYSTEM_POWER, UNSIGNED_8);
    let mut smc = Smc::open_with(Controller::Fake(fake)).unwrap();
    let Some(Controller::Fake(fake)) = &mut smc.controller else {
        panic!("expected native-answer fixture");
    };
    fake.failure = None;
    fake.set_type(SYSTEM_POWER, FLOAT);

    let calls = allocator_calls_in(|| {
        for _ in 1..60 {
            smc.read_with(|| panic!("reopened a working controller"))
                .unwrap();
            let reading = smc.reading().unwrap();
            assert_eq!(None, reading.power_watts);
            assert_eq!(None, reading.fan_count);
            assert_eq!(Some(u32::from_be_bytes(*b"TCMb")), reading.soc_key);
        }
        smc.read_with(|| panic!("reopened a working controller"))
            .unwrap();
    });

    assert_eq!(0, calls);
    let reading = smc.reading().unwrap();
    assert_eq!(Some(17.233_929), reading.power_watts);
    assert_eq!(Some(2), reading.fan_count);
    assert_eq!([Some(1787.0), Some(1936.0)], reading.fan_rpm);
}

#[test]
fn replaces_a_failed_temperature_with_the_hottest_measured_candidate() {
    // Goal: a failed winner cannot leave a stale value or an apparently complete maximum.
    // Method: refuse Tp0C after one good tick and check the next hottest CPU reading.
    let mut smc = m5_pro();
    smc.read().unwrap();
    assert_eq!(
        Some(u32::from_be_bytes(*b"Tp0C")),
        smc.reading().unwrap().cpu_key
    );
    let Some(Controller::Fake(fake)) = &mut smc.controller else {
        panic!("expected native-answer fixture");
    };
    fake.failure = Some((Key::named(*b"Tp0C"), Failure::Refused));

    let error = smc.read().unwrap_err();

    assert_eq!(ReadError::Controller(135), error);
    let reading = smc.reading().unwrap();
    assert_eq!(Some(u32::from_be_bytes(*b"Tp0O")), reading.cpu_key);
    assert_eq!(Some(53.281_25), reading.cpu_celsius);
    assert_eq!((62, 63), (reading.cpu_measured, reading.cpu_expected));
    assert_eq!((163, 165), (reading.soc_measured, reading.soc_expected));
    assert_eq!((42, 42), (reading.gpu_measured, reading.gpu_expected));
}

#[test]
fn distinguishes_a_failed_fan_count_from_a_fanless_mac() {
    // Goal: a refused count cannot establish that the Mac has no fans.
    // Method: compare a reported zero with a controller refusal for FNum.
    let fanless = FakeSmc::m5_pro().with_value(FAN_COUNT, [0; 4]);
    let mut unknown = FakeSmc::m5_pro();
    unknown.failure = Some((FAN_COUNT, Failure::Refused));
    let mut fanless = Smc::open_with(Controller::Fake(fanless)).unwrap();
    let mut unknown = Smc::open_with(Controller::Fake(unknown)).unwrap();

    fanless.read().unwrap();
    unknown.read().unwrap();

    assert_eq!(Some(0), fanless.reading().unwrap().fan_count);
    assert_eq!(None, unknown.reading().unwrap().fan_count);
    assert!(fanless.reading().unwrap().fan_rpm.is_empty());
    assert!(unknown.reading().unwrap().fan_rpm.is_empty());
}

#[test]
fn reconnects_once_a_minute_and_rediscovers_channels_without_allocating() {
    // Goal: a dead source leaves a gap and recovery uses the new controller's keys.
    // Method: lose the only channel, fail one retry, then reconnect a two-fan Mac.
    let fake = FakeSmc::m5_pro()
        .with_value(KEY_COUNT, [0; 4])
        .with_value(FAN_COUNT, [0; 4]);
    let mut smc = Smc::open_with(Controller::Fake(fake)).unwrap();
    smc.read().unwrap();
    assert!(smc.reading().unwrap().fan_rpm.is_empty());
    let Some(Controller::Fake(fake)) = &mut smc.controller else {
        panic!("expected native-answer fixture");
    };
    fake.failure = Some((SYSTEM_POWER, Failure::Native));
    let replacement = Controller::Fake(FakeSmc::m5_pro());

    assert_eq!(Err(ReadError::Native(-71)), smc.read());
    let calls = allocator_calls_in(|| {
        for _ in 1..60 {
            smc.read_with(|| panic!("retried too soon")).unwrap();
            assert!(smc.reading().is_none());
        }
        let failed = smc.read_with(|| Err(ReadError::Native(-72)));
        assert_eq!(Err(ReadError::Native(-72)), failed);
        for _ in 1..60 {
            smc.read_with(|| panic!("retried too soon")).unwrap();
            assert!(smc.reading().is_none());
        }
        smc.read_with(|| Ok(replacement)).unwrap();
    });

    assert_eq!(0, calls);
    let reading = smc.reading().unwrap();
    assert_eq!([Some(1787.0), Some(1936.0)], reading.fan_rpm);
    assert_eq!(Some(u32::from_be_bytes(*b"TCMb")), reading.soc_key);
}

#[test]
fn keeps_the_second_fan_in_its_slot_if_the_first_has_the_wrong_type() {
    // Goal: a fan that cannot be read at discovery leaves the other channels intact.
    // Method: change the first fan's type before opening the M5 Pro fixture.
    let mut fake = FakeSmc::m5_pro();
    fake.set_type(Key::fan_speed(0), UNSIGNED_8);

    let mut smc = Smc::open_with(Controller::Fake(fake)).unwrap();
    smc.read().unwrap();

    let reading = smc.reading().unwrap();
    assert_eq!([None, Some(1936.0)], reading.fan_rpm);
    assert_eq!(Some(17.233_929), reading.power_watts);
}

#[test]
fn follows_the_hottest_sensor_on_each_read() {
    // Goal: each family follows its hottest sensor as the load moves.
    // Method: heat two different cores after the first reading of the M5 Pro.
    let mut smc = m5_pro();
    smc.read().unwrap();
    let Some(Controller::Fake(fake)) = &mut smc.controller else {
        panic!("expected native-answer fixture");
    };
    fake.set_value(Key::named(*b"Tm00"), 80.0_f32.to_ne_bytes());
    fake.set_value(Key::named(*b"Tg16"), 85.0_f32.to_ne_bytes());

    smc.read().unwrap();

    let reading = smc.reading().unwrap();
    assert_eq!(Some(80.0), reading.cpu_celsius);
    assert_eq!(Some(85.0), reading.gpu_celsius);
    assert_eq!(Some(85.0), reading.soc_celsius);
    assert_eq!(Some(u32::from_be_bytes(*b"Tm00")), reading.cpu_key);
    assert_eq!(Some(u32::from_be_bytes(*b"Tg16")), reading.gpu_key);
    assert_eq!(reading.gpu_key, reading.soc_key);
    assert_eq!((63, 63), (reading.cpu_measured, reading.cpu_expected));
    assert_eq!((42, 42), (reading.gpu_measured, reading.gpu_expected));
    assert_eq!((164, 165), (reading.soc_measured, reading.soc_expected));
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Failure {
    Native,
    Short,
    Missing,
    Refused,
}

impl Failure {
    pub(super) fn answer(self, question: &Message) -> Result<Message, ReadError> {
        let (returned, size, result) = match self {
            Self::Native => (-71, 0, SUCCESS),
            Self::Short => (kernel::KERN_SUCCESS, 1, SUCCESS),
            Self::Missing => (kernel::KERN_SUCCESS, size_of::<Message>(), KEY_NOT_FOUND),
            Self::Refused => (kernel::KERN_SUCCESS, size_of::<Message>(), 135),
        };
        ask_answered(
            question,
            returned,
            size,
            Message {
                result,
                ..Message::default()
            },
        )
    }

    fn expected(self) -> ReadError {
        match self {
            Self::Native => ReadError::Native(-71),
            Self::Short => ReadError::AnswerSize(1),
            Self::Missing => ReadError::MissingKey {
                key: Key::fan_speed(1).0,
                command: READ_BYTES,
                index: 0,
            },
            Self::Refused => ReadError::Controller(135),
        }
    }
}

pub(crate) fn set_read(smc: &mut Smc, sequence: u8, failure: Option<Failure>) {
    let Some(Controller::Fake(fake)) = &mut smc.controller else {
        panic!("expected native-answer fixture");
    };
    fake.failure = failure.map(|error| (Key::fan_speed(1), error));
    for answer in &mut fake.answers {
        if answer.info.is(FLOAT) {
            let value = 10.0 * f32::from(sequence);
            answer.bytes[..4].copy_from_slice(&value.to_ne_bytes());
        }
    }
}

pub(crate) fn check_failure(failure: Failure) {
    let mut smc = m5_pro();
    assert!(smc.reading().is_none());
    smc.read().unwrap();
    let capacity = smc.fan_rpm.capacity();
    let storage = smc.fan_rpm.as_ptr();
    set_read(&mut smc, 1, Some(failure));

    crate::diagnostics::error(format_args!("SMC diagnostic warm-up"));
    let calls = allocator_calls_in(|| {
        for _attempt in 0..16 {
            let error = smc.read().unwrap_err();
            assert_eq!(error, failure.expected());
            crate::diagnostics::error(format_args!("collector: SMC read failed: {error:?}"));
            let reading = smc.reading().unwrap();
            assert_eq!(reading.power_watts, Some(10.0));
            assert_eq!(reading.fan_rpm, [Some(10.0), None]);
            assert_eq!(reading.soc_celsius, Some(10.0));
            assert_eq!(reading.cpu_celsius, Some(10.0));
            assert_eq!(reading.gpu_celsius, Some(10.0));
        }
    });

    assert_eq!(calls, 0);
    assert_eq!(smc.fan_rpm.capacity(), capacity);
    assert_eq!(smc.fan_rpm.as_ptr(), storage);
    set_read(&mut smc, 2, None);
    smc.read().unwrap();
    assert_eq!(
        smc.reading().unwrap().power_watts.unwrap().to_bits(),
        20.0_f32.to_bits()
    );
    println!("SMC {failure:?}: repeated_attempts=16 rust_allocator_calls={calls}");
}

macro_rules! failure_test {
    ($name:ident, $failure:ident) => {
        #[test]
        fn $name() {
            // Goal: a failed fan leaves other channels readable without allocating or reopening.
            // Method: repeat native-answer failures after one success, then read fresh answers.
            crate::tests::with_diagnostics(
                concat!("smc::tests::read_tests::", stringify!($name)),
                || check_failure(Failure::$failure),
            );
        }
    };
}

failure_test!(isolates_native_failure_without_allocating, Native);
failure_test!(isolates_short_answer_without_allocating, Short);
failure_test!(isolates_missing_key_without_allocating, Missing);
failure_test!(isolates_controller_refusal_without_allocating, Refused);

fn fake_with_extra_sensor() -> FakeSmc {
    let mut fake = FakeSmc::m5_pro();
    let mut bytes = [0; MESSAGE_BYTES_SIZE];
    bytes[..4].copy_from_slice(&91.0_f32.to_ne_bytes());
    fake.answers.push(Answer {
        key: Key::named(*b"TB0T"),
        info: FLOAT,
        bytes,
    });
    fake
}

fn with_extra_sensor() -> Smc {
    Smc::open_with(Controller::Fake(fake_with_extra_sensor())).unwrap()
}

#[test]
fn a_temperature_outside_the_chip_is_read_but_cannot_win_a_peak() {
    // Goal: a float T key beyond the chip families is read without counting as the chip's.
    // Method: refuse the extra key, then check the read failed but the chip peak survived.
    let mut smc = with_extra_sensor();
    let Some(Controller::Fake(fake)) = &mut smc.controller else {
        panic!("expected native-answer fixture");
    };
    fake.failure = Some((Key::named(*b"TB0T"), Failure::Refused));

    let status = smc.read();

    assert_eq!(Err(ReadError::Controller(135)), status);
    assert_eq!(Some(60.253_124), smc.reading().unwrap().soc_celsius);
}

#[test]
fn every_sensor_follows_each_tick() {
    // Goal: a second's own temperatures are recorded with it, whether or not a sensor is the
    // chip's, so none stands beside a load that came after it.
    // Method: heat a core and refuse a sensor outside the chip after the first tick, then check
    // both one second later.
    let mut smc = with_extra_sensor();
    let extra = u32::from_be_bytes(*b"TB0T");
    let core = u32::from_be_bytes(*b"Tp0C");
    smc.read().unwrap();
    let first = smc.reading().unwrap().temperatures;
    assert_eq!(166, first.len());
    assert!(first.contains(&(extra, Some(91.0))));
    assert!(first.contains(&(core, Some(54.203_125))));
    let Some(Controller::Fake(fake)) = &mut smc.controller else {
        panic!("expected native-answer fixture");
    };
    fake.failure = Some((Key(extra), Failure::Refused));
    fake.set_value(Key(core), 80.0_f32.to_ne_bytes());

    let calls = allocator_calls_in(|| {
        assert_eq!(Err(ReadError::Controller(135)), smc.read());
    });

    assert_eq!(0, calls);
    let reading = smc.reading().unwrap();
    assert_eq!(166, reading.temperatures.len());
    assert!(reading.temperatures.contains(&(extra, None)));
    assert!(reading.temperatures.contains(&(core, Some(80.0))));
    assert_eq!(Some(80.0), reading.soc_celsius);
}

#[test]
fn losing_the_controller_also_loses_its_temperatures() {
    // Goal: the tick before cannot stand in for a controller that answers nothing usable.
    // Method: make every float unusable after one good tick.
    let mut smc = with_extra_sensor();
    smc.read().unwrap();
    let Some(Controller::Fake(fake)) = &mut smc.controller else {
        panic!("expected native-answer fixture");
    };
    for answer in &mut fake.answers {
        if answer.info.is(FLOAT) {
            answer.bytes[..4].copy_from_slice(&f32::NAN.to_ne_bytes());
        }
    }

    smc.read().unwrap();

    assert!(smc.reading().is_none());
}

#[test]
fn a_sensor_outside_the_chip_keeps_the_controller_connected() {
    // Goal: the controller stays while any sensor answers, though the only chip sensor reports
    // zero.
    // Method: give a fanless controller one usable key outside the chip and one unusable chip
    // key.
    let mut fake = fake_with_extra_sensor();
    fake.set_type(SYSTEM_POWER, UNSIGNED_8);
    fake.set_value(FAN_COUNT, [0; 4]);
    fake.keys = vec![Key::named(*b"TB0T"), Key::named(*b"TfCB")];
    fake.set_value(KEY_COUNT, 2_u32.to_be_bytes());
    let mut smc = Smc::open_with(Controller::Fake(fake)).unwrap();

    smc.read().unwrap();

    let reading = smc.reading().unwrap();
    assert_eq!(None, reading.soc_celsius);
    let read = [
        (u32::from_be_bytes(*b"TB0T"), Some(91.0)),
        (u32::from_be_bytes(*b"TfCB"), None),
    ];
    assert_eq!(read, reading.temperatures);
}

/// An M5 Pro whose SMC also holds what its power adapter gives and what its battery takes.
fn with_power_parts() -> Smc {
    Smc::open_with(Controller::Fake(fake_power_parts())).unwrap()
}

fn fake_power_parts() -> FakeSmc {
    let mut fake = FakeSmc::m5_pro();
    for (key, info) in [(ADAPTER_POWER, FLOAT), (BATTERY_POWER, SIGNED_32)] {
        fake.answers.push(Answer {
            key,
            info,
            bytes: [0; MESSAGE_BYTES_SIZE],
        });
    }
    fake
}

/// What the SMC holds of the Mac's power from one of its updates to the next.
#[derive(Clone, Copy)]
struct PowerUpdate {
    adapter_watts: f32,
    battery_milliwatts: i32,
    total_watts: f32,
}

/// The power a tick reads once the SMC holds `update`.
fn power_after(smc: &mut Smc, update: PowerUpdate) -> Option<f32> {
    let Some(Controller::Fake(fake)) = &mut smc.controller else {
        panic!("expected native-answer fixture");
    };
    fake.set_value(ADAPTER_POWER, update.adapter_watts.to_ne_bytes());
    fake.set_value(BATTERY_POWER, update.battery_milliwatts.to_ne_bytes());
    fake.set_value(SYSTEM_POWER, update.total_watts.to_ne_bytes());

    smc.read().unwrap();
    smc.reading().unwrap().power_watts
}

/// A Mac that draws 40 W while its battery takes 20 more.
const RESTING: PowerUpdate = PowerUpdate {
    adapter_watts: 60.0,
    battery_milliwatts: 20_000,
    total_watts: 40.0,
};

#[test]
fn reads_a_burst_in_the_update_that_brings_it() {
    // Goal: a burst counts for the second it began in, though the SMC's total shows it an update
    // later.
    // Method: hold the update of a burst to 100 W, whose total still reads the 40 W before it.
    let mut smc = with_power_parts();
    power_after(&mut smc, RESTING);

    let power = power_after(
        &mut smc,
        PowerUpdate {
            adapter_watts: 120.0,
            ..RESTING
        },
    );

    assert_eq!(Some(100.0), power);
}

#[test]
fn reads_a_burst_on_battery_in_the_update_that_brings_it() {
    // Goal: a Mac with no adapter reads its draw from what its battery gives, as soon.
    // Method: hold two updates of a Mac whose battery gives 10 W and then 45, each with the total
    // of the update before it.
    let mut smc = with_power_parts();
    power_after(
        &mut smc,
        PowerUpdate {
            adapter_watts: 0.0,
            battery_milliwatts: -10_000,
            total_watts: 12.0,
        },
    );

    let power = power_after(
        &mut smc,
        PowerUpdate {
            adapter_watts: 0.0,
            battery_milliwatts: -45_000,
            total_watts: 10.0,
        },
    );

    assert_eq!(Some(45.0), power);
}

#[test]
fn reads_the_total_while_neither_part_gives_any_power() {
    // Goal: a Mac whose adapter is pulled is never recorded as drawing nothing.
    // Method: hold a full battery beside an adapter that gives 20 W, and then beside none, before
    // the SMC shows what the battery gives instead.
    let mut smc = with_power_parts();
    let full = PowerUpdate {
        adapter_watts: 20.0,
        battery_milliwatts: 0,
        total_watts: 20.0,
    };
    power_after(&mut smc, full);

    let power = power_after(
        &mut smc,
        PowerUpdate {
            adapter_watts: 0.0,
            ..full
        },
    );

    assert_eq!(Some(20.0), power);
}

#[test]
fn reads_no_power_where_neither_the_total_nor_the_parts_give_any() {
    // Goal: the total that counts the moment neither part gave any is a missing reading at most,
    // and the parts' where they already tell what the battery gives.
    // Method: pull the adapter of a full battery and read the total after that moment, beside a
    // battery that gives nothing still and beside one that gives 20 W.
    let power = [0, -20_000].map(|battery_milliwatts| {
        let mut smc = with_power_parts();
        let full = PowerUpdate {
            adapter_watts: 20.0,
            battery_milliwatts: 0,
            total_watts: 20.0,
        };
        let pulled = PowerUpdate {
            adapter_watts: 0.0,
            ..full
        };
        let after = PowerUpdate {
            battery_milliwatts,
            total_watts: 0.0,
            ..pulled
        };
        [full, pulled, after].map(|update| power_after(&mut smc, update))
    });

    let before = [Some(20.0); 2];
    assert_eq!(power.map(|[full, pulled, _]| [full, pulled]), [before; 2]);
    assert_eq!(power.map(|[.., after]| after), [None, Some(20.0)]);
}

#[test]
fn counts_the_battery_as_the_smc_held_it_when_it_updated_the_total() {
    // Goal: a tick that comes after the battery's part changed on its own, between two updates of
    // the total, still reads what the SMC's next total will show.
    // Method: hold the totals of a Mac whose battery took 20 W, then 25, then 32, each a tick
    // sooner than the SMC counted it, and read the last with the adapter at 90 W.
    let mut smc = with_power_parts();
    for (battery_milliwatts, total_watts) in [(20_000, 43.0), (25_000, 41.0)] {
        power_after(
            &mut smc,
            PowerUpdate {
                adapter_watts: 60.0,
                battery_milliwatts,
                total_watts,
            },
        );
    }
    power_after(
        &mut smc,
        PowerUpdate {
            adapter_watts: 70.0,
            battery_milliwatts: 32_000,
            total_watts: 40.0,
        },
    );

    let power = power_after(
        &mut smc,
        PowerUpdate {
            adapter_watts: 90.0,
            battery_milliwatts: 30_000,
            total_watts: 45.0,
        },
    );

    assert_eq!(Some(58.0), power);
}

#[test]
fn finds_the_adapter_and_the_battery_sixty_ticks_after_a_refusal() {
    // Goal: one refused key at the start never leaves the power a second late for good.
    // Method: refuse the adapter's key as the SMC opens, and hold a burst after the next look.
    let mut fake = fake_power_parts();
    fake.failure = Some((ADAPTER_POWER, Failure::Refused));
    let mut smc = Smc::open_with(Controller::Fake(fake)).unwrap();
    let Some(Controller::Fake(fake)) = &mut smc.controller else {
        panic!("expected native-answer fixture");
    };
    fake.failure = None;
    let burst = PowerUpdate {
        adapter_watts: 120.0,
        ..RESTING
    };

    for _ in 1..60 {
        assert_eq!(Some(40.0), power_after(&mut smc, burst));
    }
    power_after(&mut smc, RESTING);

    assert_eq!(Some(100.0), power_after(&mut smc, burst));
}

#[test]
fn reads_the_same_power_again_until_the_smc_updates_it() {
    // Goal: a tick that comes before the SMC's next update reads what the last one read.
    // Method: read the update of a burst twice.
    let mut smc = with_power_parts();
    let burst = PowerUpdate {
        adapter_watts: 120.0,
        ..RESTING
    };
    power_after(&mut smc, RESTING);
    power_after(&mut smc, burst);

    assert_eq!(Some(100.0), power_after(&mut smc, burst));
}

#[test]
fn reads_the_total_where_the_adapter_and_the_battery_do_not_make_it_up() {
    // Goal: a Mac whose total is made of something else keeps the SMC's own total.
    // Method: hold two updates whose total is 5 W over what the adapter gives less what the
    // battery takes.
    let mut smc = with_power_parts();
    let other = PowerUpdate {
        total_watts: 45.0,
        ..RESTING
    };
    power_after(&mut smc, other);

    let power = power_after(
        &mut smc,
        PowerUpdate {
            adapter_watts: 120.0,
            ..other
        },
    );

    assert_eq!(Some(45.0), power);
}

#[test]
fn reads_the_total_while_the_battery_does_not_answer() {
    // Goal: a failed part leaves the Mac's power read, from the SMC's own total.
    // Method: refuse the battery's power after an update that confirmed it.
    let mut smc = with_power_parts();
    power_after(&mut smc, RESTING);
    power_after(&mut smc, RESTING);
    let Some(Controller::Fake(fake)) = &mut smc.controller else {
        panic!("expected native-answer fixture");
    };
    fake.failure = Some((BATTERY_POWER, Failure::Refused));
    fake.set_value(ADAPTER_POWER, 120.0_f32.to_ne_bytes());

    let status = smc.read();

    assert_eq!(Err(ReadError::Controller(135)), status);
    assert_eq!(Some(40.0), smc.reading().unwrap().power_watts);
}
