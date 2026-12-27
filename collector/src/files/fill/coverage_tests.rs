use super::*;
use recording_files::bounds::MACHINE_VALUES_PER_SECOND_MAX;
use recording_files::steps::{DISK_TIME_STEP_NS, ENERGY_STEP_NJ, SOME};

fn value(second: &Second, name: &str) -> Option<i64> {
    second
        .machine
        .iter()
        .find(|value| value.series.reading == code(name))
        .map(|value| value.value)
}

#[test]
fn the_count_of_values_lost_survives_a_full_tick() {
    // Goal: a full tick reports every lost reading, including data displaced by the counts.
    // Method: offer 4,097 distinct core states and the row and machine loss counts with the
    // allocator watched. Compare the saved count with the number of submitted states missing.
    let mut second = Second::new();
    let mut machine = MachineValues::new(&mut second, 1);
    let calls = crate::allocator_count::allocator_calls_in(|| {
        for index in 0..=4_096 {
            let instance = index / STATES_MAX * CORE_STATE_STRIDE + index % STATES_MAX; // floors
            machine.push(code("core_state_active_ns"), instance, 1);
        }
        machine.count(code("process_rows_left_out"), 2);
        machine.count(code("coalition_rows_left_out"), 3);
        assert_eq!(machine.finish(None), 9);
    });

    assert_eq!(calls, 0);
    assert_eq!(second.machine.len(), MACHINE_VALUES_PER_SECOND_MAX);
    assert_eq!(value(&second, "machine_values_left_out"), Some(4));
    assert_eq!(value(&second, "process_rows_left_out"), Some(2));
    assert_eq!(value(&second, "coalition_rows_left_out"), Some(3));
}

#[test]
fn loss_counts_only_dropped_events_rows_and_devices() {
    // Goal: a refused process or failed scan cannot inflate the number of values dropped.
    // Method: assign a different bit to each loss count and include unrelated readings.
    let mut second = Second::new();
    let mut machine = MachineValues::new(&mut second, 1);
    machine.count(code("dropped_starts"), 2);
    machine.count(code("dropped_execs"), 4);
    machine.count(code("dropped_exits"), 8);
    machine.count(code("process_rows_left_out"), 16);
    machine.count(code("coalition_rows_left_out"), 32);
    machine.count(code("interfaces_left_out"), 64);
    machine.count(code("disks_left_out"), 128);
    machine.count(code("processes_refused"), 256);
    machine.count(code("processes_gone"), 512);
    machine.count(code("interfaces_seen"), 1024);
    machine.count(code("disks_scan_state"), 1);

    assert_eq!(machine.finish(None), 254);
}

#[test]
fn journal_progress_counts_stream_losses_and_preserves_sample_omissions() {
    // Omit 70 events from the sample. Lose seven from the stream and two
    // process rows. Only the nine unavailable readings belong in progress.
    let mut second = Second::new();
    let mut machine = MachineValues::new(&mut second, 1);
    machine.count(code("dropped_starts"), 10);
    machine.count(code("dropped_execs"), 20);
    machine.count(code("dropped_exits"), 40);
    machine.count(code("process_rows_left_out"), 2);
    let stream = crate::tracker::stream::Interval {
        before: 0,
        through: 100,
        dropped_starts: 1,
        dropped_execs: 2,
        dropped_exits: 4,
    };

    assert_eq!(machine.finish(Some(&stream)), 9);
    assert_eq!(value(&second, "dropped_starts"), Some(10));
    assert_eq!(value(&second, "dropped_execs"), Some(20));
    assert_eq!(value(&second, "dropped_exits"), Some(40));
}

#[test]
fn loss_never_wraps_to_a_small_count() {
    // Goal: a supervisor still sees a loss when the total exceeds its counter.
    // Method: combine the largest event count with a dropped row.
    let mut second = Second::new();
    let mut machine = MachineValues::new(&mut second, 1);
    machine.count(code("dropped_starts"), u64::MAX);
    machine.count(code("process_rows_left_out"), 1);

    assert_eq!(machine.finish(None), u64::MAX);
}

