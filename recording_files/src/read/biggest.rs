//! Which owners a file keeps apart for a question that ranks only the biggest. A busy Mac runs
//! thousands of processes in a minute, and keeping every one over a day passes what a read may
//! hold.
use crate::apps::KeyKind;
use crate::convert::{u32_from_usize, usize_from_u32};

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
pub(super) fn biggest<R>(count: usize, rankings: impl IntoIterator<Item = R>) -> Vec<bool>
where
    R: IntoIterator<Item = (u32, i64)>,
{
    let mut apart = vec![false; count];
    for ranking in rankings {
        let mut sums = vec![0_i128; count];
        for (owner, read) in ranking {
            let sum = &mut sums[usize_from_u32(owner)];
            *sum = sum.strict_add(i128::from(read));
        }
        let everyone = sums.iter().copied().fold(0, i128::strict_add);
        for (apart, sum) in apart.iter_mut().zip(sums) {
            *apart |= sum > 0 && sum.strict_mul(PARTS) >= everyone;
        }
    }
    apart
}

/// Owners of which those that did little count together.
pub(super) struct Folded {
    /// The keys of those kept apart and of the others, sorted, each once.
    pub(super) keys: Vec<(KeyKind, Vec<u8>)>,
    /// By an owner's number before, its index in `keys`.
    pub(super) owner_of: Vec<u32>,
}

impl Folded {
    /// The owners of `keys`, which `apart` keeps apart or not, by number.
    pub(super) fn of(keys: &[(KeyKind, Vec<u8>)], apart: &[bool]) -> Self {
        assert_eq!(keys.len(), apart.len());
        let mut kept: Vec<_> = (keys.iter().zip(apart))
            .map(|(key, apart)| if *apart { key.clone() } else { others() })
            .collect();
        let owners = kept.clone();
        kept.sort_unstable();
        kept.dedup();
        let owner_of = owners.iter().map(|key| {
            let Ok(index) = kept.binary_search(key) else {
                unreachable!("each owner kept apart and the others have a key");
            };
            u32_from_usize(index)
        });
        Self {
            owner_of: owner_of.collect(),
            keys: kept,
        }
    }
}
