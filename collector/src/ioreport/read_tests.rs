use super::*;
use crate::allocator_count::allocator_calls_in;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Failure {
    NullSample,
    MissingChannels,
    InvalidChannels,
    ChannelLimit,
    CoreLimit,
    ChannelsChanged,
    StatesChanged,
    NegativeResidency,
    NanosecondsOverflow,
    NegativeEnergy,
    EnergyOverflow,
}

pub(crate) struct Samples {
    answers: [Option<Owned>; 4],
    selected: usize,
}

impl Samples {
    pub(crate) fn sample(&self) -> CFTypeRef {
        self.answers[self.selected]
            .as_ref()
            .map_or(ptr::null(), |sample| unsafe { CFRetain(sample.0) })
    }
}

pub(crate) fn fixture(failure: Option<Failure>) -> IOReport {
    let mut answers = std::array::from_fn(|index| Some(one_core_sample(index)));
    let timebase = match failure {
        Some(Failure::NanosecondsOverflow) => Timebase::OVERFLOWING_TICKS,
        _ => Timebase::NANOSECOND_TICKS,
    };
    if matches!(failure, Some(Failure::EnergyOverflow)) {
        for sample in answers.iter().flatten() {
            with_unit(first_channel(sample, Kind::GPUEnergy), UNIT_UJ);
        }
    }
    let mut reader = Reader::new(timebase, 1).unwrap();
    reader.learn(answers[0].as_ref().unwrap()).unwrap();
    if let Some(failure) = failure {
        damage_sample(&mut answers[1], failure);
    }
    IOReport {
        valid: false,
        subscription: Subscription::Fixture(Samples {
            answers,
            selected: 0,
        }),
        reader,
    }
}

fn one_core_sample(sequence: usize) -> Owned {
    let sample = m5_pro_sample();
    let channels = ChannelsKey::new().unwrap().channels_of(&sample).unwrap();
    for index in (3..unsafe { CFArrayGetCount(channels) }).rev() {
        assert!(
            Kind::of(unsafe { CFArrayGetValueAtIndex(channels, index) }) == Some(Kind::CoreStates)
        );
        unsafe { CFArrayRemoveValueAtIndex(channels, index) };
    }
    for channel in each(channels).unwrap() {
        let value = i64::try_from(sequence).unwrap() * 100;
        if Kind::of(channel) == Some(Kind::GPUEnergy) {
            set_raw(channel, 32, &value.to_ne_bytes());
        } else {
            for index in 0..unsafe { IOReportStateGetCount(channel) } {
                set_raw(
                    channel,
                    usize::try_from(index).unwrap() * 64 + 48,
                    &value.to_ne_bytes(),
                );
            }
        }
    }
    sample
}

// RawElements contains 64-byte IOReport elements. Energy starts at byte 32; a state
// element's residency starts at byte 48. The fixture's native decoder verifies these bytes.
fn set_raw(channel: CFTypeRef, offset: usize, value: &[u8]) {
    unsafe extern "C" {
        fn CFDataGetMutableBytePtr(data: CFTypeRef) -> *mut u8;
    }
    let key = string(c"RawElements").unwrap();
    let raw = unsafe { CFDictionaryGetValue(channel, key.0) };
    assert!(!raw.is_null());
    let size = usize::try_from(unsafe { CFDataGetLength(raw) }).unwrap();
    assert!(offset + value.len() <= size);
    let bytes = unsafe { CFDataGetMutableBytePtr(raw) };
    assert!(!bytes.is_null());
    unsafe { ptr::copy_nonoverlapping(value.as_ptr(), bytes.add(offset), value.len()) };
}

#[test]
fn keeps_the_other_groups_channels_on_a_mac_without_an_energy_model() {
    // Goal: a Mac that lacks a group must still give the channels of the two others.
    // Method: open what is left of the M5 Pro's groups once the Energy Model is taken out.
    let key = ChannelsKey::new().unwrap();

    let kept = open_channels(m5_pro_groups_without(&ENERGY_MODEL), &key).unwrap();

    let kinds: Vec<_> = each(key.channels_of(&kept).unwrap())
        .unwrap()
        .map(Kind::of)
        .collect();
    assert_eq!(kinds.len(), 19);
    assert!(kinds.contains(&Some(Kind::GPUStates)));
    assert!(kinds.contains(&Some(Kind::CoreStates)));
}