#[test]
fn the_latest_tick_replaces_the_previous_loss_count() {
    // Goal: a supervisor adding each tick's losses counts a lost value exactly once.
    // Method: follow a gauge too large to record with a representable one.
    let timebase = crate::clock::Timebase::read().unwrap();
    let mut collector = Collector::new(timebase, std::time::Duration::ZERO).unwrap();
    let mut fill = SecondFill::new(&collector, crate::processes::own_pid().unwrap());
    let mut second = Second::new();
    assert_eq!(fill.lost_values(), 0);
    for (tick, files, expected) in [(0, u64::MAX, 1), (1, 10, 0)] {
        collector.system.reading.open_files = Some(files);
        let times = crate::recording::observation_times(timebase).unwrap();
        fill.fill(&mut second, &collector, tick, &times, |_| unreachable!());
        assert_eq!(fill.lost_values(), expected);
    }
}

fn fill() -> SecondFill {
    SecondFill::with_room(
        Room {
            cpus: 1,
            coalitions: 1,
            processes: 1,
        },
        1,
    )
}

#[test]
fn the_257th_disk_is_counted_even_in_a_full_tick() {
    // Goal: a complete scan of a new disk must still say the run ran out of disk identities.
    // Method: introduce 256 disks over sixteen ticks. Follow with the last known disk and a
    // new disk on a tick whose core states already fill the machine buffer.
    use crate::disks::{DiskSnapshot, ScanState};

    let mut fill = fill();
    let mut second = Second::new();
    let mut disks = DiskSnapshot {
        state: ScanState::Complete,
        count: crate::disks::DISKS_MAX,
        ..DiskSnapshot::default()
    };
    for tick in 0..16 {
        for (index, disk) in disks.records.iter_mut().enumerate() {
            disk.driver_id = tick * 16 + u64::from(u32_of(index)) + 1;
        }
        second.clear();
        let mut machine = MachineValues::new(&mut second, tick);
        fill.fill_machine_disks(&mut machine, &disks);
    }

    second.clear();
    disks.count = 2;
    disks.records[0].driver_id = 256;
    disks.records[1].driver_id = 257;
    let mut machine = MachineValues::new(&mut second, 16);
    for index in 0..4_096 {
        let instance = index / STATES_MAX * CORE_STATE_STRIDE + index % STATES_MAX; // floors
        machine.push(code("core_state_active_ns"), instance, 1);
    }
    fill.fill_machine_disks(&mut machine, &disks);
    machine.finish(None);

    assert_eq!(value(&second, "disks_left_out"), Some(1));
    assert_eq!(value(&second, "disks_scan_state"), Some(0));
    assert_eq!(value(&second, "machine_values_left_out"), Some(4));
}

#[test]
fn a_disk_s_time_counts_what_the_second_before_left_out() {
    // Goal: a disk's time is kept to a microsecond, a tick's change making up what the one before
    // left out (docs/recording-format.md, Steps).
    // Method: read one disk at four ticks, its read time moving by parts of a microsecond.
    use crate::disks::{DiskReading, DiskSnapshot, ScanState};

    let mut fill = fill();
    let mut disks = DiskSnapshot {
        state: ScanState::Complete,
        count: 1,
        ..DiskSnapshot::default()
    };

    let changes = [(0, 1_600), (1, 2_300), (2, 2_900), (3, 3_000)].map(|(tick, read_time_ns)| {
        disks.records[0] = DiskReading {
            driver_id: 1,
            media_id: 2,
            read_time_ns: Some(read_time_ns),
            ..DiskReading::default()
        };
        let mut second = Second::new();
        let mut machine = MachineValues::new(&mut second, tick);
        fill.fill_machine_disks(&mut machine, &disks);
        value(&second, "disk_read_ns")
    });

    assert_eq!(
        changes,
        [
            None,
            Some(DISK_TIME_STEP_NS),
            Some(SOME),
            Some(DISK_TIME_STEP_NS)
        ]
    );
}

