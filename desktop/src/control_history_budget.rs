//! CPU bounds for the Settings recording trial, judged in cycles, since the time the same work
//! takes depends on the clock of the cores macOS picks for it. Each counter was read somewhere
//! in its sample's awake interval, possibly on different calls.
use collector::benchmark::{Children, ListingRead, SAVING_TICKS, TARGETS, Workload};
use listing::Listing;
use serde_json::{Value, json};

#[path = "control_history_listing.rs"]
mod listing;

#[derive(Clone, Copy, Debug)]
pub(super) struct Sample {
    pub start_ns: u64,
    pub end_ns: u64,
    pub recorder_ns: u64,
    pub helper_ns: u64,
    pub cycles: u64,
    /// What is known about child CPU at the tracker cut (`end_ns`).
    pub children: Children,
}

#[derive(Clone, Copy)]
pub(super) struct Totals<'a> {
    pub lifetime_ns: u64,
    pub missing_queries: u16,
    pub builder: bool,
    pub workload: Workload,
    pub listings: &'a [ListingRead],
}

/// The cuts around the second a burst's events arrive in and those the recorder saves them in.
#[derive(Clone, Copy)]
pub(super) struct Burst {
    pub cuts_ns: [u64; SAVING_TICKS + 2],
    pub events: u64,
}

impl Burst {
    /// Its events all arrive just before this cut.
    fn arrived_ns(&self) -> u64 {
        self.cuts_ns[1]
    }
}

// Each cumulative child counter is converted from ticks once. Subtracting
// two such readings can lose less than one nanosecond at either end.
const ROUNDING_NS: u64 = 1;
const SECOND_NS: u64 = 1_000_000_000;
const MINUTE_NS: u64 = 60 * SECOND_NS;
const MINUTE_LIMIT_PPM: u64 = 50_000;

/// The highest clock of an M5 Pro's Performance cores, the cores macOS runs the app's recorder on.
/// Every limit is a share of the cycles one of them turns at it.
const FULL_SPEED_HZ: u64 = 4_380_000_000;
/// The lowest and the highest clock of an M5 Pro's cores of either kind, both the Super cores'.
/// macOS gives the time of a child that runs as root and not its cycles, so they lie between.
const CHILD_HZ: [u64; 2] = [1_308_000_000, 4_608_000_000];
const _: () = assert!(CHILD_HZ[0] < FULL_SPEED_HZ);
const _: () = assert!(FULL_SPEED_HZ < CHILD_HZ[1]);

/// The cycles of work that took `ns` on cores nobody names, at least and at most.
fn cycle_bounds(ns: u64) -> Result<[u64; 2], String> {
    let [slowest, fastest] = CHILD_HZ.map(|hz| u128::from(ns) * u128::from(hz));
    let second = u128::from(SECOND_NS);
    let cycles = |count| u64::try_from(count).map_err(|_| "cycles overflow".to_owned());
    Ok([cycles(slowest / second)?, cycles(fastest.div_ceil(second))?])
}

pub(super) fn report(
    samples: &[Sample],
    from_ns: u64,
    to_ns: u64,
    bursts: &[Burst],
    totals: Totals<'_>,
) -> Result<Value, String> {
    report_check(samples, from_ns, to_ns, bursts)?;
    if totals.workload == Workload::Full {
        report_check_cycles(&samples[samples.len() - 1])?;
    }
    let readings = Readings::new(samples, &totals)?;
    let duration_ns = to_ns - from_ns;
    let recovery = bursts
        .last()
        .filter(|burst| to_ns - burst.arrived_ns() >= MINUTE_NS);
    // Each target includes the native events admitted before the tracker cut.
    let sequence = bursts.iter().map(|burst| burst.events).eq(TARGETS);
    let complete = duration_ns >= 5 * MINUTE_NS
        && sequence
        && recovery.is_some()
        && totals.missing_queries == 0;
    let mut measured = if complete {
        Verdict::Pass
    } else {
        Verdict::Inconclusive
    };
    let rows = report_bursts(&readings, bursts, &mut measured)?;
    let mut result = json!({
        "from_ns": from_ns, "to_ns": to_ns, "duration_ns": duration_ns,
        "complete": complete, "sequence": sequence, "bursts": rows,
        "missing_network_queries": totals.missing_queries,
        "samples": samples.len(), "child_cuts": readings.settled_cuts,
        "live_child_cuts": readings.live_cuts,
        "listings": readings.listings.iter().map(Listing::report).collect::<Vec<_>>(),
        "lifetime_ns": totals.lifetime_ns, "extra_builder": totals.builder,
        "lifetime_outside_live_samples_upper_ns": readings.remainder,
        "full_speed_hz": FULL_SPEED_HZ, "child_hz": CHILD_HZ,
        "max_gap_ns": samples.windows(2).map(|pair| pair[1].start_ns - pair[0].end_ns).max(),
        "max_read_ns": samples.iter().map(|sample| sample.end_ns - sample.start_ns).max(),
    });
    let limit = Some(MINUTE_LIMIT_PPM);
    if duration_ns >= MINUTE_NS {
        result["rolling_minute"] =
            rolling(&readings, from_ns, to_ns)?.report(limit, &mut measured)?;
        result["last_minute"] =
            bounds(&readings, to_ns - MINUTE_NS, to_ns)?.report(limit, &mut measured)?;
    }
    if let Some(burst) = recovery {
        let from = burst.arrived_ns();
        result["recovery_minute"] =
            bounds(&readings, from, from + MINUTE_NS)?.report(limit, &mut measured)?;
    }
    result["measured_verdict"] = measured.name().into();
    result["verdict"] = match totals.workload {
        Workload::Smoke => "smoke",
        Workload::Full => measured.name(),
    }
    .into();
    if totals.workload == Workload::Full && duration_ns >= MINUTE_NS {
        readings.include_edges(&mut result, from_ns, to_ns, totals.builder)?;
    }
    Ok(result)
}

