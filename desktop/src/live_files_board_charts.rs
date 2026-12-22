//! The board's charts of the whole Mac, which its charts by App stand beside.
use super::super::{
    FAN_MEAN_KEY, GIBIBYTE, PerformanceLevel, Reading, Specification, level_line_name, reading,
    specification,
};
use crate::charts::board::{BoardPlot, Limit};
use crate::live_board_ids as id;

/// The colors of a chart's lines, the first the one to read first. Color on a board names an App,
/// so a chart of the Mac's parts takes none.
const PLAIN: [&str; 3] = ["#eef0f4", "#9aa1af", "#666d7b"];
/// The colors of what comes in and what goes out.
const INWARD: &str = "#dcc79a";
const OUTWARD: &str = "#94876b";
const PROCESSOR_HEAT: &str = "#ff9d5c";
/// The opacity under a line that stands alone, and under each side of a mirrored chart.
const FILL_ALONE: f32 = 0.13;
const FILL_MIRRORED: f32 = 0.55;

const PERCENT_LIMITS: [Limit; 4] = [
    Limit::of(10.0, 5.0),
    Limit::of(20.0, 10.0),
    Limit::of(40.0, 20.0),
    Limit::of(100.0, 50.0),
];

pub(super) fn board_specifications(levels: Option<&[PerformanceLevel; 2]>) -> Vec<Specification> {
    vec![
        network(),
        alone(
            (id::GRAPHICS, "Graphics", "%"),
            reading("gpu_active_percent", "Graphics", PLAIN[0], 1.0),
            (&PERCENT_LIMITS, 0.0),
        ),
        temperature(),
        clock(levels),
        alone(
            (id::FANS, "Fans", "rpm"),
            reading(FAN_MEAN_KEY, "Fans", PLAIN[0], 1.0),
            (&[Limit::of(4000.0, 2000.0), Limit::of(8000.0, 4000.0)], 0.0),
        ),
        load(),
        operations(),
        alone(
            (id::BATTERY, "Battery", "%"),
            Reading {
                resource: Some("battery"),
                ..reading("charge_percent", "Charge", PLAIN[0], 1.0)
            },
            (&[Limit::of(100.0, 50.0)], 0.0),
        ),
        alone(
            (id::SWAP, "Swap", "GB"),
            reading("swap_used_bytes", "Swap", PLAIN[0], GIBIBYTE),
            (&[], 1.0),
        ),
        alone(
            (id::PAGE_INS, "Page-ins", "/s"),
            reading("memory_pageins_per_second", "Page-ins", PLAIN[0], 1.0),
            (&[], 100.0),
        ),
        packets(),
    ]
}

/// A chart of one line, filled down to zero.
fn alone(
    (id, title, unit): (&'static str, &'static str, &'static str),
    line: Reading,
    (limits, top_min): (&[Limit], f32),
) -> Specification {
    Specification {
        fill: FILL_ALONE,
        board: Some(plot(limits, top_min)),
        ..specification(id, title, unit, vec![line])
    }
}

/// A chart of what comes in, above zero, and what goes out, below it.
fn mirrored(
    (id, title, unit): (&'static str, &'static str, &'static str),
    lines: [Reading; 2],
    top_min: f32,
) -> Specification {
    let [inward, mut outward] = lines;
    outward.negative = true;
    Specification {
        fill: FILL_MIRRORED,
        board: Some(BoardPlot {
            mirrored: true,
            ..plot(&[], top_min)
        }),
        ..specification(id, title, unit, vec![inward, outward])
    }
}

/// A chart of lines that cross, with no fill to hide one behind another.
fn crossing(
    (id, title, unit): (&'static str, &'static str, &'static str),
    lines: Vec<Reading>,
    (limits, top_min): (&[Limit], f32),
) -> Specification {
    Specification {
        fill: 0.0,
        board: Some(plot(limits, top_min)),
        ..specification(id, title, unit, lines)
    }
}

fn plot(limits: &[Limit], top_min: f32) -> BoardPlot {
    BoardPlot {
        limits: limits.to_vec(),
        top_min,
        all: None,
        mirrored: false,
        ends_only: true,
    }
}

fn network() -> Specification {
    mirrored(
        (id::NETWORK, "Network", "MB/s"),
        [
            reading("network_rx_bps", "In", INWARD, 1e6),
            reading("network_tx_bps", "Out", OUTWARD, 1e6),
        ],
        0.1,
    )
}

fn packets() -> Specification {
    mirrored(
        (id::PACKETS, "Packets", "/s"),
        [
            reading("network_rx_packets_per_second", "In", INWARD, 1.0),
            reading("network_tx_packets_per_second", "Out", OUTWARD, 1.0),
        ],
        100.0,
    )
}

fn operations() -> Specification {
    let operation = |key, name, color| Reading {
        resource: Some("storage"),
        ..reading(key, name, color, 1.0)
    };
    mirrored(
        (id::OPERATIONS, "Disk operations", "/s"),
        [
            operation("read_ops_per_second", "Read", INWARD),
            operation("write_ops_per_second", "Written", OUTWARD),
        ],
        100.0,
    )
}

fn temperature() -> Specification {
    crossing(
        (id::TEMPERATURE, "Temperature", "°"),
        vec![
            reading("gpu_celsius", "Graphics", PLAIN[1], 1.0),
            reading("cpu_celsius", "Processor", PROCESSOR_HEAT, 1.0),
        ],
        (&[Limit::of(120.0, 40.0)], 0.0),
    )
}

fn clock(levels: Option<&[PerformanceLevel; 2]>) -> Specification {
    let lines = [(1, PLAIN[1]), (0, PLAIN[0])].map(|(index, color)| {
        let mut line = reading("cpu_level_ghz", "", color, 1.0);
        line.name = level_line_name(levels, index, |level| level.name.as_str());
        line.channel = Some(index);
        line
    });
    crossing(
        (id::CLOCK, "Clock", "GHz"),
        lines.into(),
        (&[Limit::of(5.0, 2.5)], 0.0),
    )
}

fn load() -> Specification {
    let lines = [(2, "15 min"), (1, "5 min"), (0, "1 min")].map(|(channel, name)| {
        let mut line = reading("load_average", name, PLAIN[channel], 1.0);
        line.channel = Some(channel);
        line
    });
    crossing((id::LOAD, "Load average", ""), lines.into(), (&[], 10.0))
}
