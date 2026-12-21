//! The readings a page would show that Flightdeck never records, so the page draws no chart or
//! card for them and names them, with why, in one line under its title.

/// The line under the title of `route`'s page naming each reading it leaves out, or `None` where
/// the page records everything it shows.
#[must_use]
pub fn unrecorded_line(route: &str) -> Option<String> {
    let readings = unrecorded_line_readings(route);
    if readings.is_empty() {
        return None;
    }

    let named: Vec<String> = readings
        .iter()
        .map(|reading| format!("{} ({})", reading.name, reading.reason))
        .collect();
    Some(format!("Not recorded: {}.", named.join(", ")))
}

/// A reading Flightdeck never records, as the page names it, and why it does not.
struct Unrecorded {
    name: &'static str,
    reason: &'static str,
}

const GPU_FREQUENCY: Unrecorded = Unrecorded {
    name: "GPU active frequency",
    reason: "Flightdeck does not read it yet",
};
/// Why Flightdeck leaves GPU time out by App and by process: the driver's clients report it, but
/// a client's process ID cannot tell which process made it once macOS reuses that ID.
const GPU_TIME_REASON: &str = "macOS names each GPU client only by a process ID it reuses, so \
    Flightdeck cannot tie it to one process";
const GPU_TIME_BY_APP: Unrecorded = Unrecorded {
    name: "GPU time by app",
    reason: GPU_TIME_REASON,
};
const NETWORK_BY_APP: Unrecorded = Unrecorded {
    name: "network traffic by app",
    reason: "Flightdeck does not read it per app yet",
};
const NETWORK_BY_APP_OR_PROCESS: Unrecorded = Unrecorded {
    name: "network traffic by app or process",
    reason: "Flightdeck does not read it per process yet",
};
const GPU_TIME_BY_APP_OR_PROCESS: Unrecorded = Unrecorded {
    name: "GPU time by app or process",
    reason: GPU_TIME_REASON,
};
const FILES_AND_SOCKETS_BY_PROCESS: Unrecorded = Unrecorded {
    name: "open files and sockets by process",
    reason: "Flightdeck does not read them per process yet",
};
const PAGES_WRITTEN_OUT_IN_BYTES: Unrecorded = Unrecorded {
    name: "pages written out in bytes",
    reason: "Flightdeck counts them only in pages",
};
const MEMORY_TEMPERATURE: Unrecorded = Unrecorded {
    name: "memory temperature",
    reason: "Flightdeck does not read it yet",
};
const STORAGE_TEMPERATURE: Unrecorded = Unrecorded {
    name: "storage temperature",
    reason: "Flightdeck does not read it yet",
};
const AREA_TEMPERATURES: Unrecorded = Unrecorded {
    name: "temperatures by physical area",
    reason: "SMC keys do not reliably identify sensor locations",
};

fn unrecorded_line_readings(route: &str) -> &'static [Unrecorded] {
    match route {
        "overview" => &[NETWORK_BY_APP, GPU_TIME_BY_APP],
        "apps" => &[
            NETWORK_BY_APP_OR_PROCESS,
            GPU_TIME_BY_APP_OR_PROCESS,
            FILES_AND_SOCKETS_BY_PROCESS,
        ],
        "gpu" => &[GPU_FREQUENCY, GPU_TIME_BY_APP],
        "network" => &[NETWORK_BY_APP],
        "memory" => &[PAGES_WRITTEN_OUT_IN_BYTES, MEMORY_TEMPERATURE],
        "storage" => &[STORAGE_TEMPERATURE],
        "energy" => &[AREA_TEMPERATURES],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::unrecorded_line;

    macro_rules! records_everything_case {
        ($name:ident, $route:literal) => {
            #[test]
            fn $name() {
                // Goal: a page that records every reading it shows carries no line naming what
                // it does not record. Method: ask for the line of the page's route.
                assert_eq!(unrecorded_line($route), None);
            }
        };
    }

    records_everything_case!(the_cpu_page_names_nothing_unrecorded, "cpu");
    records_everything_case!(the_battery_page_names_nothing_unrecorded, "battery");
    records_everything_case!(the_computer_page_names_nothing_unrecorded, "computer");
    records_everything_case!(the_self_monitoring_page_names_nothing_unrecorded, "self");
}