fn report_check(
    samples: &[Sample],
    from_ns: u64,
    to_ns: u64,
    bursts: &[Burst],
) -> Result<(), String> {
    // At 20 ms per observation there is room for ten minutes.
    if !(2..=30_000).contains(&samples.len()) || bursts.len() > TARGETS.len() {
        return Err("invalid CPU sample or burst count".into());
    }
    let last = &samples[samples.len() - 1];
    if from_ns >= to_ns || samples[0].end_ns > from_ns || last.start_ns < to_ns {
        return Err("CPU samples do not bracket the run".into());
    }
    if samples.iter().any(|sample| sample.start_ns > sample.end_ns)
        || samples.windows(2).any(|pair| {
            pair[0].end_ns > pair[1].start_ns
                || pair[0].start_ns == pair[1].end_ns
                || pair[0].recorder_ns > pair[1].recorder_ns
                || pair[0].helper_ns > pair[1].helper_ns
                || pair[0].cycles > pair[1].cycles
        })
        || last.recorder_ns.checked_add(last.helper_ns).is_none()
    {
        return Err("invalid CPU sample times or counters".into());
    }
    let mut previous = from_ns;
    for burst in bursts {
        if burst.cuts_ns[0] < previous
            || burst.cuts_ns[SAVING_TICKS + 1] > to_ns
            || !burst.cuts_ns.is_sorted_by(|one, next| one < next)
        {
            return Err("burst times overlap or lie outside CPU measurements".into());
        }
        previous = burst.arrived_ns();
    }
    Ok(())
}

/// A virtual Mac can give the time of a process and no cycles, which would pass any limit.
fn report_check_cycles(last: &Sample) -> Result<(), String> {
    let [slowest, _] = cycle_bounds(last.recorder_ns + last.helper_ns)?;
    if last.cycles < slowest {
        return Err(format!(
            "macOS counted {} cycles where the slowest core turns {slowest}",
            last.cycles
        ));
    }
    Ok(())
}

struct Readings<'a> {
    samples: &'a [Sample],
    /// The least and the most child CPU known at a time, each growing with it.
    floors: Vec<(u64, u64)>,
    ceilings: Vec<(u64, u64)>,
    /// From the second to the last cut of each time the listing slept and no other child ran.
    rests: Vec<(u64, u64)>,
    settled_cuts: usize,
    live_cuts: usize,
    listings: Vec<Listing>,
    remainder: u64,
}

impl<'a> Readings<'a> {
    fn new(samples: &'a [Sample], totals: &Totals<'_>) -> Result<Self, String> {
        let last = samples.last().ok_or("missing final CPU")?;
        let upper = totals
            .lifetime_ns
            .checked_add(ROUNDING_NS)
            .ok_or("lifetime CPU overflow")?;
        // Never add the live descriptor worker a second time through the reaped total.
        let remainder = upper
            .checked_sub(last.recorder_ns + last.helper_ns)
            .ok_or("reaped CPU does not cover the metered processes")?;
        let mut readings = Self {
            samples,
            floors: Vec::new(),
            ceilings: Vec::new(),
            rests: Vec::new(),
            settled_cuts: 0,
            live_cuts: 0,
            listings: Vec::new(),
            remainder,
        };
        // A builder may span any cut. Only the lifetime bound is safe in that case.
        if !totals.builder {
            readings.add_cuts()?;
            readings.add_listings(totals.listings)?;
            readings.settle()?;
            readings.rests = rests(samples);
        }
        Ok(readings)
    }