#[test]
fn names_the_group_a_mac_lacks() {
    // Goal: a missing group must show in the diagnostics, since its readings stay empty.
    // Method: list the groups with no channel among the M5 Pro's without the Energy Model.
    let key = ChannelsKey::new().unwrap();
    let channels = m5_pro_groups_without(&ENERGY_MODEL);

    let missing = open_channels_missing(key.channels_of(&channels).unwrap()).unwrap();

    assert_eq!(missing, [true, false, false]);
}

#[test]
fn refuses_to_open_where_no_group_has_a_channel() {
    // Goal: a Mac with none of the groups must report an error, not an empty subscription.
    // Method: open a list of channels that holds only those no read takes.
    let key = ChannelsKey::new().unwrap();
    let channels = m5_pro_groups();
    remove_channels(&key, &channels, |channel| Kind::of(channel).is_some());

    let opened = open_channels(channels, &key);

    assert_eq!(opened.err().unwrap().kind(), io::ErrorKind::NotFound);
}

fn m5_pro_groups_without(group: &Group) -> Owned {
    let channels = m5_pro_groups();
    remove_channels(&ChannelsKey::new().unwrap(), &channels, |channel| {
        group.holds(channel)
    });
    channels
}

fn remove_channels(key: &ChannelsKey, from: &Owned, remove: impl Fn(CFTypeRef) -> bool) {
    let channels = key.channels_of(from).unwrap();
    for index in (0..unsafe { CFArrayGetCount(channels) }).rev() {
        if remove(unsafe { CFArrayGetValueAtIndex(channels, index) }) {
            unsafe { CFArrayRemoveValueAtIndex(channels, index) };
        }
    }
}

#[test]
fn assigns_the_same_slots_when_open_sees_cores_backwards() {
    // Goal: a restart must preserve each named core's instance.
    // Method: reverse the entire M5 Pro channel array before learning the slots.
    let mut reader = Reader::new(Timebase::NANOSECOND_TICKS, 18).unwrap();
    let sample = m5_pro_sample();
    let channels = reader.channels_key.channels_of(&sample).unwrap();
    for index in 0..10 {
        unsafe { CFArrayExchangeValuesAtIndices(channels, index, 19 - index) };
    }

    reader.learn(&sample).unwrap();
    reader.read(&sample).unwrap();

    assert_eq!(reader.cores()[0].channel_name(), b"MCPU00");
    assert_eq!(reader.cores()[0].active_ns()[0], 1_475_210_549_364);
    assert_eq!(reader.cores()[17].channel_name(), b"PCPU5");
}

#[test]
fn identifies_the_channels_in_each_reading() {
    // Goal: let the recording preserve which hardware counters it read.
    // Method: compare all three kinds with the M5 Pro's channel legend.
    let mut report = fixture(None);
    report.read().unwrap();

    let reading = report.reading().unwrap();

    assert_eq!(reading.energy_channel.channel_id, 76_202_472_785_753);
    assert_eq!(reading.gpu_channel.channel_id, 306_290_446_408);
    assert_eq!(reading.cores[0].channel.driver_id, 4_294_968_777);
    assert_eq!(reading.cores[0].channel.unit, TICKS_24_MHZ);
}

#[test]
fn refuses_to_convert_24_mhz_ticks_with_a_nanosecond_timebase() {
    // Goal: a mismatched timebase stops state conversion while preserving energy.
    // Method: pass the M5 Pro's 24 MHz counters through a nanosecond timebase.
    let mut reader = learned_from_m5_pro(18);

    reader.check_timebase().unwrap();
    reader.read(&m5_pro_sample()).unwrap();

    assert!(reader.cores()[0].active_ns().is_empty());
    assert!(reader.gpu().active_ns().is_empty());
    assert_eq!(reader.gpu_energy_nj(), Some(54_424_081_490_739));
}

