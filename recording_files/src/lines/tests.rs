use super::{
    CpuLevel, GpuStatistic, LINE_CODES_COUNT, Line, LineCode, LoadWindow, SecondReadings,
    line_each, line_readings, line_reads_labels, line_value,
};
use crate::machine::{CORE_STATE_STRIDE, FANS_MAX, Kind, code};
use crate::second::{Label, MachineValue, Series, Tick};

/// A tick of its run that follows the tick before it.
const FOLLOWING: Tick = Tick {
    tick: 7,
    wall_ns: 1_000_000_000_000,
    continuous_ns: 2_000_000_000,
    awake_ns: 2_000_000_000,
    elapsed_ns: Some(1_000_000_000),
    sources: 0,
};

/// The four tick changes of `cpu`, user, system, nice and idle, as one second holds them.
fn cpu_ticks(cpu: u32, [user, system, nice, idle]: [i64; 4]) -> [MachineValue; 4] {
    let names = [
        "cpu_user_ticks",
        "cpu_system_ticks",
        "cpu_nice_ticks",
        "cpu_idle_ticks",
    ];
    let values = [user, system, nice, idle];
    std::array::from_fn(|index| value(names[index], cpu, values[index]))
}

/// The value `value` of reading `name`'s instance `instance`.
fn value(name: &str, instance: u32, value: i64) -> MachineValue {
    MachineValue {
        series: Series {
            reading: code(name),
            instance,
        },
        value,
    }
}

/// A float reading's value, its IEEE bits.
fn float(name: &str, instance: u32, reading: f64) -> MachineValue {
    value(name, instance, reading.to_bits().cast_signed())
}

/// `machine` sorted by series, as a line reads a second's values.
fn sorted(mut machine: Vec<MachineValue>) -> Vec<MachineValue> {
    machine.sort_by_key(|value| value.series);
    machine
}

/// Three CPUs, the two of the slower level first: 0%, 50% and 100% busy.
fn three_cpus() -> Vec<MachineValue> {
    let mut machine = Vec::new();
    machine.extend(cpu_ticks(0, [0, 0, 0, 100]));
    machine.extend(cpu_ticks(1, [20, 20, 10, 50]));
    machine.extend(cpu_ticks(2, [100, 0, 0, 0]));
    sorted(machine)
}

/// The second `tick` read `machine` in, with the levels `levels` and no labels.
fn second<'second>(
    tick: &'second Tick,
    machine: &'second [MachineValue],
    levels: Option<[u32; 2]>,
) -> SecondReadings<'second> {
    SecondReadings::new(tick, machine, levels, &[])
}

/// What `line` reads of a following second that read `machine`, with no levels.
fn read(line: Line, machine: Vec<MachineValue>) -> Option<f64> {
    let machine = sorted(machine);
    line_value(line, &second(&FOLLOWING, &machine, None))
}

#[test]
#[should_panic(expected = "machine.is_sorted_by")]
fn a_second_s_values_out_of_series_order_fail_to_make_readings() {
    // Goal: a line finds a reading's values by their series, so values out of that order would
    // read as a gap, and making the readings stops at them instead.
    // Method: make the readings of a second whose CPU 1 values come before CPU 0's.
    let machine: Vec<MachineValue> = cpu_ticks(1, [1, 1, 1, 1])
        .into_iter()
        .chain(cpu_ticks(0, [1, 1, 1, 1]))
        .collect();

    let _readings = SecondReadings::new(&FOLLOWING, &machine, None, &[]);
}

#[test]
#[should_panic(expected = "machine.is_sorted_by")]
fn a_second_that_holds_a_series_twice_fails_to_make_readings() {
    // Goal: a line reads every value of a reading, so a series a second holds twice would count
    // twice, and making the readings stops at it, since every file's reader keeps one.
    // Method: make the readings of a second that holds CPU 0's values twice.
    let machine = sorted(cpu_ticks(0, [1, 1, 1, 1]).repeat(2));

    let _readings = SecondReadings::new(&FOLLOWING, &machine, None, &[]);
}

#[test]
#[should_panic(expected = "labels.is_sorted_by_key")]
fn a_file_s_labels_out_of_series_order_fail_to_make_readings() {
    // Goal: a level's frequency finds a state's clock by its series, so labels out of that order
    // would read as a state of no clock, and making the readings stops at them instead.
    // Method: make the readings of a second with the slower core's clock before the fastest's.
    let labels = [clock(1, 0, 4_000_000), clock(0, 0, 1_000_000)];

    let _readings = SecondReadings::new(&FOLLOWING, &[], Some([1, 1]), &labels);
}

#[test]
fn cpu_busy_is_busy_ticks_over_all_ticks_of_every_cpu() {
    // Goal: the CPU chart's line is the share of every CPU's ticks that were busy, user, system
    // and nice, as the viewer's machine percent reads it.
    // Method: three CPUs with 0, 50 and 100 busy ticks of 100 each.
    let machine = three_cpus();

    let busy = line_value(Line::CpuBusy, &second(&FOLLOWING, &machine, None));

    assert_eq!(busy, Some(50.0));
}

#[test]
fn each_level_reads_the_mean_busy_share_of_its_own_cpus() {
    // Goal: each performance level's line is the mean busy share of its own CPUs, the slower
    // level's CPUs at the lowest indices, as the viewer's level_busy reads them.
    // Method: one fastest CPU at 100% and two slower CPUs at 0% and 50%.
    let machine = three_cpus();
    let readings = second(&FOLLOWING, &machine, Some([1, 2]));

    let fastest = line_value(Line::CpuLevelBusy(CpuLevel::Fastest), &readings);
    let slower = line_value(Line::CpuLevelBusy(CpuLevel::Slower), &readings);

    assert_eq!((fastest, slower), (Some(100.0), Some(25.0)));
}