#[test]
fn a_reset_interface_still_counts_towards_the_expected_changes() {
    // Goal: a counter reset leaves a missing change. A separate counter that stayed still
    // remains a measured zero.
    // Method: read one interface twice. Reset only its received bytes, then compare the
    // number of current interfaces with the received and sent changes.
    use crate::interfaces::{IFNAMSIZ, Interface, Name};

    let mut name = [0; IFNAMSIZ];
    name[..3].copy_from_slice(b"en0");
    let mut interface = Interface {
        index: 1,
        name: Name::from_bytes(name, 3).unwrap(),
        received_bytes: 10,
        sent_bytes: 20,
        received_packets: 1,
        sent_packets: 2,
        receive_errors: 0,
        send_errors: 0,
        receive_drops: 0,
    };
    let mut fill = fill();
    let mut second = Second::new();
    let mut baseline = MachineValues::new(&mut second, 0);
    fill.fill_machine_interfaces(&mut baseline, &[interface]);

    second.clear();
    interface.received_bytes = 0;
    let mut machine = MachineValues::new(&mut second, 1);
    fill.fill_machine_interfaces(&mut machine, &[interface]);
    machine.finish(None);

    assert_eq!(value(&second, "interface_received_bytes"), None);
    assert_eq!(value(&second, "interface_sent_bytes"), Some(0));
    assert_eq!(value(&second, "interfaces_left_out"), Some(0));
    assert_eq!(value(&second, "interfaces_seen"), Some(1));
}

#[test]
fn an_unrepresentable_change_is_counted_as_lost_but_a_reset_is_not() {
    // Goal: a counter change too large for a file is a lost value. An absent baseline and a
    // reset have no change to lose.
    // Method: offer three interface changes with these conditions, then inspect the loss count.
    let mut second = Second::new();
    let mut machine = MachineValues::new(&mut second, 1);
    let received = code("interface_received_bytes");

    machine.counter(received, 0, Some(0), u64::MAX);
    machine.counter(received, 1, None, 50);
    machine.counter(received, 2, Some(50), 0);
    machine.finish(None);

    assert_eq!(value(&second, "interface_received_bytes"), None);
    assert_eq!(value(&second, "machine_values_left_out"), Some(1));
}

fn detail_value(second: &Second, reading: u16, instance: u32) -> Option<i64> {
    second
        .machine
        .iter()
        .find(|value| value.series == Series { reading, instance })
        .map(|value| value.value)
}

#[test]
fn gpu_statistics_keep_independent_gauges_and_identity_on_the_first_tick() {
    // Look up distinct values by registry key, so swapping two fields changes
    // the recorded readings. Include both zero and an invalid percentage.
    let counts = crate::gpu_memory::statistic_keys(|key| {
        Ok(Some(match key {
            "In use system memory" => 300,
            "Alloc system memory" => 401,
            "Device Utilization %" => 100,
            "Renderer Utilization %" => 101,
            "Tiler Utilization %" => 0,
            "recoveryCount" => 5,
            "lastRecoveryTime" => 123_456_789,
            "In use system memory (driver)" => 80,
            "Allocated PB Size" => 81,
            "SplitSceneCount" => 9,
            "TiledSceneBytes" => 253,
            _ => panic!("unexpected key {key}"),
        }))
    })
    .unwrap();
    let mut second = Second::new();
    let mut machine = MachineValues::new(&mut second, 0);
    let reading = crate::system::SystemReading {
        gpu_memory: Some(crate::gpu_memory::GpuMemoryReading::from_counts(
            987, &counts,
        )),
        ..Default::default()
    };

    let calls = crate::allocator_count::allocator_calls_in(|| {
        fill_machine_system(&mut machine, &reading);
    });

    assert_eq!(calls, 0);
    assert_eq!(detail_value(&second, detail::GPU_REGISTRY_ID, 0), Some(987));
    assert_eq!(value(&second, "gpu_memory_in_use_bytes"), Some(300));
    assert_eq!(value(&second, "gpu_memory_allocated_bytes"), Some(401));
    assert_eq!(value(&second, "gpu_device_percent"), Some(100));
    assert_eq!(value(&second, "gpu_renderer_percent"), None);
    assert_eq!(value(&second, "gpu_tiler_percent"), Some(0));
    assert_eq!(value(&second, "gpu_recovery_count"), Some(5));
    assert_eq!(value(&second, "gpu_last_recovery_time"), Some(123_456_789));
    assert_eq!(value(&second, "gpu_driver_in_use_bytes"), Some(80));
    assert_eq!(value(&second, "gpu_allocated_pb_size"), Some(81));
    assert_eq!(value(&second, "gpu_split_scene_count"), Some(9));
    assert_eq!(value(&second, "gpu_tiled_scene_bytes"), Some(253));
}

