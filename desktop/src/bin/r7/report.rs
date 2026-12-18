use serde_json::{Value, json};

pub(super) const TRIALS: usize = 20;

/// A timeout ranks after every measured value. The short run has no percentile verdict.
pub(super) fn timings(samples: &[Option<f64>]) -> Value {
    let mut measured: Vec<_> = samples.iter().copied().flatten().collect();
    measured.sort_by(f64::total_cmp);
    let mut report = json!({"trials_ms":samples,"misses":samples.len()-measured.len()});
    if samples.len() == TRIALS {
        let middle = measured
            .get(9)
            .zip(measured.get(10))
            .map(|(a, b)| a.midpoint(*b));
        let high = measured.get(18);
        report["median_ms"] = json!(middle);
        report["p95_ms"] = json!(high);
        report["worst_ms"] = json!(measured.get(19));
        report["over_100_ms"] = json!(high.is_none_or(|value| *value > 100.0));
    }
    report
}

/// Missing helpers cannot establish a pass. These are only observed breaches in ordinary use.
pub(super) fn overruns(memory: &Value) -> Vec<&'static str> {
    [
        ("desktop_peak_bytes", 416),
        ("collector_peak_bytes", 64),
        ("builder_peak_bytes", 64),
    ]
    .into_iter()
    .filter_map(|(key, mib)| {
        memory[key]
            .as_u64()
            .is_some_and(|bytes| bytes > mib * 1_048_576_u64)
            .then_some(key)
    })
    .collect()
}

/// The process reads in one sweep happen at different instants.
pub(super) fn possible_excess(memory: &Value) -> bool {
    memory["combined_sampled_peak_bytes"]
        .as_u64()
        .is_some_and(|bytes| bytes > 512 * 1_048_576)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nineteenth_of_twenty_includes_misses_and_the_raw_order_survives() {
        // Put a timeout first so sorting must keep it, but put it last.
        let mut trials = [Some(19.0); 20];
        trials[0] = None;
        trials[1] = Some(100.0);
        let one = timings(&trials);
        assert_eq!(one["p95_ms"], 100.0);
        assert_eq!(one["median_ms"], 19.0);
        assert_eq!(one["worst_ms"], Value::Null);
        assert_eq!(one["trials_ms"][1], 100.0);
        assert_eq!(one["misses"], 1);
        assert_eq!(one["over_100_ms"], false);
        trials[1] = None;
        assert_eq!(timings(&trials)["over_100_ms"], true);
        assert_eq!(timings(&trials[..1])["over_100_ms"], Value::Null);
    }

    #[test]
    fn a_large_sample_needs_confirmation_even_when_individual_peaks_pass() {
        // A recorder and desktop can peak at different instants.
        let mut memory = json!({"desktop_peak_bytes":416<<20,"collector_peak_bytes":64<<20,
            "builder_peak_bytes":64<<20,"combined_sampled_peak_bytes":512<<20});
        assert!(overruns(&memory).is_empty());
        memory["combined_sampled_peak_bytes"] = json!((512 << 20) + 1);
        assert!(possible_excess(&memory));
        assert!(overruns(&memory).is_empty());
        memory["desktop_peak_bytes"] = json!((416 << 20) + 1);
        assert_eq!(overruns(&memory), ["desktop_peak_bytes"]);
    }
}