#[test]
fn each_cpu_reads_its_own_busy_share() {
    // Goal: the CPU page's line of one CPU is that CPU's busy share, as the viewer's per-CPU
    // history reads it.
    // Method: the three CPUs at 0%, 50% and 100%, and a CPU the second does not hold.
    let machine = three_cpus();
    let readings = second(&FOLLOWING, &machine, None);

    let shares = [0, 1, 2, 3].map(|cpu| line_value(Line::LogicalCpuBusy(cpu), &readings));

    assert_eq!(shares, [Some(0.0), Some(50.0), Some(100.0), None]);
}

#[test]
fn the_cpus_busy_sum_adds_up_each_cpu_s_busy_share() {
    // Goal: the dashed All CPU line of the CPU chart by App adds up each CPU's busy share, so it
    // reads on the Apps' scale, where 100% is one CPU busy all second, as the viewer's
    // cpu_percent_one_core reads it.
    // Method: the three CPUs at 0%, 50% and 100%.
    let machine = three_cpus();

    let sum = line_value(Line::CpuBusySum, &second(&FOLLOWING, &machine, None));

    assert_eq!(sum, Some(150.0));
}

#[test]
fn the_cpus_busy_sum_reads_nothing_of_a_second_without_a_cpu() {
    // Goal: the All CPU line breaks at a second that holds no CPU's ticks, rather than drawing
    // the Mac idle. Method: a second that holds no machine reading.
    assert_eq!(read(Line::CpuBusySum, Vec::new()), None);
}

#[test]
fn the_logical_cpus_line_counts_the_cpus_a_second_holds_ticks_of() {
    // Goal: the load average chart's Cores line is the count of CPUs the second read, as the
    // viewer counts its per-CPU readings.
    // Method: the three CPUs, and a second that holds no CPU's ticks.
    let machine = three_cpus();

    let count = line_value(Line::LogicalCpus, &second(&FOLLOWING, &machine, None));
    let none = read(Line::LogicalCpus, Vec::new());

    assert_eq!((count, none), (Some(3.0), None));
}

#[test]
fn a_tick_without_elapsed_time_reads_no_line_of_changes() {
    // Goal: a run's first tick and a tick after a missed one break every line that reads a
    // counter, since its change needs the time since the tick before (docs/recording-format.md,
    // What one second holds), and still read every other line as a tick that follows another.
    // Method: each line of the full second, read from a tick with no elapsed time and from one
    // that follows another, by whether its catalog names a counter.
    let (machine, labels) = full_second();
    let first = Tick {
        elapsed_ns: None,
        ..FOLLOWING
    };
    let following = SecondReadings::new(&FOLLOWING, &machine, Some([1, 1]), &labels);
    let unfollowing = SecondReadings::new(&first, &machine, Some([1, 1]), &labels);

    for line in full_second_lines() {
        let counts = line_readings(line).iter().any(|&reading| {
            crate::machine::machine_reading(reading).unwrap().kind == Kind::Counter
        });
        let expected = if counts {
            None
        } else {
            line_value(line, &following)
        };

        assert_eq!(line_value(line, &unfollowing), expected, "{line:?}");
    }
}

#[test]
fn a_cpu_missing_one_of_its_ticks_withholds_the_cpu_lines() {
    // Goal: a CPU whose reading is absent withholds the lines it is part of rather than draw
    // a share of the other CPUs, as the viewer's machine percent withholds it.
    // Method: the three CPUs with the last CPU's idle ticks taken out.
    let mut machine = three_cpus();
    let idle = Series {
        reading: code("cpu_idle_ticks"),
        instance: 2,
    };
    machine.retain(|value| value.series != idle);

    let busy = line_value(Line::CpuBusy, &second(&FOLLOWING, &machine, Some([1, 2])));

    assert_eq!(busy, None);
}

#[test]
fn levels_that_do_not_cover_the_cpus_read_no_level() {
    // Goal: a recording whose CPUs the levels do not cover reads no level, since its CPUs cannot
    // be placed in one, and still reads every CPU's share.
    // Method: levels of four CPUs against three recorded CPUs.
    let machine = three_cpus();
    let readings = second(&FOLLOWING, &machine, Some([2, 2]));

    let fastest = line_value(Line::CpuLevelBusy(CpuLevel::Fastest), &readings);
    let busy = line_value(Line::CpuBusy, &readings);

    assert_eq!((fastest, busy), (None, Some(50.0)));
}

#[test]
fn cpus_not_numbered_from_zero_read_no_level() {
    // Goal: a second whose CPUs do not start at CPU 0 reads no level, since a CPU's level comes
    // from its number, and still reads every CPU's share.
    // Method: the three CPUs named 1, 2 and 3, against levels that count three CPUs.
    let mut machine = three_cpus();
    for value in &mut machine {
        value.series.instance += 1;
    }
    let readings = second(&FOLLOWING, &machine, Some([1, 2]));

    let fastest = line_value(Line::CpuLevelBusy(CpuLevel::Fastest), &readings);
    let busy = line_value(Line::CpuBusy, &readings);

    assert_eq!((fastest, busy), (None, Some(50.0)));
}

#[test]
fn readings_naming_different_cpus_withhold_the_cpu_lines() {
    // Goal: a second whose tick readings name different CPUs, which only damage gives, reads no
    // share rather than add one CPU's busy ticks to another's idle ones.
    // Method: the three CPUs with CPU 1's idle ticks named as CPU 3's.
    let mut machine = three_cpus();
    for value in &mut machine {
        if value.series.reading == code("cpu_idle_ticks") && value.series.instance == 1 {
            value.series.instance = 3;
        }
    }

    let busy = read(Line::CpuBusy, machine);

    assert_eq!(busy, None);
}

#[test]
fn a_negative_tick_change_withholds_the_cpu_lines() {
    // Goal: a tick count that went back, which the collector stores as an absence and so only
    // damage gives as a value, reads no share.
    // Method: the three CPUs with CPU 0's idle change negative.
    let mut machine = three_cpus();
    for value in &mut machine {
        if value.series.reading == code("cpu_idle_ticks") && value.series.instance == 0 {
            value.value = -100;
        }
    }

    let busy = read(Line::CpuBusy, machine);

    assert_eq!(busy, None);
}