#[test]
fn gpu_statistics_keep_the_renderer_when_other_percentages_are_invalid_and_memory_is_missing() {
    // Omit both memory fields and give only the renderer a valid utilization.
    let mut second = Second::new();
    let mut machine = MachineValues::new(&mut second, 1);
    let reading = crate::system::SystemReading {
        gpu_memory: Some(crate::gpu_memory::GpuMemoryReading::from_counts(
            988,
            &[
                None,
                None,
                Some(101),
                Some(42),
                Some(101),
                None,
                None,
                None,
                None,
                None,
                None,
            ],
        )),
        ..Default::default()
    };

    fill_machine_system(&mut machine, &reading);

    assert_eq!(detail_value(&second, detail::GPU_REGISTRY_ID, 0), Some(988));
    assert_eq!(value(&second, "gpu_renderer_percent"), Some(42));
    assert_eq!(second.machine.len(), 2);
}

#[test]
fn assigning_a_clock_needs_the_expected_cores_in_both_groups() {
    // Goal: never average a faster core into the slower group if a channel was absent at open.
    // Method: remove the first channel, swap the groups and supply an unknown family.
    let names = [b"MCPU00".as_slice(), b"MCPU01", b"PCPU0"];
    assert!(core_order([1, 2], names.into_iter()));
    assert!(!core_order([1, 2], names[1..].iter().copied()));
    assert!(!core_order([1, 2], names.into_iter().rev()));
    assert!(!core_order(
        [1, 2],
        [names[0], names[1], b"XCPU0"].into_iter()
    ));
}

#[test]
fn a_change_needs_two_consecutive_observed_levels() {
    // Goal: a first observation or a gap never supplies a transition.
    // Method: change level, hold it, miss a reading and skip a tick before cooling.
    let mut previous = None;
    for (level, adjacent, event) in [
        (Some(0), false, None),
        (Some(1), true, Some(1)),
        (Some(1), true, None),
        (None, true, None),
        (Some(2), true, None),
        (Some(3), false, None),
        (Some(0), true, Some(0)),
    ] {
        let mut second = Second::new();
        second.tick.elapsed_ns = adjacent.then_some(1_000_000_000);
        let mut machine = MachineValues::new(&mut second, 1);
        machine.level(
            code("thermal_state"),
            detail::THERMAL_STATE_CHANGED,
            &mut previous,
            level,
        );
        assert_eq!(
            detail_value(&second, code("thermal_state"), 0),
            level.map(i64::from)
        );
        assert_eq!(
            detail_value(&second, detail::THERMAL_STATE_CHANGED, 0),
            event
        );
    }
}

#[test]
fn losing_energy_does_not_break_residency_or_bridge_the_gap() {
    // Goal: an energy channel needs its own baseline even if GPU state times never stopped.
    // Method: miss the second energy sample and check every delta through recovery.
    let mut fill = fill();
    let (energy_step, time_step) = (ENERGY_STEP_NJ.cast_unsigned(), TIME_STEP_NS.cast_unsigned());
    for (tick, energy, expected) in [
        (0, Some(3), None),
        (1, None, None),
        (2, Some(20), None),
        (3, Some(25), Some(5 * ENERGY_STEP_NJ)),
    ] {
        let mut second = Second::new();
        let mut machine = MachineValues::new(&mut second, tick);
        let reading = crate::ioreport::IOReportReadings {
            energy_channel: crate::ioreport::ChannelIdentity {
                driver_id: 8,
                channel_id: 9,
                unit: 10,
            },
            gpu_channel: crate::ioreport::ChannelIdentity {
                driver_id: 11,
                channel_id: 12,
                unit: 13,
            },
            gpu_energy_nj: energy.map(|steps| steps * energy_step),
            gpu_active_ns: &[tick * 15 * time_step],
            cores: &[],
        };
        fill.fill_machine_ioreport(&mut machine, &reading, None);
        assert_eq!(
            detail_value(&second, detail::GPU_CHANNEL, 0),
            energy.map(|_| 9)
        );
        assert_eq!(detail_value(&second, detail::GPU_UNIT, 1), Some(13));
        let label = second
            .labels
            .iter()
            .find(|label| label.series.reading == detail::GPU_CHANNEL && label.series.instance == 1)
            .unwrap();
        assert_eq!(label.number, 11);
        assert_eq!(second.label_text(label), b"GPUPH");
        assert_eq!(value(&second, "gpu_energy_nj"), expected);
        assert_eq!(
            value(&second, "gpu_state_active_ns"),
            (tick > 0).then_some(15 * TIME_STEP_NS)
        );
    }
}