    fn add_cuts(&mut self) -> Result<(), String> {
        for sample in self.samples {
            let cpu = match sample.children {
                Children::Pending => continue,
                Children::Live { reaped, listed, .. } => {
                    self.live_cuts += 1;
                    reaped.checked_add(listed).ok_or("child CPU overflow")?
                }
                Children::Reaped(cpu) => {
                    self.settled_cuts += 1;
                    self.ceilings
                        .push((sample.end_ns, cpu.saturating_add(ROUNDING_NS)));
                    cpu
                }
            };
            if cpu > self.remainder
                || self
                    .floors
                    .last()
                    .is_some_and(|&(at, previous)| at >= sample.end_ns || previous > cpu)
            {
                return Err("invalid reaped child CPU at tracker cut".into());
            }
            self.floors.push((sample.end_ns, cpu));
        }
        Ok(())
    }

    /// The children had used what was reaped before a listing and what `ps` gave for it, at
    /// some time inside the read.
    fn add_listings(&mut self, reads: &[ListingRead]) -> Result<(), String> {
        self.listings = Listing::all(self.samples, reads)?;
        for listing in &self.listings {
            for read in listing.reads() {
                let floor = listing.reaped_ns + read.cpu_min;
                let ceiling = listing.reaped_ns + read.cpu_max + ROUNDING_NS;
                self.floors.push((read.end, floor));
                self.ceilings.push((read.start, ceiling));
            }
        }
        Ok(())
    }

    /// Carry each floor forward and each ceiling back. The two sources check each other, since
    /// neither a cut nor a read can find less CPU than an earlier one did.
    fn settle(&mut self) -> Result<(), String> {
        self.floors.sort_unstable();
        let mut least = 0;
        for (_, cpu) in &mut self.floors {
            least = least.max(*cpu);
            *cpu = least;
        }
        self.ceilings.sort_unstable();
        let mut most = self.remainder;
        for (_, cpu) in self.ceilings.iter_mut().rev() {
            most = most.min(*cpu);
            *cpu = most;
        }
        let crossed = |&(at, cpu): &(u64, u64)| self.children_lower(at) > cpu;
        if least > self.remainder || self.ceilings.iter().any(crossed) {
            return Err("child CPU readings contradict each other".into());
        }
        Ok(())
    }

    fn children_lower(&self, time: u64) -> u64 {
        let end = self.floors.partition_point(|&(at, _)| at <= time);
        self.floors[..end].last().map_or(0, |&(_, cpu)| cpu)
    }

    fn children_upper(&self, time: u64) -> u64 {
        let start = self.ceilings.partition_point(|&(at, _)| at < time);
        self.ceilings
            .get(start)
            .map_or(self.remainder, |&(_, cpu)| cpu)
    }

    fn at_rest(&self, from_ns: u64, to_ns: u64) -> bool {
        self.rests
            .iter()
            .any(|&(from, to)| from <= from_ns && to_ns <= to)
    }

    // External polls may precede the first cut or follow the last. Cover
    // minutes crossing those cuts, including both marker processes.
    fn include_edges(
        &self,
        result: &mut Value,
        from: u64,
        to: u64,
        builder: bool,
    ) -> Result<(), String> {
        let head = self
            .samples
            .partition_point(|s| s.start_ns < from + MINUTE_NS);
        let tail = self.samples.partition_point(|s| s.end_ns <= to - MINUTE_NS);
        let [_, children] = cycle_bounds(self.children_upper(from + MINUTE_NS))?;
        let startup = self.samples[head].cycles + children;
        let last = &self.samples[self.samples.len() - 1];
        // Whatever the metered processes did after the last sample is in the remainder too.
        let children = self.remainder - self.children_lower(to - MINUTE_NS);
        let [_, children] = cycle_bounds(children)?;
        let shutdown = last.cycles - self.samples[tail - 1].cycles + children;
        result["startup_upper_cycles"] = startup.into();
        result["shutdown_upper_cycles"] = shutdown.into();
        let over = |cycles| scaled(cycles) >= threshold(MINUTE_LIMIT_PPM, MINUTE_NS);
        if result["verdict"] == "pass" && (builder || over(startup) || over(shutdown)) {
            result["verdict"] = "inconclusive".into();
        }
        Ok(())
    }
}