/// The time core `core` spent in state `state`, as its change since the tick before.
fn core_state(core: u32, state: u32, active_ns: i64) -> MachineValue {
    value(
        "core_state_active_ns",
        core * CORE_STATE_STRIDE + state,
        active_ns,
    )
}

/// The clock of core `core`'s state `state`, in kHz, as the label of its series.
fn clock(core: u32, state: u32, khz: u64) -> Label {
    Label {
        series: Series {
            reading: code("core_state_active_ns"),
            instance: core * CORE_STATE_STRIDE + state,
        },
        number: khz,
        text: 0..0,
    }
}

#[test]
fn each_level_reads_the_mean_clock_of_its_cores_weighted_by_their_time_in_each_state() {
    // Goal: each performance level's frequency line is the mean of its cores' active clocks,
    // each weighted by the time the level's cores spent in it, in GHz, as the viewer's
    // level_ghz reads it.
    // Method: a slower core at 1 GHz for 300 ns and 2 GHz for 100 ns, and a fastest core at
    // 4 GHz for 200 ns.
    let machine = sorted(vec![
        core_state(0, 0, 300),
        core_state(0, 1, 100),
        core_state(1, 0, 200),
    ]);
    let labels = [
        clock(0, 0, 1_000_000),
        clock(0, 1, 2_000_000),
        clock(1, 0, 4_000_000),
    ];
    let readings = SecondReadings::new(&FOLLOWING, &machine, Some([1, 1]), &labels);

    let fastest = line_value(Line::CpuLevelFrequency(CpuLevel::Fastest), &readings);
    let slower = line_value(Line::CpuLevelFrequency(CpuLevel::Slower), &readings);

    assert_eq!((fastest, slower), (Some(4.0), Some(1.25)));
}

#[test]
fn a_level_whose_cores_give_one_state_two_clocks_reads_no_frequency() {
    // Goal: a level whose cores name one frequency state by two clocks reads no frequency
    // rather than weigh either, as the viewer refuses a state with no single clock, and the
    // other level still reads its own.
    // Method: two slower cores in state 0 at 1 and 2 GHz, and a fastest core at 4 GHz.
    let machine = sorted(vec![
        core_state(0, 0, 300),
        core_state(1, 0, 100),
        core_state(2, 0, 200),
    ]);
    let labels = [
        clock(0, 0, 1_000_000),
        clock(1, 0, 2_000_000),
        clock(2, 0, 4_000_000),
    ];
    let readings = SecondReadings::new(&FOLLOWING, &machine, Some([1, 2]), &labels);

    let fastest = line_value(Line::CpuLevelFrequency(CpuLevel::Fastest), &readings);
    let slower = line_value(Line::CpuLevelFrequency(CpuLevel::Slower), &readings);

    assert_eq!((fastest, slower), (Some(4.0), None));
}

#[test]
fn a_core_past_the_levels_cores_withholds_every_level_s_frequency() {
    // Goal: a core numbered past the cores the second's levels count belongs to no level the
    // facts name, so neither level's frequency can count every core, and both read none.
    // Method: one core of each level, and a third core in state 0.
    let machine = sorted(vec![
        core_state(0, 0, 300),
        core_state(1, 0, 200),
        core_state(2, 0, 100),
    ]);
    let labels = [
        clock(0, 0, 1_000_000),
        clock(1, 0, 4_000_000),
        clock(2, 0, 4_000_000),
    ];
    let readings = SecondReadings::new(&FOLLOWING, &machine, Some([1, 1]), &labels);

    let fastest = line_value(Line::CpuLevelFrequency(CpuLevel::Fastest), &readings);
    let slower = line_value(Line::CpuLevelFrequency(CpuLevel::Slower), &readings);

    assert_eq!((fastest, slower), (None, None));
}

#[test]
fn a_level_with_a_state_of_no_clock_reads_no_frequency() {
    // Goal: a level whose cores spent time in a state of unknown clock reads no frequency
    // rather than a mean of the states it knows, and the other level still reads its own.
    // Method: the slower core's second state without its label.
    let machine = sorted(vec![
        core_state(0, 0, 300),
        core_state(0, 1, 100),
        core_state(1, 0, 200),
    ]);
    let labels = [clock(0, 0, 1_000_000), clock(1, 0, 4_000_000)];
    let readings = SecondReadings::new(&FOLLOWING, &machine, Some([1, 1]), &labels);

    let fastest = line_value(Line::CpuLevelFrequency(CpuLevel::Fastest), &readings);
    let slower = line_value(Line::CpuLevelFrequency(CpuLevel::Slower), &readings);

    assert_eq!((fastest, slower), (Some(4.0), None));
}

#[test]
fn a_level_whose_cores_were_never_active_reads_no_frequency() {
    // Goal: a level with no active time reads no clock, since its mean has no weight.
    // Method: the fastest core's only state with no time gained.
    let machine = sorted(vec![core_state(0, 0, 300), core_state(1, 0, 0)]);
    let labels = [clock(0, 0, 1_000_000), clock(1, 0, 4_000_000)];
    let readings = SecondReadings::new(&FOLLOWING, &machine, Some([1, 1]), &labels);

    let fastest = line_value(Line::CpuLevelFrequency(CpuLevel::Fastest), &readings);

    assert_eq!(fastest, None);
}

#[test]
fn zero_active_time_requires_every_core_and_state_to_prove_inactivity() {
    // Drop a core, one pair of counters, or a label from the idle level.
    let machine = [core_state(0, 0, 0), core_state(1, 0, 0)];
    let labels = [clock(0, 0, 1_000_000), clock(1, 0, 1_000_000)];
    let extra = [
        labels[0].clone(),
        clock(0, 1, 2_000_000),
        labels[1].clone(),
        clock(1, 1, 2_000_000),
    ];
    let sample = |machine: &[MachineValue], labels: &[Label]| {
        let readings = SecondReadings::new(&FOLLOWING, machine, Some([1, 2]), labels);
        super::line_sample(Line::CpuLevelFrequency(CpuLevel::Slower), &readings)
    };

    assert_eq!(sample(&machine, &labels), Some(super::Sample::Idle));
    assert_eq!(sample(&machine[..1], &labels[..1]), None);
    assert_eq!(sample(&machine, &extra), None);
    assert_eq!(sample(&machine, &labels[..1]), None);
    assert_eq!(
        sample(&machine, &[labels[0].clone(), clock(1, 0, 2_000_000)]),
        None
    );
    assert_eq!(sample(&machine, &[clock(0, 0, 0), clock(1, 0, 0)]), None);
}

