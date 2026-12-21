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
    // Goal: a float T key beyond the chip families belongs only in the full sweep.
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

fn tick(smc: &mut Smc, continuous_ns: u64) -> Result<(), ReadError> {
    let mut status = Ok(());
    let batches = smc.begin_read(continuous_ns, &mut status);
    for batch in 0..batches {
        smc.read_batch(batch, &mut status);
    }
    status
}

#[test]
fn the_peaks_follow_each_tick_but_individual_sensors_share_one_sweep_for_ten_ticks() {
    // Goal: hold every sensor at a common time while peaks follow the live chip.
    // Method: heat a core and refuse the extra sensor after the first sweep. Tick a little
    // faster than once a second to exercise the tick limit independently of the clock.
    let mut smc = with_extra_sensor();
    let extra = u32::from_be_bytes(*b"TB0T");
    let core = u32::from_be_bytes(*b"Tp0C");
    let step = 999_000_000;
    tick(&mut smc, 0).unwrap();
    assert_eq!(Some(60.253_124), smc.reading().unwrap().soc_celsius);
    let Some(Controller::Fake(fake)) = &mut smc.controller else {
        panic!("expected native-answer fixture");
    };
    fake.failure = Some((Key(extra), Failure::Refused));
    fake.set_value(Key(core), 80.0_f32.to_ne_bytes());

    let calls = allocator_calls_in(|| {
        for elapsed in 1..10 {
            tick(&mut smc, elapsed * step).unwrap();
            let (age, readings) = smc.temperatures(elapsed * step).unwrap();
            assert_eq!(elapsed * step, age);
            assert_eq!(166, readings.len());
            assert!(readings.contains(&(extra, Some(91.0))));
            assert!(readings.contains(&(core, Some(54.203_125))));
            assert_eq!(Some(80.0), smc.reading().unwrap().soc_celsius);
        }
        assert_eq!(Err(ReadError::Controller(135)), tick(&mut smc, 10 * step));
    });

    assert_eq!(0, calls);
    let (age, readings) = smc.temperatures(10 * step).unwrap();
    assert_eq!(0, age);
    assert!(readings.contains(&(extra, None)));
    assert!(readings.contains(&(core, Some(80.0))));
}

#[test]
fn sleep_or_clock_reversal_forces_the_next_sweep() {
    // Goal: never present a stale or future sweep.
    // Method: simulate ten continuous seconds between ticks, then move the clock backwards.
    let mut smc = with_extra_sensor();
    tick(&mut smc, 100).unwrap();

    for now in [10_000_000_100, 99] {
        assert!(smc.temperatures(now).is_none());
        tick(&mut smc, now).unwrap();
        assert_eq!(0, smc.temperatures(now).unwrap().0);
    }
}

#[test]
fn losing_the_controller_also_loses_the_held_temperatures() {
    // Goal: a previous snapshot cannot sustain a connection after a failed full sweep.
    // Method: make every float unusable and advance to the next scheduled refresh.
    let mut smc = with_extra_sensor();
    tick(&mut smc, 0).unwrap();
    let Some(Controller::Fake(fake)) = &mut smc.controller else {
        panic!("expected native-answer fixture");
    };
    for answer in &mut fake.answers {
        if answer.info.is(FLOAT) {
            answer.bytes[..4].copy_from_slice(&f32::NAN.to_ne_bytes());
        }
    }

    tick(&mut smc, 10_000_000_000).unwrap();

    assert!(smc.reading().is_none());
    assert!(smc.temperatures(10_000_000_000).is_none());
}

#[test]
fn a_controller_with_only_slow_sensors_can_skip_nine_ticks_without_disconnecting() {
    // Goal: a scheduled pause is different from all attempted reads failing.
    // Method: expose only TB0T and make it fail after the first sweep. The connection
    // should survive until the scheduled read actually encounters that failure.
    let mut fake = fake_with_extra_sensor();
    fake.set_type(SYSTEM_POWER, UNSIGNED_8);
    fake.set_value(FAN_COUNT, [0; 4]);
    fake.keys = vec![Key::named(*b"TB0T")];
    fake.set_value(KEY_COUNT, 1_u32.to_be_bytes());
    let mut smc = Smc::open_with(Controller::Fake(fake)).unwrap();
    tick(&mut smc, 0).unwrap();
    let Some(Controller::Fake(fake)) = &mut smc.controller else {
        panic!("expected native-answer fixture");
    };
    fake.failure = Some((Key::named(*b"TB0T"), Failure::Refused));

    for elapsed in 1..10 {
        tick(&mut smc, elapsed).unwrap();
        assert!(!smc.reading().unwrap().read_this_tick);
        let (age, readings) = smc.temperatures(elapsed).unwrap();
        assert_eq!(elapsed, age);
        assert_eq!(&[(u32::from_be_bytes(*b"TB0T"), Some(91.0))], readings);
    }

    assert_eq!(Err(ReadError::Controller(135)), tick(&mut smc, 10));
    assert!(smc.temperatures(10).is_none());
}

#[test]
fn an_unusable_chip_key_cannot_disconnect_a_working_slow_sensor() {
    // Goal: a skipped key stays visible even when the only chip sensor always reports zero.
    // Method: give a fanless controller one usable slow key and one unavailable chip key.
    let mut fake = fake_with_extra_sensor();
    fake.set_type(SYSTEM_POWER, UNSIGNED_8);
    fake.set_value(FAN_COUNT, [0; 4]);
    fake.keys = vec![Key::named(*b"TB0T"), Key::named(*b"TfCB")];
    fake.set_value(KEY_COUNT, 2_u32.to_be_bytes());
    let mut smc = Smc::open_with(Controller::Fake(fake)).unwrap();
    tick(&mut smc, 0).unwrap();

    tick(&mut smc, 1_000_000_000).unwrap();

    let (age, readings) = smc.temperatures(1_000_000_000).unwrap();
    assert_eq!(age, 1_000_000_000);
    assert!(readings.contains(&(u32::from_be_bytes(*b"TB0T"), Some(91.0))));
    assert!(!smc.reading().unwrap().read_this_tick);
}
