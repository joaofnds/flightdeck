//! CPU bounds for the Settings recording trial. Each counter was read
//! somewhere in its sample's awake interval, possibly on different calls.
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
const MINUTE_NS: u64 = 60_000_000_000;
const MINUTE_LIMIT_PPM: u64 = 50_000;

pub(super) fn report(
    samples: &[Sample],
    from_ns: u64,
    to_ns: u64,
    bursts: &[Burst],
    totals: Totals<'_>,
) -> Result<Value, String> {
    report_check(samples, from_ns, to_ns, bursts)?;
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
        "cycles_scope": "recorder and descriptor worker",
        "max_gap_ns": samples.windows(2).map(|pair| pair[1].start_ns - pair[0].end_ns).max(),
        "max_read_ns": samples.iter().map(|sample| sample.end_ns - sample.start_ns).max(),
    });
    let limit = Some(MINUTE_LIMIT_PPM);
    if duration_ns >= MINUTE_NS {
        result["rolling_minute"] =
            rolling(&readings, from_ns, to_ns).report(limit, &mut measured)?;
        result["last_minute"] =
            bounds(&readings, to_ns - MINUTE_NS, to_ns).report(limit, &mut measured)?;
    }
    if let Some(burst) = recovery {
        let from = burst.arrived_ns();
        result["recovery_minute"] =
            bounds(&readings, from, from + MINUTE_NS).report(limit, &mut measured)?;
    }
    result["measured_verdict"] = measured.name().into();
    result["verdict"] = match totals.workload {
        Workload::Smoke => "smoke",
        Workload::Full => measured.name(),
    }
    .into();
    if totals.workload == Workload::Full && duration_ns >= MINUTE_NS {
        readings.include_edges(&mut result, from_ns, to_ns, totals.builder);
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
    fn include_edges(&self, result: &mut Value, from: u64, to: u64, builder: bool) {
        let head = self
            .samples
            .partition_point(|s| s.start_ns < from + MINUTE_NS);
        let tail = self.samples.partition_point(|s| s.end_ns <= to - MINUTE_NS);
        let combined = |s: &Sample| s.recorder_ns + s.helper_ns;
        let startup = combined(&self.samples[head]) + self.children_upper(from + MINUTE_NS);
        let last = &self.samples[self.samples.len() - 1];
        let shutdown = combined(last) + self.remainder
            - combined(&self.samples[tail - 1])
            - self.children_lower(to - MINUTE_NS);
        result["startup_upper_ns"] = startup.into();
        result["shutdown_upper_ns"] = shutdown.into();
        if result["verdict"] == "pass" && (builder || startup.max(shutdown) >= 3_000_000_000) {
            result["verdict"] = "inconclusive".into();
        }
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
            bounds(readings, burst.cuts_ns[index], burst.cuts_ns[index + 1])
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
}

// For either bound, advancing the left edge can only subtract more CPU.
// Check the first window and each possible increase at the right edge.
// The lower bound gains a read when it ends, the upper just after it starts.
fn rolling(readings: &Readings<'_>, from_ns: u64, to_ns: u64) -> Bounds {
    let first = from_ns + MINUTE_NS;
    let mut worst = bounds(readings, from_ns, first);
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
            let current = bounds(readings, end - MINUTE_NS, end);
            if current.lower.combined_ns() > worst.lower.combined_ns() {
                worst.lower = current.lower;
            }
            if current.upper.combined_ns() > worst.upper.combined_ns() {
                worst.upper = current.upper;
            }
        }
    }
    worst
}

fn bounds(readings: &Readings<'_>, from_ns: u64, to_ns: u64) -> Bounds {
    let samples = readings.samples;
    let before = |time| &samples[samples.partition_point(|sample| sample.end_ns <= time) - 1];
    let after = |time| &samples[samples.partition_point(|sample| sample.start_ns < time)];
    let inside = (after(from_ns), before(to_ns));
    let outside = (before(from_ns), after(to_ns));
    let window = |(left, right): (&Sample, &Sample), other_children_ns| Window {
        from_ns,
        to_ns,
        other_children_ns,
        from_read_ns: [left.start_ns, left.end_ns],
        to_read_ns: [right.start_ns, right.end_ns],
        // The two worst minutes can differ, so keep both cycle bounds on each.
        cycles_min: inside.1.cycles.saturating_sub(inside.0.cycles),
        cycles_max: outside.1.cycles - outside.0.cycles,
        // A whole burst may fit between two samples, proving no positive minimum.
        recorder_ns: right.recorder_ns.saturating_sub(left.recorder_ns),
        helper_ns: right.helper_ns.saturating_sub(left.helper_ns),
    };
    let lower = readings
        .children_lower(to_ns)
        .saturating_sub(readings.children_upper(from_ns));
    let upper = if readings.at_rest(from_ns, to_ns) {
        lower
    } else {
        readings.children_upper(to_ns) - readings.children_lower(from_ns)
    };
    Bounds {
        lower: window(inside, lower),
        upper: window(outside, upper),
    }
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
        assert!(self.lower.combined_ns() <= self.upper.combined_ns());
        let verdict = limit_ppm.map(|limit| {
            let threshold = u128::from(limit) * u128::from(duration_ns);
            let verdict = if self.lower.scaled() >= threshold {
                Verdict::Fail
            } else if self.upper.scaled() < threshold {
                Verdict::Pass
            } else {
                Verdict::Inconclusive
            };
            *measured = (*measured).max(verdict);
            verdict.name()
        });
        let duration = u128::from(duration_ns);
        // Floor the lower bound and round the upper up only for display.
        Ok(json!({
            "lower": self.lower.report(self.lower.scaled() / duration)?,
            "upper": self.upper.report(self.upper.scaled().div_ceil(duration))?,
            "duration_ns": duration_ns, "limit_ppm": limit_ppm, "verdict": verdict,
        }))
    }
}

impl Window {
    fn combined_ns(&self) -> u64 {
        self.recorder_ns + self.helper_ns + self.other_children_ns
    }

    fn scaled(&self) -> u128 {
        u128::from(self.combined_ns()) * 1_000_000
    }

    fn report(&self, cpu_ppm: u128) -> Result<Value, String> {
        let cpu_ppm = u64::try_from(cpu_ppm).map_err(|_| "CPU ratio outside report range")?;
        Ok(json!({
            "from_ns": self.from_ns, "to_ns": self.to_ns, "cpu_ppm": cpu_ppm,
            "recorder_ns": self.recorder_ns, "helper_ns": self.helper_ns,
            "other_children_ns": self.other_children_ns, "combined_ns": self.combined_ns(),
            "from_read_ns": self.from_read_ns, "to_read_ns": self.to_read_ns,
            "cycles_min": self.cycles_min, "cycles_max": self.cycles_max,
        }))
    }
}

#[cfg(test)]
#[path = "control_history_budget_tests.rs"]
mod tests;
