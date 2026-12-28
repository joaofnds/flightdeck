//! CPU bounds for the Settings recording trial. Each counter was read
//! somewhere in its sample's awake interval, possibly on different calls.
use collector::benchmark::TARGETS;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug)]
pub(super) struct Sample {
    pub start_ns: u64,
    pub end_ns: u64,
    pub recorder_ns: u64,
    pub helper_ns: u64,
    pub cycles: u64,
}

const MINUTE_NS: u64 = 60_000_000_000;
const MINUTE_LIMIT_PPM: u64 = 50_000;

pub(super) fn report(
    samples: &[Sample],
    from_ns: u64,
    to_ns: u64,
    bursts: &[(u64, u64, u64)],
    full: bool,
) -> Result<Value, String> {
    report_check(samples, from_ns, to_ns, bursts)?;
    let duration_ns = to_ns - from_ns;
    let recovery = bursts
        .last()
        .filter(|&&(_, end, _)| to_ns - end >= MINUTE_NS);
    // Each target includes the native events admitted before the tracker cut.
    let sequence = bursts.iter().map(|&(_, _, events)| events).eq(TARGETS);
    let complete = duration_ns >= 5 * MINUTE_NS && sequence && recovery.is_some();
    let mut measured = if complete {
        Verdict::Pass
    } else {
        Verdict::Inconclusive
    };
    let rows = report_bursts(samples, bursts, &mut measured)?;
    let mut result = json!({
        "from_ns": from_ns, "to_ns": to_ns, "duration_ns": duration_ns,
        "complete": complete, "sequence": sequence, "bursts": rows,
        "samples": samples.len(),
        "max_gap_ns": samples.windows(2).map(|pair| pair[1].start_ns - pair[0].end_ns).max(),
        "max_read_ns": samples.iter().map(|sample| sample.end_ns - sample.start_ns).max(),
    });
    let limit = Some(MINUTE_LIMIT_PPM);
    if duration_ns >= MINUTE_NS {
        result["rolling_minute"] = rolling(samples, from_ns, to_ns).report(limit, &mut measured)?;
        result["last_minute"] =
            bounds(samples, to_ns - MINUTE_NS, to_ns).report(limit, &mut measured)?;
    }
    if let Some(&(_, end, _)) = recovery {
        result["recovery_minute"] =
            bounds(samples, end, end + MINUTE_NS).report(limit, &mut measured)?;
    }
    result["measured_verdict"] = measured.name().into();
    result["verdict"] = if full { measured.name() } else { "smoke" }.into();
    Ok(result)
}

/// Account for every minute extending beyond the first or last meter read.
/// Charge all startup to the earliest such windows, and all outstanding
/// work through reap to the latest. An upper bound alone cannot prove failure.
pub(super) fn include_edges(
    result: &mut Value,
    samples: &[Sample],
    lifetime: u64,
    builder: bool,
) -> Result<(), String> {
    let last = samples.last().ok_or("missing final CPU")?;
    let combined = |s: &Sample| s.recorder_ns + s.helper_ns;
    // getrusage returns user and system in whole microseconds.
    let upper = lifetime.checked_add(2_000).ok_or("lifetime CPU overflow")?;
    if upper < combined(last) {
        return Err("reaped CPU does not cover the metered processes".into());
    }
    result["lifetime_ns"] = lifetime.into();
    result["extra_builder"] = builder.into();
    if result["verdict"] == "smoke" {
        return Ok(());
    }
    // External polls may precede the first cut or follow the last.
    // Cover windows crossing the cuts even when a poll arrives late.
    let from = result["from_ns"].as_u64().ok_or("missing first cut")?;
    let to = result["to_ns"].as_u64().ok_or("missing last cut")?;
    let head = samples
        .iter()
        .find(|s| s.start_ns >= from + MINUTE_NS)
        .ok_or("missing startup minute")?;
    let tail = samples
        .iter()
        .rev()
        .find(|s| s.end_ns + MINUTE_NS <= to)
        .ok_or("missing shutdown minute")?;
    // The total also includes the short marker processes at launch and
    // shutdown. Charge the unassigned remainder to either edge as an
    // upper bound, without assuming when those children ran.
    let startup = combined(head) + (upper - combined(last));
    let shutdown = upper - combined(tail);
    result["startup_upper_ns"] = startup.into();
    result["shutdown_upper_ns"] = shutdown.into();
    // An extra period builder is in the reaped total but its individual
    // windows cannot be assigned from the descriptor helper's counters.
    if result["verdict"] == "pass" && (builder || startup.max(shutdown) >= 3_000_000_000) {
        result["verdict"] = "inconclusive".into();
    }
    Ok(())
}