#[test]
fn a_gauge_line_reads_its_gauge_as_read() {
    // Goal: a line of one gauge, such as wired memory, is the gauge's value.
    // Method: wired memory of 8 GiB.
    let wired = read(
        Line::MemoryWired,
        vec![value("memory_wired_bytes", 0, 8 << 30)],
    );

    assert_eq!(wired, Some(8_589_934_592.0));
}

#[test]
fn a_float_line_reads_the_float_its_bits_hold() {
    // Goal: a line of one float reading, such as the CPU's temperature, is the float read.
    // Method: a CPU temperature of 51.25 degrees.
    let celsius = read(Line::CpuCelsius, vec![float("cpu_celsius", 0, 51.25)]);

    assert_eq!(celsius, Some(51.25));
}

#[test]
fn a_float_that_is_no_number_reads_no_line() {
    // Goal: a float a reader cannot draw, a NaN or an infinity, reads as no value rather than
    // reach a chart or a summary (docs/recording-format.md, Every read checks its bytes and
    // bounds).
    // Method: a power of NaN and a temperature of infinity.
    let power = read(Line::Power, vec![float("power_watts", 0, f64::NAN)]);
    let celsius = read(
        Line::SocCelsius,
        vec![float("soc_celsius", 0, f64::INFINITY)],
    );

    assert_eq!((power, celsius), (None, None));
}

#[test]
fn a_counter_line_reads_its_change_per_second() {
    // Goal: a line of one counter, such as bytes swapped in, is its change over the second's
    // elapsed time, per second, as the viewer's per_second reads it.
    // Method: 3,000 bytes swapped in over half a second.
    let half = Tick {
        elapsed_ns: Some(500_000_000),
        ..FOLLOWING
    };
    let machine = [value("swapped_in_bytes", 0, 3_000)];

    let swapped = line_value(Line::SwapIn, &second(&half, &machine, None));

    assert_eq!(swapped, Some(6_000.0));
}

#[test]
fn each_load_average_window_reads_its_own_reading() {
    // Goal: the load average chart's three lines read the 1, 5 and 15 minute averages.
    // Method: averages of 1.5, 2.5 and 3.5.
    let machine = vec![
        float("load_average_1", 0, 1.5),
        float("load_average_5", 0, 2.5),
        float("load_average_15", 0, 3.5),
    ];

    let averages = [LoadWindow::One, LoadWindow::Five, LoadWindow::Fifteen]
        .map(|window| read(Line::LoadAverage(window), machine.clone()));

    assert_eq!(averages, [Some(1.5), Some(2.5), Some(3.5)]);
}

#[test]
fn each_fan_reads_its_speed_and_the_fans_line_their_mean() {
    // Goal: the fans chart draws each fan's speed, and the Overview's Fans line their mean, as
    // the desktop's fan_mean reads it.
    // Method: two fans at 1,000 and 2,000 rpm, and a second with no fan.
    let machine = vec![float("fan_rpm", 0, 1_000.0), float("fan_rpm", 1, 2_000.0)];

    let fans = [0, 1, 2].map(|fan| read(Line::FanSpeed(fan), machine.clone()));
    let mean = read(Line::FanMean, machine);
    let no_fan = read(Line::FanMean, Vec::new());

    assert_eq!(fans, [Some(1_000.0), Some(2_000.0), None]);
    assert_eq!((mean, no_fan), (Some(1_500.0), None));
}

#[test]
fn a_fan_reading_that_is_no_speed_is_left_out_of_its_line_and_the_mean() {
    // Goal: a fan the SMC read as no number or a negative one draws a gap, and the mean leaves
    // it out, as the viewer's fan_speed and fan_mean_rpm read them.
    // Method: fans of NaN, -1 and 2,000 rpm.
    let machine = vec![
        float("fan_rpm", 0, f64::NAN),
        float("fan_rpm", 1, -1.0),
        float("fan_rpm", 2, 2_000.0),
    ];

    let fans = [0, 1].map(|fan| read(Line::FanSpeed(fan), machine.clone()));
    let mean = read(Line::FanMean, machine);

    assert_eq!((fans, mean), ([None, None], Some(2_000.0)));
}

#[test]
fn the_open_files_share_is_the_open_files_over_their_limit() {
    // Goal: the open files chart's share is the open files over the limit, in percent, and
    // none where the limit is zero, as the viewer's open_files_percent reads it.
    // Method: 250 of 1,000 files, and a limit of zero.
    let share = read(
        Line::OpenFilesShare,
        vec![
            value("open_files", 0, 250),
            value("open_files_limit", 0, 1_000),
        ],
    );
    let no_limit = read(
        Line::OpenFilesShare,
        vec![value("open_files", 0, 250), value("open_files_limit", 0, 0)],
    );

    assert_eq!((share, no_limit), (Some(25.0), None));
}

#[test]
fn a_raw_driver_time_never_becomes_a_different_integer() {
    // Read neighboring timestamps where a float can only represent the even one.
    let read = |time| {
        let machine = [value("gpu_last_recovery_time", 0, time)];
        super::line_sample(
            Line::GpuDriver(GpuStatistic::LastRecoveryTime),
            &second(&FOLLOWING, &machine, None),
        )
    };

    assert_eq!(read(1 << 54), Some(super::Sample::Unsigned(1 << 54)));
    assert_eq!(
        read((1 << 54) + 1),
        Some(super::Sample::Unsigned((1 << 54) + 1))
    );
}