/// Top uses no CPU while it sleeps, but it may still be finishing its list at the first cut
/// that finds the list whole. The recorder starts to wait for the next one seconds before it
/// is due, so the last cut that finds top at rest lies in its sleep.
fn rests(samples: &[Sample]) -> Vec<(u64, u64)> {
    let cuts: Vec<_> = samples
        .iter()
        .filter(|sample| sample.children != Children::Pending)
        .collect();
    cuts.chunk_by(|one, next| one.children == next.children)
        .filter(|same| matches!(same[0].children, Children::Live { resting: true, .. }))
        .filter(|same| same.len() > 1)
        .map(|same| (same[1].end_ns, same[same.len() - 1].end_ns))
        .collect()
}

fn report_bursts(
    readings: &Readings<'_>,
    bursts: &[Burst],
    measured: &mut Verdict,
) -> Result<Vec<Value>, String> {
    let mut rows = Vec::with_capacity(bursts.len());
    for burst in bursts {
        let limit = match burst.events {
            0..=100_000 => Some(50_000),
            100_001..=200_000 => Some(75_000),
            200_001..=300_000 => Some(100_000),
            _ => None,
        };
        let mut worst = Verdict::Pass;
        let mut second = |index: usize| {
            bounds(readings, burst.cuts_ns[index], burst.cuts_ns[index + 1])?
                .report(limit, &mut worst)
        };
        let arrival = second(0)?;
        let saving: Vec<_> = (1..=SAVING_TICKS).map(second).collect::<Result<_, _>>()?;
        *measured = (*measured).max(worst);
        rows.push(json!({
            "events": burst.events, "limit_ppm": limit, "verdict": limit.map(|_| worst.name()),
            "arrival": arrival, "saving": saving,
        }));
    }
    Ok(rows)
}

struct Bounds {
    lower: Window,
    upper: Window,
}

struct Window {
    from_ns: u64,
    to_ns: u64,
    recorder_ns: u64,
    helper_ns: u64,
    other_children_ns: u64,
    from_read_ns: [u64; 2],
    to_read_ns: [u64; 2],
    cycles_min: u64,
    cycles_max: u64,
    /// What the limits judge: this bound of the cycles above and those of the other children.
    cycles: u64,
}

// For either bound, advancing the left edge can only subtract more cycles.
// Check the first window and each possible increase at the right edge.
// The lower bound gains a read when it ends, the upper just after it starts.
fn rolling(readings: &Readings<'_>, from_ns: u64, to_ns: u64) -> Result<Bounds, String> {
    let first = from_ns + MINUTE_NS;
    let mut worst = bounds(readings, from_ns, first)?;
    let polls = readings
        .samples
        .iter()
        .flat_map(|sample| [sample.end_ns, sample.start_ns.saturating_add(1)]);
    let floors = readings.floors.iter().map(|&(at, _)| at);
    let ceilings = readings
        .ceilings
        .iter()
        .map(|&(at, _)| at.saturating_add(1));
    for end in polls.chain(floors).chain(ceilings) {
        if end > first && end <= to_ns {
            let current = bounds(readings, end - MINUTE_NS, end)?;
            if current.lower.cycles > worst.lower.cycles {
                worst.lower = current.lower;
            }
            if current.upper.cycles > worst.upper.cycles {
                worst.upper = current.upper;
            }
        }
    }
    Ok(worst)
}