fn report_check(
    samples: &[Sample],
    from_ns: u64,
    to_ns: u64,
    bursts: &[(u64, u64, u64)],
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
    for &(start, end, _) in bursts {
        if start < previous || start >= end || end > to_ns {
            return Err("burst times overlap or lie outside CPU measurements".into());
        }
        previous = end;
    }
    Ok(())
}

fn report_bursts(
    samples: &[Sample],
    bursts: &[(u64, u64, u64)],
    measured: &mut Verdict,
) -> Result<Vec<Value>, String> {
    let mut rows = Vec::with_capacity(bursts.len());
    for &(start, end, events) in bursts {
        let limit = match events {
            0..=100_000 => Some(50_000),
            100_001..=200_000 => Some(75_000),
            200_001..=300_000 => Some(100_000),
            _ => None,
        };
        let mut row = bounds(samples, start, end).report(limit, measured)?;
        row["events"] = events.into();
        rows.push(row);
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
    from_read_ns: [u64; 2],
    to_read_ns: [u64; 2],
    cycles_min: u64,
    cycles_max: u64,
}

// For either bound, advancing the left edge can only subtract more CPU.
// Check the first window and each possible increase at the right edge.
// The lower bound gains a read when it ends, the upper just after it starts.
fn rolling(samples: &[Sample], from_ns: u64, to_ns: u64) -> Bounds {
    let first = from_ns + MINUTE_NS;
    let mut worst = bounds(samples, from_ns, first);
    for sample in samples {
        for end in [sample.end_ns, sample.start_ns.saturating_add(1)] {
            if end > first && end <= to_ns {
                let current = bounds(samples, end - MINUTE_NS, end);
                if current.lower.combined_ns() > worst.lower.combined_ns() {
                    worst.lower = current.lower;
                }
                if current.upper.combined_ns() > worst.upper.combined_ns() {
                    worst.upper = current.upper;
                }
            }
        }
    }
    worst
}

fn bounds(samples: &[Sample], from_ns: u64, to_ns: u64) -> Bounds {
    let before = |time| &samples[samples.partition_point(|sample| sample.end_ns <= time) - 1];
    let after = |time| &samples[samples.partition_point(|sample| sample.start_ns < time)];
    let inside = (after(from_ns), before(to_ns));
    let outside = (before(from_ns), after(to_ns));
    let window = |(left, right): (&Sample, &Sample)| Window {
        from_ns,
        to_ns,
        from_read_ns: [left.start_ns, left.end_ns],
        to_read_ns: [right.start_ns, right.end_ns],
        // The two worst minutes can differ, so keep both cycle bounds on each.
        cycles_min: inside.1.cycles.saturating_sub(inside.0.cycles),
        cycles_max: outside.1.cycles - outside.0.cycles,
        // A whole burst may fit between two samples, proving no positive minimum.
        recorder_ns: right.recorder_ns.saturating_sub(left.recorder_ns),
        helper_ns: right.helper_ns.saturating_sub(left.helper_ns),
    };
    Bounds {
        lower: window(inside),
        upper: window(outside),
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
        self.recorder_ns + self.helper_ns
    }

    fn scaled(&self) -> u128 {
        u128::from(self.combined_ns()) * 1_000_000
    }

    fn report(&self, cpu_ppm: u128) -> Result<Value, String> {
        let cpu_ppm = u64::try_from(cpu_ppm).map_err(|_| "CPU ratio outside report range")?;
        Ok(json!({
            "from_ns": self.from_ns, "to_ns": self.to_ns, "cpu_ppm": cpu_ppm,
            "recorder_ns": self.recorder_ns, "helper_ns": self.helper_ns,
            "combined_ns": self.combined_ns(),
            "from_read_ns": self.from_read_ns, "to_read_ns": self.to_read_ns,
            "cycles_min": self.cycles_min, "cycles_max": self.cycles_max,
        }))
    }
}

#[cfg(test)]
#[path = "control_history_budget_tests.rs"]
mod tests;