#[test]
fn gpu_driver_snapshots_keep_their_own_values_on_the_first_tick() {
    // Read the on-disk codes without a predecessor. A missing tiler must leave the
    // measured zero for the renderer intact and a recovery count stays a total.
    let tick = Tick {
        elapsed_ns: None,
        ..FOLLOWING
    };
    let machine = [
        (128, 57),
        (129, 0),
        (131, 2),
        (132, 901),
        (133, 4096),
        (134, 64),
        (135, 5),
        (136, 8192),
    ]
    .map(|(reading, value)| MachineValue {
        series: Series {
            reading,
            instance: 0,
        },
        value,
    });
    let snapshot = second(&tick, &machine, None);

    let values = [100, 101, 102, 103, 104, 105, 106, 107, 108]
        .map(|code| line_value(Line::of(code, 0).unwrap(), &snapshot));

    assert_eq!(
        values,
        [
            Some(57.0),
            Some(0.0),
            None,
            Some(2.0),
            Some(901.0),
            Some(4096.0),
            Some(64.0),
            Some(5.0),
            Some(8192.0)
        ]
    );
}

#[test]
fn the_gpu_activity_is_its_states_active_time_over_the_elapsed_time() {
    // Goal: the GPU activity line is the time the GPU spent in its active states over the
    // second's elapsed time, in percent, as the viewer's point_gpu reads it, and none where no
    // state was read.
    // Method: two states active 200 and 300 ms of a second, and a second with no state.
    let active = read(
        Line::GpuActive,
        vec![
            value("gpu_state_active_ns", 0, 200_000_000),
            value("gpu_state_active_ns", 1, 300_000_000),
        ],
    );
    let none = read(Line::GpuActive, Vec::new());

    assert_eq!((active, none), (Some(50.0), None));
}

#[test]
fn the_gpu_power_is_its_energy_over_the_elapsed_time() {
    // Goal: the GPU power line is the GPU's energy change in nanojoules over the elapsed
    // nanoseconds, in watts, as the viewer's point_gpu reads it.
    // Method: 3 J over a second.
    let watts = read(
        Line::GpuPower,
        vec![value("gpu_energy_nj", 0, 3_000_000_000)],
    );

    assert_eq!(watts, Some(3.0));
}

#[test]
fn app_memory_is_anonymous_memory_less_purgeable_memory() {
    // Goal: app memory is anonymous memory macOS may not purge, and none where the purgeable
    // count passes the anonymous one, as the desktop's app_memory reads it.
    // Method: 10 GB anonymous with 1 GB purgeable, then 1 GB anonymous with 2 GB purgeable.
    let app = read(
        Line::MemoryApp,
        vec![
            value("memory_anonymous_bytes", 0, 10_000_000_000),
            value("memory_purgeable_bytes", 0, 1_000_000_000),
        ],
    );
    let past = read(
        Line::MemoryApp,
        vec![
            value("memory_anonymous_bytes", 0, 1_000_000_000),
            value("memory_purgeable_bytes", 0, 2_000_000_000),
        ],
    );

    assert_eq!((app, past), (Some(9_000_000_000.0), None));
}

#[test]
fn memory_used_is_app_wired_and_compressed_memory() {
    // Goal: the memory chart's stacked total is app, wired and compressed memory, as the
    // viewer's earlier reach adds them.
    // Method: 9 GB of app memory, 2 GB wired and 1 GB compressed.
    let used = read(
        Line::MemoryUsed,
        vec![
            value("memory_anonymous_bytes", 0, 10_000_000_000),
            value("memory_purgeable_bytes", 0, 1_000_000_000),
            value("memory_wired_bytes", 0, 2_000_000_000),
            value("memory_compressed_bytes", 0, 1_000_000_000),
        ],
    );

    assert_eq!(used, Some(12_000_000_000.0));
}

#[test]
fn the_power_remainder_is_the_system_power_less_the_gpu_power() {
    // Goal: the power breakdown's remainder is the system's power less the GPU's, and none
    // unless both are read, as the desktop's power_remainder_watts reads it.
    // Method: 20 W of system power with 3 W of GPU power, then without the GPU's energy.
    let remainder = read(
        Line::PowerRemainder,
        vec![
            float("power_watts", 0, 20.0),
            value("gpu_energy_nj", 0, 3_000_000_000),
        ],
    );
    let no_gpu = read(Line::PowerRemainder, vec![float("power_watts", 0, 20.0)]);

    assert_eq!((remainder, no_gpu), (Some(17.0), None));
}

#[test]
fn a_network_counter_with_no_delta_is_not_a_measured_zero() {
    // Goal: a reset or a new interface leaves a gap until it has a measured change.
    // Method: compare an elapsed tick without a change with one that measured no traffic.
    let idle = vec![value("interface_received_bytes", 0, 0)];

    assert_eq!(read(Line::NetworkReceived, vec![]), None);
    assert_eq!(read(Line::NetworkReceived, idle), Some(0.0));
}

#[test]
fn a_network_line_sums_the_changes_per_second_the_second_holds() {
    // Goal: the network charts draw the sum of the changes per second the second holds, so an
    // interface the second holds no change of, as at its first tick in a run, adds nothing and
    // breaks no line (TASK-224.5 decision; today's viewer breaks the line there instead).
    // Method: a second holding the changes of two interfaces, receiving 1,000 and 3,000 bytes.
    // An interface the second holds no change of is absent from it, as a third would be.
    let received = read(
        Line::NetworkReceived,
        vec![
            value("interface_received_bytes", 0, 1_000),
            value("interface_received_bytes", 1, 3_000),
        ],
    );

    assert_eq!(received, Some(4_000.0));
}