#[test]
fn refuses_to_learn_energy_as_state_time() {
    // Goal: bad GPU time units must leave valid CPU counters available.
    // Method: give the GPU's states microjoules and the cores Mach ticks.
    let mut reader = Reader::new(Timebase::NANOSECOND_TICKS, 18).unwrap();
    let sample = m5_pro_sample();
    for channel in each(reader.channels_key.channels_of(&sample).unwrap()).unwrap() {
        if Kind::of(channel) == Some(Kind::CoreStates) {
            with_unit(channel, MACH_TICKS.cast_signed());
        }
    }
    with_unit(first_channel(&sample, Kind::GPUStates), UNIT_UJ);

    reader.learn(&sample).unwrap();
    reader.check_timebase().unwrap();
    reader.read(&sample).unwrap();

    assert!(reader.gpu().active_ns().is_empty());
    assert_eq!(reader.cores()[0].active_ns().len(), 15);
}

#[test]
fn withholds_only_energy_on_open_with_an_unknown_energy_unit() {
    // Goal: bad energy units leave valid time counters available.
    // Method: replace the energy unit with a time unit in the initial sample.
    let mut reader = Reader::new(Timebase::NANOSECOND_TICKS, 1).unwrap();
    let sample = one_core_sample(1);
    for channel in each(reader.channels_key.channels_of(&sample).unwrap()).unwrap() {
        with_unit(channel, MACH_TICKS.cast_signed());
    }

    reader.learn(&sample).unwrap();
    reader.check_timebase().unwrap();
    reader.read(&sample).unwrap();

    assert_eq!(reader.gpu_energy_nj(), None);
    assert_eq!(reader.cores()[0].active_ns(), [100; 15]);
    assert_eq!(reader.gpu().active_ns(), [100; 15]);
}

#[test]
fn withholds_mislabeled_raw_elements_even_with_the_same_states() {
    // Goal: a payload from another core must never read as MCPU00's time.
    // Method: replace MCPU00's payload with its neighbor's while leaving the legend intact.
    let mut reader = learned_from_m5_pro(18);
    let sample = m5_pro_sample();
    let channels = reader.channels_key.channels_of(&sample).unwrap();
    let core = first_channel(&sample, Kind::CoreStates);
    let neighbor = unsafe { CFArrayGetValueAtIndex(channels, 3) };
    let raw = string(c"RawElements").unwrap();
    let payload = unsafe { CFDictionaryGetValue(neighbor, raw.0) };
    unsafe { CFDictionarySetValue(core, raw.0, payload) };

    let result = reader.read(&sample);

    assert!(result.is_err());
    assert!(reader.cores()[0].active_ns().is_empty());
    assert_eq!(reader.cores()[1].active_ns()[0], 902_006_242_661);
}

#[test]
fn withholds_only_energy_when_its_unit_changes() {
    // Goal: a unit change must leave only energy unavailable.
    // Method: label the energy counter in microjoules after learning nanojoules.
    let mut reader = learned_from_m5_pro(18);
    let sample = m5_pro_sample();
    with_unit(first_channel(&sample, Kind::GPUEnergy), UNIT_UJ);

    let result = reader.read(&sample);

    assert!(result.is_err());
    assert_eq!(reader.gpu_energy_nj(), None);
    assert_eq!(reader.gpu().active_ns().len(), 15);
    assert_eq!(reader.cores()[0].active_ns().len(), 15);
}

#[test]
fn withholds_only_the_core_whose_performance_states_traded_places() {
    // Goal: a changed performance state order must leave other cores available.
    // Method: keep every count fixed and exchange V0P14 and V1P13.
    let mut reader = learned_from_m5_pro(18);
    let sample = m5_pro_sample();
    let core = first_channel(&sample, Kind::CoreStates);
    set_raw(core, 2 * 64 + 32, b"31P1V");
    set_raw(core, 3 * 64 + 32, b"41P0V");

    let result = reader.read(&sample);

    assert!(result.is_err());
    assert!(reader.cores()[0].active_ns().is_empty());
    assert_eq!(reader.cores()[1].active_ns()[0], 902_006_242_661);
    assert_eq!(reader.gpu().active_ns().len(), 15);
}

