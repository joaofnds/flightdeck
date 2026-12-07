use super::{CpuLevel, Line, SecondReadings, line_value};
use crate::machine::code;
use crate::second::{MachineValue, Series, Tick};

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
    std::array::from_fn(|index| MachineValue {
        series: Series {
            reading: code(names[index]),
            instance: cpu,
        },
        value: values[index],
    })
}

/// Three CPUs, the two of the slower level first: 0%, 50% and 100% busy.
fn three_cpus() -> Vec<MachineValue> {
    let mut machine = Vec::new();
    machine.extend(cpu_ticks(0, [0, 0, 0, 100]));
    machine.extend(cpu_ticks(1, [20, 20, 10, 50]));
    machine.extend(cpu_ticks(2, [100, 0, 0, 0]));
    machine.sort_by_key(|value| value.series);
    machine
}

#[test]
fn cpu_busy_is_busy_ticks_over_all_ticks_of_every_cpu() {
    // Goal: the CPU chart's line is the share of every CPU's ticks that were busy, user, system
    // and nice, as the viewer's machine percent reads it.
    // Method: three CPUs with 0, 50 and 100 busy ticks of 100 each.
    let machine = three_cpus();
    let second = SecondReadings {
        tick: &FOLLOWING,
        machine: &machine,
        levels: None,
    };

    let busy = line_value(Line::CpuBusy, &second);

    assert_eq!(busy, Some(50.0));
}

#[test]
fn each_level_reads_the_mean_busy_share_of_its_own_cpus() {
    // Goal: each performance level's line is the mean busy share of its own CPUs, the slower
    // level's CPUs at the lowest indices, as the viewer's level_busy reads them.
    // Method: one fastest CPU at 100% and two slower CPUs at 0% and 50%.
    let machine = three_cpus();
    let second = SecondReadings {
        tick: &FOLLOWING,
        machine: &machine,
        levels: Some([1, 2]),
    };

    let fastest = line_value(Line::CpuLevelBusy(CpuLevel::Fastest), &second);
    let slower = line_value(Line::CpuLevelBusy(CpuLevel::Slower), &second);

    assert_eq!((fastest, slower), (Some(100.0), Some(25.0)));
}

#[test]
fn a_tick_without_elapsed_time_reads_no_line() {
    // Goal: a run's first tick and a tick after a missed one break every line, since a rate
    // needs the time since the tick before (docs/recording-format.md, What one second holds).
    // Method: the three CPUs of a tick with no elapsed time.
    let machine = three_cpus();
    let first = Tick {
        elapsed_ns: None,
        ..FOLLOWING
    };
    let second = SecondReadings {
        tick: &first,
        machine: &machine,
        levels: Some([1, 2]),
    };

    let busy = line_value(Line::CpuBusy, &second);
    let fastest = line_value(Line::CpuLevelBusy(CpuLevel::Fastest), &second);

    assert_eq!((busy, fastest), (None, None));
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
    let second = SecondReadings {
        tick: &FOLLOWING,
        machine: &machine,
        levels: Some([1, 2]),
    };

    let busy = line_value(Line::CpuBusy, &second);

    assert_eq!(busy, None);
}

#[test]
fn levels_that_do_not_cover_the_cpus_read_no_level() {
    // Goal: a recording whose CPUs the levels do not cover reads no level, since its CPUs cannot
    // be placed in one, and still reads every CPU's share.
    // Method: levels of four CPUs against three recorded CPUs.
    let machine = three_cpus();
    let second = SecondReadings {
        tick: &FOLLOWING,
        machine: &machine,
        levels: Some([2, 2]),
    };

    let fastest = line_value(Line::CpuLevelBusy(CpuLevel::Fastest), &second);
    let busy = line_value(Line::CpuBusy, &second);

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
    let second = SecondReadings {
        tick: &FOLLOWING,
        machine: &machine,
        levels: Some([1, 2]),
    };

    let fastest = line_value(Line::CpuLevelBusy(CpuLevel::Fastest), &second);
    let busy = line_value(Line::CpuBusy, &second);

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
    machine.sort_by_key(|value| value.series);
    let second = SecondReadings {
        tick: &FOLLOWING,
        machine: &machine,
        levels: None,
    };

    let busy = line_value(Line::CpuBusy, &second);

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
    let second = SecondReadings {
        tick: &FOLLOWING,
        machine: &machine,
        levels: None,
    };

    let busy = line_value(Line::CpuBusy, &second);

    assert_eq!(busy, None);
}