#[test]
fn the_network_received_and_sent_line_is_the_two_lines_of_each_way_added_up() {
    // Goal: the whole Mac's line over the Apps of the network graph is what its interfaces
    // received and sent together, so it agrees with the graph that draws each way, and is none
    // where the second knows one way only.
    // Method: two interfaces that received, one of which has no change of what it sent, then the
    // same without anything sent.
    let mut machine = vec![
        value("interface_received_bytes", 0, 1_000),
        value("interface_received_bytes", 1, 3_000),
        value("interface_sent_bytes", 1, 200),
    ];
    let lines = [
        Line::NetworkReceived,
        Line::NetworkSent,
        Line::NetworkReceivedSent,
    ];

    let read_both = lines.map(|line| read(line, machine.clone()));
    machine.truncate(2);
    let read_one = lines.map(|line| read(line, machine.clone()));

    assert_eq!(read_both, [Some(4_000.0), Some(200.0), Some(4_200.0)]);
    assert_eq!(read_one, [Some(4_000.0), None, None]);
}

/// A complete scan of the disks, each read and not failed, with `counters` of each disk by
/// name.
fn disks(counters: &[(&str, [i64; 2])]) -> Vec<MachineValue> {
    let mut machine = vec![
        value("disks_scan_state", 0, 0),
        value("disk_failed", 0, 0),
        value("disk_failed", 1, 0),
    ];
    for &(name, [first, second]) in counters {
        machine.push(value(name, 0, first));
        machine.push(value(name, 1, second));
    }
    machine
}

#[test]
fn a_complete_scan_with_no_usable_disk_cannot_measure_idle_io() {
    // Goal: a dropped disk alone gives no reading. A measured idle pair still gives a subtotal.
    // Method: compare the same loss with and without two idle disks.
    let dropped = value("disks_left_out", 0, 1);
    let mut machine = disks(&[("disk_read_bytes", [0, 0])]);
    machine.push(dropped);
    let machine = sorted(machine);
    let readings = second(&FOLLOWING, &machine, None);
    assert_eq!(line_value(Line::DiskRead, &readings), Some(0.0));
    assert_eq!(readings.evidence(Line::DiskRead, true).dropped, 1);
    assert_eq!(
        read(
            Line::DiskRead,
            vec![value("disks_scan_state", 0, 0), dropped]
        ),
        None
    );
}

#[test]
fn invalid_loss_counts_refuse_the_counter_without_inventing_a_loss() {
    // Goal: an invalid count cannot turn into billions of missed observations.
    // Method: read a negative overflow count alongside a valid idle interface.
    let machine = sorted(vec![
        value("machine_values_left_out", 0, -1),
        value("interface_received_bytes", 0, 0),
    ]);
    let readings = second(&FOLLOWING, &machine, None);
    let evidence = readings.evidence(Line::NetworkReceived, true);
    assert_eq!(
        (evidence.measured, evidence.refused, evidence.dropped),
        (1, 1, 0)
    );
}

#[test]
fn a_disk_line_sums_every_disk_s_change_per_second() {
    // Goal: the storage charts draw the sum of every disk's change per second, as the viewer's
    // point_totals sums them.
    // Method: two disks reading 1 MB and 3 MB in a second.
    let read_bytes = read(
        Line::DiskRead,
        disks(&[("disk_read_bytes", [1_000_000, 3_000_000])]),
    );

    assert_eq!(read_bytes, Some(4_000_000.0));
}

#[test]
fn the_disks_read_and_written_line_sums_both_directions_of_every_disk() {
    // Goal: the dashed All disk I/O line of the Disk I/O chart by App is the bytes every disk read
    // and wrote per second, as the viewer's whole-device read and write rates add up.
    // Method: two disks reading 1 MB and 3 MB and writing 2 MB and 4 MB in a second.
    let bytes = read(
        Line::DiskReadWritten,
        disks(&[
            ("disk_read_bytes", [1_000_000, 3_000_000]),
            ("disk_written_bytes", [2_000_000, 4_000_000]),
        ]),
    );

    assert_eq!(bytes, Some(10_000_000.0));
}

macro_rules! disk_gate_cases {
    ($($name:ident: $line:expr;)*) => {
        $(
            #[test]
            fn $name() {
                // Goal: a disk total is none where the scan was not complete, a disk failed or a
                // disk lacks its change, since the total of some disks is not the Mac's, as the
                // viewer's point_totals withholds it.
                // Method: two disks that read and wrote, with a partial scan, with disk 1 failed,
                // without disk 1's read bytes, and with disk 1's read bytes under a disk the scan
                // did not name.
                let counters = [
                    ("disk_read_bytes", [1_000_000, 3_000_000]),
                    ("disk_written_bytes", [2_000_000, 4_000_000]),
                ];
                let mut partial = disks(&counters);
                partial[0] = value("disks_scan_state", 0, 3);
                let mut failed = disks(&counters);
                failed[2] = value("disk_failed", 1, 1);
                let mut lacking = disks(&counters);
                lacking.remove(4);
                let mut unnamed = disks(&counters);
                unnamed[4] = value("disk_read_bytes", 2, 3_000_000);

                let lines = [partial, failed, lacking, unnamed].map(|machine| read($line, machine));

                assert_eq!(lines, [None, None, None, None]);
            }
        )*
    };
}

disk_gate_cases! {
    a_disk_line_needs_a_complete_scan_and_every_disk_s_change: Line::DiskRead;
    the_disks_read_and_written_line_needs_a_complete_scan_and_every_disk_s_change:
        Line::DiskReadWritten;
}

#[test]
fn latency_is_idle_only_when_all_devices_report_no_work_and_no_time() {
    // Remove one duration or report an unpaired duration or count. Each leaves a gap.
    let sample = |machine| {
        let machine = sorted(machine);
        super::line_sample(Line::DiskReadLatency, &second(&FOLLOWING, &machine, None))
    };
    let idle = disks(&[("disk_reads", [0, 0]), ("disk_read_ns", [0, 0])]);
    let mut incomplete = idle.clone();
    incomplete.pop().unwrap();

    assert_eq!(sample(idle), Some(super::Sample::Idle));
    assert_eq!(sample(incomplete), None);
    assert_eq!(
        sample(disks(&[("disk_reads", [0, 0]), ("disk_read_ns", [0, 10])])),
        None
    );
    assert_eq!(
        sample(disks(&[("disk_reads", [0, 1]), ("disk_read_ns", [0, 0])])),
        None
    );
}