fn damage_sample(answer: &mut Option<Owned>, failure: Failure) {
    let sample = answer.as_ref().unwrap();
    let key = ChannelsKey::new().unwrap();
    let channels = key.channels_of(sample).unwrap();
    let core = first_channel(sample, Kind::CoreStates);
    let energy = first_channel(sample, Kind::GPUEnergy);
    match failure {
        Failure::NullSample => *answer = None,
        Failure::MissingChannels => {
            *answer = Some(
                Owned::new(
                    unsafe { CFDictionaryCreateMutable(ptr::null(), 0, ptr::null(), ptr::null()) },
                    "empty dictionary",
                )
                .unwrap(),
            );
        }
        Failure::InvalidChannels => unsafe { CFDictionarySetValue(sample.0, key.0.0, core) },
        Failure::ChannelLimit => {
            for _index in 3..=CHANNELS_MAX {
                unsafe { CFArrayAppendValue(channels, core) };
            }
        }
        Failure::CoreLimit => unsafe { CFArrayAppendValue(channels, core) },
        Failure::ChannelsChanged => unsafe { CFArrayRemoveValueAtIndex(channels, 2) },
        Failure::StatesChanged => {
            let raw_key = string(c"LegendChannel").unwrap();
            let gpu = first_channel(sample, Kind::GPUStates);
            let raw = unsafe { CFDictionaryGetValue(gpu, raw_key.0) };
            unsafe { CFDictionarySetValue(core, raw_key.0, raw) };
        }
        Failure::NegativeResidency => set_raw(core, 3 * 64 + 48, &(-1_i64).to_ne_bytes()),
        Failure::NanosecondsOverflow => {
            set_raw(core, 3 * 64 + 48, &i64::MAX.to_ne_bytes());
        }
        Failure::NegativeEnergy => set_raw(energy, 32, &(-1_i64).to_ne_bytes()),
        Failure::EnergyOverflow => set_raw(energy, 32, &i64::MAX.to_ne_bytes()),
    }
}

pub(crate) fn set_read(ioreport: &mut IOReport, sequence: u8) {
    let Subscription::Fixture(samples) = &mut ioreport.subscription else {
        panic!("expected native-answer fixture");
    };
    samples.selected = usize::from(sequence);
}

pub(crate) fn assert_released(ioreport: &IOReport) {
    let Subscription::Fixture(samples) = &ioreport.subscription else {
        panic!("expected native-answer fixture");
    };
    for sample in samples.answers.iter().flatten() {
        assert_eq!(unsafe { CFGetRetainCount(sample.0) }, 1);
    }
}

fn expected(failure: Failure) -> ReadError {
    match failure {
        Failure::NullSample => ReadError::NullSample,
        Failure::MissingChannels => ReadError::MissingChannels,
        Failure::InvalidChannels => ReadError::InvalidChannels,
        Failure::ChannelLimit => ReadError::ChannelLimit(CHANNELS_MAX + 1),
        Failure::CoreLimit => ReadError::CoreLimit(1),
        Failure::ChannelsChanged => ReadError::ChannelsChanged {
            found: [1, 1, 0],
            expected: [1, 1, 1],
        },
        Failure::StatesChanged => ReadError::StatesChanged {
            found: 16,
            expected: 17,
        },
        Failure::NegativeResidency => ReadError::NegativeResidency(-1),
        Failure::NanosecondsOverflow => {
            ReadError::NanosecondsOverflow(u64::try_from(i64::MAX).unwrap())
        }
        Failure::NegativeEnergy => ReadError::NegativeEnergy(-1),
        Failure::EnergyOverflow => ReadError::EnergyOverflow {
            units: u64::try_from(i64::MAX).unwrap(),
            nj_per_unit: 1_000,
        },
    }
}