fn bounds(readings: &Readings<'_>, from_ns: u64, to_ns: u64) -> Result<Bounds, String> {
    let samples = readings.samples;
    let before = |time| &samples[samples.partition_point(|sample| sample.end_ns <= time) - 1];
    let after = |time| &samples[samples.partition_point(|sample| sample.start_ns < time)];
    let inside = (after(from_ns), before(to_ns));
    let outside = (before(from_ns), after(to_ns));
    let lower = readings
        .children_lower(to_ns)
        .saturating_sub(readings.children_upper(from_ns));
    let upper = if readings.at_rest(from_ns, to_ns) {
        lower
    } else {
        readings.children_upper(to_ns) - readings.children_lower(from_ns)
    };
    // The two worst minutes can differ, so keep both cycle bounds on each.
    let cycles_min = inside.1.cycles.saturating_sub(inside.0.cycles);
    let cycles_max = outside.1.cycles - outside.0.cycles;
    let window = |(left, right): (&Sample, &Sample), other_children_ns, cycles| Window {
        from_ns,
        to_ns,
        other_children_ns,
        from_read_ns: [left.start_ns, left.end_ns],
        to_read_ns: [right.start_ns, right.end_ns],
        cycles_min,
        cycles_max,
        cycles,
        // A whole burst may fit between two samples, proving no positive minimum.
        recorder_ns: right.recorder_ns.saturating_sub(left.recorder_ns),
        helper_ns: right.helper_ns.saturating_sub(left.helper_ns),
    };
    let [slowest, _] = cycle_bounds(lower)?;
    let [_, fastest] = cycle_bounds(upper)?;
    let bounds = Bounds {
        lower: window(inside, lower, cycles_min + slowest),
        upper: window(outside, upper, cycles_max + fastest),
    };
    // Only here, where both are of one window: the worst minutes of `rolling` are picked by
    // cycles, and the one its lower bound names can hold more time.
    assert!(bounds.lower.combined_ns() <= bounds.upper.combined_ns());
    Ok(bounds)
}

/// Cycles and a limit on them, both in units fine enough that neither division rounds.
fn scaled(cycles: u64) -> u128 {
    u128::from(cycles) * 1_000_000 * u128::from(SECOND_NS)
}

fn threshold(limit_ppm: u64, duration_ns: u64) -> u128 {
    u128::from(limit_ppm) * u128::from(FULL_SPEED_HZ) * u128::from(duration_ns)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Verdict {
    Pass,
    Inconclusive,
    Fail,
}

impl Verdict {
    fn name(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Inconclusive => "inconclusive",
            Self::Fail => "fail",
        }
    }
}

impl Bounds {
    fn report(&self, limit_ppm: Option<u64>, measured: &mut Verdict) -> Result<Value, String> {
        let duration_ns = self.lower.to_ns - self.lower.from_ns;
        assert_eq!(duration_ns, self.upper.to_ns - self.upper.from_ns);
        assert!(self.lower.cycles <= self.upper.cycles);
        let verdict = limit_ppm.map(|limit| {
            let threshold = threshold(limit, duration_ns);
            let verdict = if scaled(self.lower.cycles) >= threshold {
                Verdict::Fail
            } else if scaled(self.upper.cycles) < threshold {
                Verdict::Pass
            } else {
                Verdict::Inconclusive
            };
            *measured = (*measured).max(verdict);
            verdict.name()
        });
        // Floor the lower bound and round the upper up only for display.
        let time = u128::from(duration_ns);
        let full_speed = threshold(1, duration_ns);
        let [lower, upper] =
            [&self.lower, &self.upper].map(|window| (window.busy(), scaled(window.cycles)));
        Ok(json!({
            "lower": self.lower.report(lower.0 / time, lower.1 / full_speed)?,
            "upper": self.upper.report(upper.0.div_ceil(time), upper.1.div_ceil(full_speed))?,
            "duration_ns": duration_ns, "limit_ppm": limit_ppm, "verdict": verdict,
        }))
    }
}

impl Window {
    fn combined_ns(&self) -> u64 {
        self.recorder_ns + self.helper_ns + self.other_children_ns
    }

    fn busy(&self) -> u128 {
        u128::from(self.combined_ns()) * 1_000_000
    }

    /// `cpu_ppm` is the share of a core's time, as Activity Monitor counts it, and
    /// `full_speed_ppm` the share of its cycles at full speed, which the limits judge.
    fn report(&self, cpu_ppm: u128, full_speed_ppm: u128) -> Result<Value, String> {
        let ratio = |ppm| u64::try_from(ppm).map_err(|_| "CPU ratio outside report range");
        Ok(json!({
            "from_ns": self.from_ns, "to_ns": self.to_ns,
            "cpu_ppm": ratio(cpu_ppm)?, "full_speed_ppm": ratio(full_speed_ppm)?,
            "recorder_ns": self.recorder_ns, "helper_ns": self.helper_ns,
            "other_children_ns": self.other_children_ns, "combined_ns": self.combined_ns(),
            "from_read_ns": self.from_read_ns, "to_read_ns": self.to_read_ns,
            "cycles_min": self.cycles_min, "cycles_max": self.cycles_max, "cycles": self.cycles,
        }))
    }
}

#[cfg(test)]
#[path = "control_history_budget_tests.rs"]
mod tests;