#[test]
fn a_failed_fan_and_missing_temperature_do_not_renumber_the_remaining_channels() {
    // Goal: keep the current winner and its coverage, and distinguish a stopped fan from a gap.
    // Method: change the winning CPU key while the first fan and GPU sensor are unreadable.
    for key in [*b"Tp0C", *b"Tp1C"].map(u32::from_be_bytes) {
        let mut second = Second::new();
        let mut machine = MachineValues::new(&mut second, 1);
        fill_machine_smc(
            &mut machine,
            &crate::smc::SmcReadings {
                enumeration_complete: true,
                power_watts: None,
                fan_count: Some(2),
                fan_rpm: &[None, Some(0.0)],
                soc_celsius: Some(66.0),
                soc_key: Some(key),
                soc_measured: 1,
                soc_expected: 3,
                cpu_celsius: Some(66.0),
                cpu_key: Some(key),
                cpu_measured: 1,
                cpu_expected: 2,
                gpu_celsius: None,
                gpu_key: None,
                gpu_measured: 0,
                gpu_expected: 1,
                temperatures: &[],
            },
        );
        assert_eq!(detail_value(&second, code("fan_rpm"), 0), None);
        assert_eq!(detail_value(&second, code("fan_rpm"), 1), Some(0));
        assert_eq!(detail_value(&second, detail::FANS_EXPECTED, 0), Some(2));
        assert_eq!(
            detail_value(&second, detail::SENSOR_KEY, detail::CPU),
            Some(i64::from(key))
        );
        assert_eq!(
            detail_value(&second, detail::SENSORS_MEASURED, detail::CPU),
            Some(1)
        );
        assert_eq!(
            detail_value(&second, detail::SENSORS_EXPECTED, detail::CPU),
            Some(2)
        );
        assert_eq!(detail_value(&second, detail::SENSOR_KEY, detail::GPU), None);
        assert_eq!(value(&second, "gpu_celsius"), None);
    }
}

#[test]
fn the_hottest_temperatures_are_kept_in_tenths() {
    // Goal: the chip's, the CPU's and the GPU's hottest temperature keep the digits a page shows
    // and no more, as each sensor's does (docs/recording-format.md, Steps).
    // Method: fill a second from one read of the M5 Pro, whose hottest sensors read past a tenth.
    let mut smc = crate::smc::tests::m5_pro();
    smc.read().unwrap();
    let mut second = Second::new();
    let mut machine = MachineValues::new(&mut second, 10);

    fill_machine_smc(&mut machine, &smc.reading().unwrap());

    let celsius = ["soc_celsius", "cpu_celsius", "gpu_celsius"]
        .map(|name| value(&second, name).map(|bits| f64::from_bits(bits.cast_unsigned())));
    assert_eq!(
        celsius,
        [60.3_f32, 54.2, 50.3].map(|celsius| Some(f64::from(celsius)))
    );
}

#[test]
fn each_second_keeps_its_temperatures_by_key_in_tenths_and_missing_values() {
    // Goal: a sensor's reading stays apart from a measured zero and from a key the
    // controller does not list, and a reader sees the list belongs to its own second.
    // Method: fill a second from one read of the M5 Pro. TfCB reports zero in the fixture, and
    // Tp0C reports 54.203125 degrees.
    let mut smc = crate::smc::tests::m5_pro();
    smc.read().unwrap();
    let mut second = Second::new();
    let mut machine = MachineValues::new(&mut second, 10);

    let calls = crate::allocator_count::allocator_calls_in(|| {
        fill_machine_temperatures(&mut machine, smc.reading().unwrap().temperatures);
        assert_eq!(0, machine.finish(None));
    });

    assert_eq!(0, calls);
    assert_eq!(
        detail_value(&second, detail::TEMPERATURE_COUNT, 0),
        Some(165)
    );
    assert_eq!(
        detail_value(&second, detail::TEMPERATURE_AGE_NS, 0),
        Some(0)
    );
    let temperature = |key| {
        detail_value(
            &second,
            detail::TEMPERATURE_CELSIUS,
            u32::from_be_bytes(key),
        )
    };
    assert_eq!(temperature(*b"Tp0C"), Some(i64::from(54.2_f32.to_bits())));
    assert_eq!(temperature(*b"TfCB"), Some(-1));
    assert_eq!(temperature(*b"TR0Z"), None);
}