#[test]
fn one_disk_cannot_supply_the_time_for_another_disks_reads() {
    // The second disk timed two milliseconds but completed no reads.
    let latency = read(
        Line::DiskReadLatency,
        disks(&[
            ("disk_reads", [1, 0]),
            ("disk_read_ns", [1_000_000, 2_000_000]),
        ]),
    );

    assert_eq!(latency, None);
}

#[test]
fn a_disk_s_latency_is_its_time_over_its_operations() {
    // Goal: the storage latency line is the disks' summed request time over their summed
    // operations, in milliseconds, and none where operations completed without time, as the
    // viewer's point_rates_mean reads it.
    // Method: 10 and 30 reads taking 20 and 60 ms in all, then disk 1's 30 reads with no time.
    let latency = read(
        Line::DiskReadLatency,
        disks(&[
            ("disk_reads", [10, 30]),
            ("disk_read_ns", [20_000_000, 60_000_000]),
        ]),
    );
    let no_time = read(
        Line::DiskReadLatency,
        disks(&[("disk_reads", [10, 30]), ("disk_read_ns", [20_000_000, 0])]),
    );

    assert_eq!((latency, no_time), (Some(2.0), None));
}

#[test]
fn the_battery_lines_read_its_charge_power_charging_health_cycles_and_adapter() {
    // Goal: the battery charts and cards read its charge over its full charge in percent, its
    // power from its signed current and voltage in watts, whether it charges, its full charge
    // over its design in percent, its charge cycles and its adapter's rating in watts, as the
    // viewer's battery metrics read them.
    // Method: 3,000 of 4,000 mAh, discharging 1,500 mA at 12,000 mV, not charging, a full charge
    // of 3,800 mAh of a 4,000 mAh design, after 11 cycles, on a 96 W adapter.
    let machine = vec![
        value("battery_charge_current", 0, 3_000),
        value("battery_charge_maximum", 0, 4_000),
        value("battery_full_charge_capacity", 0, 3_800),
        value("battery_design_capacity", 0, 4_000),
        value("battery_cycle_count", 0, 11),
        value("battery_charging", 0, 0),
        value("battery_voltage_mv", 0, 12_000),
        value("battery_current_ma", 0, -1_500),
        value("battery_adapter_watts", 0, 96),
    ];

    let lines = [
        Line::BatteryCharge,
        Line::BatteryPower,
        Line::BatteryCharging,
        Line::BatteryHealth,
        Line::BatteryCycles,
        Line::BatteryAdapter,
    ]
    .map(|line| read(line, machine.clone()));

    assert_eq!(
        lines,
        [
            Some(75.0),
            Some(-18.0),
            Some(0.0),
            Some(95.0),
            Some(11.0),
            Some(96.0)
        ]
    );
}

/// A second of every reading a line reads: two CPUs of two levels, their core states and
/// clocks, two fans, two interfaces, two disks and one value of every other reading.
pub(crate) fn full_second() -> (Vec<MachineValue>, Vec<Label>) {
    let mut machine = Vec::new();
    machine.extend(cpu_ticks(0, [10, 10, 0, 80]));
    machine.extend(cpu_ticks(1, [30, 10, 10, 50]));
    machine.extend([core_state(0, 0, 400), core_state(1, 0, 600)]);
    machine.extend([
        value("memory_anonymous_bytes", 0, 3_000),
        value("memory_purgeable_bytes", 0, 1_000),
    ]);
    machine.extend(disks(&[
        ("disk_read_bytes", [100, 300]),
        ("disk_written_bytes", [200, 400]),
        ("disk_reads", [1, 3]),
        ("disk_writes", [2, 4]),
        ("disk_read_ns", [1_000, 3_000]),
        ("disk_write_ns", [2_000, 4_000]),
        ("disk_read_errors", [0, 1]),
        ("disk_write_errors", [1, 0]),
    ]));
    for reading in crate::machine::MACHINE_READINGS {
        let taken = machine
            .iter()
            .any(|value| value.series.reading == reading.code);
        if !taken {
            for instance in 0..reading.instances.min(2) {
                let raw = i64::from(reading.code) * 100 + i64::from(instance) + 1;
                let one = match reading.kind {
                    Kind::Float => float(reading.name, instance, 1.5),
                    Kind::Gauge if (128..=130).contains(&reading.code) => {
                        value(reading.name, instance, 50)
                    }
                    _ => value(reading.name, instance, raw),
                };
                machine.push(one);
            }
        }
    }
    let labels = vec![clock(0, 0, 1_000_000), clock(1, 0, 3_000_000)];
    (sorted(machine), labels)
}

/// Every line `line_each` visits of the full second.
pub(crate) fn full_second_lines() -> Vec<Line> {
    let (machine, labels) = full_second();
    let readings = SecondReadings::new(&FOLLOWING, &machine, Some([1, 1]), &labels);
    let mut lines = Vec::new();
    line_each(&readings, |line| lines.push(line));
    lines
}

#[test]
fn the_recording_cpu_is_the_recording_process_s_cpu_time_over_the_elapsed_time() {
    // Goal: the recording's CPU line is the CPU time the recording process spent over the
    // second's elapsed time, in percent of one core, as the Self page states its cost.
    // Method: 25 ms of CPU time over half a second.
    let half = Tick {
        elapsed_ns: Some(500_000_000),
        ..FOLLOWING
    };
    let machine = [value("recording_cpu_ns", 0, 25_000_000)];

    let share = line_value(Line::RecordingCpu, &second(&half, &machine, None));

    assert_eq!(share, Some(5.0));
}

#[test]
fn the_recording_footprint_is_the_recording_process_s_footprint_as_read() {
    // Goal: the recording's memory line is the recording process's footprint as read, as the
    // Self page states its cost.
    // Method: a footprint of 64 MiB.
    let bytes = read(
        Line::RecordingFootprint,
        vec![value("recording_footprint_bytes", 0, 64 << 20)],
    );

    assert_eq!(bytes, Some(67_108_864.0));
}

