//! What the names of single readings stand for, said under the pointer to a reader who does not
//! know them, and whether to mind them.

#[cfg(test)]
#[path = "live_words_tests.rs"]
mod tests;

/// Each name and what it stands for. A graph gives some a shorter name than This Mac does.
const WORDS: [(&str, &str); 20] = [
    ("Load", LOAD),
    ("Load average", LOAD_THREE),
    ("Flightdeck recorder", RECORDER),
    ("Cached", CACHED),
    ("Cached files", CACHED),
    ("Given back by apps", GIVEN_BACK),
    ("Compressed", COMPRESSED),
    ("Locked by macOS", LOCKED),
    ("Swap", SWAP),
    ("Pressure", PRESSURE),
    ("Memory pressure", PRESSURE),
    ("Open files", OPEN_FILES),
    ("Thermal state", THERMAL),
    ("Battery health", HEALTH),
    ("Charge cycles", CYCLES),
    ("Memory footprint", FOOTPRINT),
    ("Resident memory", RESIDENT),
    ("Free memory", FREE),
    ("Network in", NETWORK),
    ("Network out", NETWORK),
];

const LOAD: &str = "The work running or waiting for a core, on average over a minute. Once it \
                    passes the number of cores, some of it waits.";
const LOAD_THREE: &str = "The work running or waiting for a core, on average over 1, 5 and 15 \
                          minutes. Once it passes the number of cores, some of it waits.";
const RECORDER: &str = "The part of Flightdeck that takes the readings every second.";
const CACHED: &str = "Files macOS keeps in memory to have them at hand. Apps get the room back \
                      when they need it.";
const GIVEN_BACK: &str = "Memory apps no longer need. macOS takes it back once memory runs short.";
const COMPRESSED: &str = "Memory macOS pressed together so that it takes less room, which puts \
                          off moving any to disk.";
const LOCKED: &str = "Memory that has to stay in RAM, most of it macOS's own. None of it is \
                      compressed or moved to disk.";
const SWAP: &str = "Memory macOS moved to disk because RAM ran short. If it keeps growing, the \
                    Mac needs more memory than it has.";
const PRESSURE: &str = "How macOS itself judges memory. At warning and at critical it asks apps \
                        to use less.";
const OPEN_FILES: &str = "The files, connections and the like that every program has open, and \
                          how much of what macOS allows that is.";
const THERMAL: &str = "How macOS itself judges the heat, from nominal through fair and serious \
                       to critical.";
const HEALTH: &str = "What the battery holds when full, as a part of what it was made to hold.";
const CYCLES: &str = "How many times over the battery has given all it holds.";
const FOOTPRINT: &str = "The memory macOS counts as this process's own, as Activity Monitor \
                         does. What is compressed or moved to disk counts too.";
const RESIDENT: &str = "The memory this process has in RAM. What it shares with other processes \
                        counts in full.";
const FREE: &str = "Memory nothing uses yet. macOS keeps little of it, since it fills what is \
                    left with files.";

const NETWORK: &str = "What macOS counted at this process's connections in this second. Some web \
                       traffic can be missing.";

const SENSOR_PROCESSOR: &str = "A sensor on the processor. macOS names it only by these four \
                                characters.";
const SENSOR_GRAPHICS: &str = "A sensor on the graphics. macOS names it only by these four \
                               characters.";
const SENSOR_ELSEWHERE: &str = "A sensor macOS names only by these four characters, without \
                                saying where it is.";

/// Said of how long the times something came back lasted together, since each goes on under what it
/// went over.
pub(crate) const IN_ALL: &str = "How long these times lasted together. What a minute read on \
                                 average counts, so a burst of a few seconds counts only if it \
                                 did as much as a whole busy minute. A time goes on until it has \
                                 settled for a few minutes, so its average can be lower than what \
                                 it went over.";
/// As `IN_ALL`, of a verdict of macOS, which one second is enough to tell of.
pub(crate) const IN_ALL_PRESSURE: &str = "How long these times lasted together. Where macOS \
                                          warned again within ten minutes, the calm in between \
                                          counts too.";

/// What the reading called `name` is, none where its name says it all.
pub(crate) fn words(name: &str) -> Option<&'static str> {
    let named = WORDS.iter().find(|(word, _)| *word == name);
    named.map(|(_, says)| *says)
}

/// What the temperature sensor called `name` measures, as far as its name tells. Its first letters
/// stand for the part they do in the graph of temperatures, which `smc` found by warming each.
pub(crate) fn sensor_words(name: &str) -> &'static str {
    match name.get(..2) {
        Some("Tp" | "Tm") => SENSOR_PROCESSOR,
        Some("Tg") => SENSOR_GRAPHICS,
        _ => SENSOR_ELSEWHERE,
    }
}
