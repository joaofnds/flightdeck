//! The performance levels of the Mac that recorded a file, as its facts name them.

/// The most logical CPUs a Mac's levels cover, far more than any Mac has.
const CPUS_MAX: u32 = 1024;

/// One performance level of the Mac's CPUs, named as macOS names it.
pub struct PerformanceLevel {
    pub name: String,
    pub logical_cpus: u32,
}

/// A cluster label is meaningful only if both levels together cover the measured CPUs, so it is
/// none where either level is empty or their total is not `measured`.
pub(crate) fn checked_levels(
    [fastest, slower]: [PerformanceLevel; 2],
    measured: Option<u64>,
) -> Option<[PerformanceLevel; 2]> {
    let total = fastest.logical_cpus.checked_add(slower.logical_cpus)?;
    if fastest.logical_cpus == 0
        || slower.logical_cpus == 0
        || total > CPUS_MAX
        || measured.is_some_and(|count| count != u64::from(total))
    {
        return None;
    }

    Some([fastest, slower])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn impossible_counts_name_no_level() {
        // Goal: a damaged topology leaves the cores without a level rather than under a wrong one.
        // Method: check empty levels, an oversized pair, one whose sum overflows, one that does
        // not cover the CPUs the Mac counts, and one that does.
        let level = |logical_cpus| PerformanceLevel {
            name: "Performance".into(),
            logical_cpus,
        };
        for (fast, slow) in [(0, 4), (4, 0), (1024, 1), (u32::MAX, 1), (6, 10)] {
            let levels = checked_levels([level(fast), level(slow)], Some(18));

            assert!(levels.is_none(), "{fast} and {slow}");
        }
        assert!(checked_levels([level(6), level(12)], Some(18)).is_some());
    }
}