#[test]
fn every_line_a_second_holds_reads_a_value_from_it() {
    // Goal: the full second holds every reading, so each line it visits reads a value from it,
    // which shows each line's function reads the readings the catalog names.
    // Method: each visited line of the full second.
    let (machine, labels) = full_second();
    let readings = SecondReadings::new(&FOLLOWING, &machine, Some([1, 1]), &labels);

    let missing: Vec<Line> = full_second_lines()
        .into_iter()
        .filter(|&line| line_value(line, &readings).is_none())
        .collect();

    assert_eq!(missing, []);
}

#[test]
fn line_each_visits_each_cpu_fan_level_and_window_and_every_other_line_once() {
    // Goal: a seal summarizes every line a second holds, so `line_each` visits each CPU and fan
    // the second read, both levels, the three load average windows and every one-series line,
    // each once.
    // Method: the full second's two CPUs and two fans.
    let lines = full_second_lines();

    let mut codes: Vec<(u16, u32)> = lines
        .iter()
        .map(|line| (line.code(), line.instance()))
        .collect();
    codes.sort_unstable();
    codes.dedup();

    assert_eq!(codes.len(), lines.len());
    assert_eq!(lines.len(), LINE_CODES_COUNT + 6);
    for line in [
        Line::LogicalCpuBusy(1),
        Line::FanSpeed(1),
        Line::CpuLevelFrequency(CpuLevel::Slower),
        Line::LoadAverage(LoadWindow::Fifteen),
        Line::BatteryCharging,
    ] {
        assert!(lines.contains(&line), "{line:?}");
    }
}

#[test]
fn each_line_reads_the_readings_its_catalog_names_and_no_other() {
    // Goal: a reader decodes only the readings `line_readings` names, and their labels only for a
    // line `line_reads_labels` names, so each line reads the same value from those alone as from
    // the whole second. Method: each line of the full second, read again from the values of its
    // readings, and their labels where the catalog says the line reads them.
    let (machine, labels) = full_second();
    let whole = SecondReadings::new(&FOLLOWING, &machine, Some([1, 1]), &labels);

    for line in full_second_lines() {
        let own: Vec<MachineValue> = machine
            .iter()
            .filter(|value| line_readings(line).contains(&value.series.reading))
            .copied()
            .collect();
        let own_labels = if line_reads_labels(line) {
            labels.as_slice()
        } else {
            &[]
        };
        let alone = SecondReadings::new(&FOLLOWING, &own, Some([1, 1]), own_labels);

        assert_eq!(
            line_value(line, &alone),
            line_value(line, &whole),
            "{line:?}"
        );
    }
}

#[test]
fn a_line_that_reads_labels_shares_no_reading_with_a_line_that_does_not() {
    // Goal: a reader that cannot decode a minute's labels draws the readings of the lines that
    // read labels as a gap, so no line that reads no label reads one of those readings and loses
    // its values with them. Method: the readings of every line of the full second.
    let lines = full_second_lines();
    let labelled: Vec<u16> = lines
        .iter()
        .filter(|&&line| line_reads_labels(line))
        .flat_map(|&line| line_readings(line).iter().copied())
        .collect();

    let sharing: Vec<Line> = lines
        .into_iter()
        .filter(|&line| !line_reads_labels(line))
        .filter(|&line| {
            line_readings(line)
                .iter()
                .any(|reading| labelled.contains(reading))
        })
        .collect();

    assert_ne!(labelled, Vec::new());
    assert_eq!(sharing, Vec::new());
}

#[test]
fn each_line_s_code_and_instance_name_it_and_no_other() {
    // Goal: a summary column names its line by a code and an instance, so each pair names one
    // line and each line one pair (docs/recording-format.md, Versions).
    // Method: every code, each with the first instances and the last a per-instance line has.
    let mut named = 0_usize;
    for code in 0..=u16::MAX {
        for instance in [0, 1, 2, 3, 9, 1_023, 1_024, u32::MAX] {
            if let Some(line) = Line::of(code, instance) {
                assert_eq!((line.code(), line.instance()), (code, instance));
                named += 1;
            }
        }
    }

    // Every line at instance 0. At 1 the slower level's two lines, a load window, a CPU and a
    // fan; at 2 a load window, a CPU and a fan; at 3 and 9 a CPU and a fan; and CPU 1,023.
    assert_eq!(named, LINE_CODES_COUNT + 5 + 3 + 2 + 2 + 1);
}

#[test]
fn the_line_codes_number_line_codes_count() {
    // Goal: a period build makes room for one summary of each line code, so the count it sizes
    // that room by is the count of codes some line has.
    // Method: every code, kept where it names a line at instance 0, which every line has.
    let codes = (0..=u16::MAX).filter(|&code| Line::of(code, 0).is_some());

    assert_eq!(codes.count(), LINE_CODES_COUNT);
}

#[test]
fn a_line_s_code_has_the_instances_its_line_names() {
    // Goal: a summary column of a line is checked against the instances the line has.
    // Method: the instances at each edge of a line of each fan, of a line of each performance
    // level and of a line of one series.
    let of = |line: Line| LineCode::of(line.code()).unwrap();
    let fans = of(Line::FanSpeed(0));
    let levels = of(Line::CpuLevelBusy(CpuLevel::Fastest));
    let busy = of(Line::CpuBusy);

    assert_eq!([fans.has(FANS_MAX - 1), fans.has(FANS_MAX)], [true, false]);
    assert_eq!([levels.has(1), levels.has(2)], [true, false]);
    assert_eq!([busy.has(0), busy.has(1)], [true, false]);
}

#[test]
fn a_code_this_build_does_not_know_names_no_line() {
    // Goal: a column of a line this build does not know is not read.
    // Method: an unknown code, parsed.
    assert_eq!(LineCode::of(u16::MAX), None);
}