pub(crate) fn check_failure(failure: Failure) {
    let mut ioreport = fixture(Some(failure));
    assert!(ioreport.reading().is_none());
    ioreport.read().unwrap();
    let storage = ioreport.reader.cores.as_ptr();
    let capacity = ioreport.reader.gpu.active_ns.capacity();
    set_read(&mut ioreport, 1);

    crate::diagnostics::error(format_args!("IOReport diagnostic warm-up"));
    let calls = allocator_calls_in(|| {
        for _attempt in 0..16 {
            let error = ioreport.read().unwrap_err();
            assert_eq!(error, expected(failure));
            crate::diagnostics::error(format_args!("collector: IOReport read failed: {error:?}"));
            match failure {
                Failure::NullSample
                | Failure::MissingChannels
                | Failure::InvalidChannels
                | Failure::ChannelLimit => {
                    assert!(ioreport.reading().is_none());
                }
                Failure::NegativeEnergy | Failure::EnergyOverflow => {
                    let reading = ioreport.reading().unwrap();
                    assert_eq!(reading.gpu_energy_nj, None);
                    assert_eq!(reading.gpu_active_ns, [100; 15]);
                    assert_eq!(reading.cores[0].active_ns(), [100; 15]);
                }
                _ => {
                    let reading = ioreport.reading().unwrap();
                    let gpu_ns = if matches!(failure, Failure::NanosecondsOverflow) {
                        300
                    } else {
                        100
                    };
                    assert_eq!(reading.gpu_energy_nj, Some(100));
                    assert_eq!(reading.gpu_active_ns, [gpu_ns; 15]);
                    assert!(reading.cores[0].active_ns().is_empty());
                }
            }
            assert_released(&ioreport);
        }
    });

    assert_eq!(calls, 0);
    assert_eq!(ioreport.reader.cores.as_ptr(), storage);
    assert_eq!(ioreport.reader.gpu.active_ns.capacity(), capacity);
    set_read(&mut ioreport, 2);
    ioreport.read().unwrap();
    let recovered = match failure {
        Failure::EnergyOverflow => 200_000,
        _ => 200,
    };
    assert_eq!(ioreport.reading().unwrap().gpu_energy_nj, Some(recovered));
    assert_eq!(ioreport.reading().unwrap().cores[0].active_ns().len(), 15);
    assert_released(&ioreport);
    println!("IOReport {failure:?}: repeated_attempts=16 rust_allocator_calls={calls}");
}

macro_rules! failure_test {
    ($name:ident, $failure:ident) => {
        #[test]
        fn $name() {
            // Goal: hide only the failed channels and retain resources.
            // Method: repeat a preloaded bad answer, count Rust allocations, then recover.
            crate::tests::with_diagnostics(
                concat!("ioreport::tests::read_tests::", stringify!($name)),
                || check_failure(Failure::$failure),
            );
        }
    };
}

failure_test!(isolates_null_sample_without_allocating, NullSample);
failure_test!(
    isolates_missing_channels_without_allocating,
    MissingChannels
);
failure_test!(
    isolates_invalid_channels_without_allocating,
    InvalidChannels
);
failure_test!(isolates_channel_limit_without_allocating, ChannelLimit);
failure_test!(isolates_core_limit_without_allocating, CoreLimit);
failure_test!(
    isolates_changed_channels_without_allocating,
    ChannelsChanged
);
failure_test!(isolates_changed_states_without_allocating, StatesChanged);
failure_test!(
    isolates_negative_residency_without_allocating,
    NegativeResidency
);
failure_test!(
    isolates_time_overflow_without_allocating,
    NanosecondsOverflow
);
failure_test!(isolates_negative_energy_without_allocating, NegativeEnergy);
failure_test!(isolates_energy_overflow_without_allocating, EnergyOverflow);

#[test]
fn reports_negative_native_channel_count_without_allocating() {
    // Goal: the native count guard keeps even an impossible CF array count fixed-size.
    // Method: exercise the count validation directly, since CF cannot build a negative array.
    crate::tests::with_diagnostics(
        concat!(
            "ioreport::tests::read_tests::",
            "reports_negative_native_channel_count_without_allocating"
        ),
        check_negative_native_channel_count,
    );
}

pub(crate) fn check_negative_native_channel_count() {
    crate::diagnostics::error(format_args!("IOReport diagnostic warm-up"));
    let calls = allocator_calls_in(|| {
        let error = each_channel_count_check(-1).unwrap_err();
        assert_eq!(error, ReadError::ChannelCount(-1));
        crate::diagnostics::error(format_args!("collector: IOReport read failed: {error:?}"));
    });
    assert_eq!(calls, 0);
}
