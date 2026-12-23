//! Which owners a file keeps apart for a question that ranks only the biggest. A busy Mac runs
//! thousands of processes in a minute, and keeping every one over a day passes what a read may
//! hold.
use crate::apps::KeyKind;
use crate::convert::usize_from_u32;
use crate::summary::AppSummary;

/// An owner that read less than one part in this many of what everyone read counts with the
/// others. This is asked of each minute and again of each file, so over any range an owner is
/// counted short by two such parts of what everyone read at most.
const PARTS: i128 = 256;

/// The key of those that count together.
pub(super) fn others() -> (KeyKind, Vec<u8>) {
    (KeyKind::Ungrouped, Vec::new())
}

/// Whether each of `count` owners read enough to stay apart under any of `rankings`, each of which
/// gives what an owner read by the owner's number.
pub(super) fn biggest<'a, R>(count: usize, rankings: impl IntoIterator<Item = R>) -> Vec<bool>
where
    R: IntoIterator<Item = (u32, &'a AppSummary)>,
{
    let mut apart = vec![false; count];
    for ranking in rankings {
        let mut sums = vec![0_i128; count];
        for (owner, summary) in ranking {
            let sum = &mut sums[usize_from_u32(owner)];
            *sum = sum.strict_add(i128::from(summary.sum));
        }
        let everyone = sums.iter().copied().fold(0, i128::strict_add);
        for (apart, sum) in apart.iter_mut().zip(sums) {
            *apart |= sum > 0 && sum.strict_mul(PARTS) >= everyone;
        }
    }
    apart
}
