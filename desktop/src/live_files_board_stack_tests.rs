use recording_files::read::Points;

use super::{StackPoint, absent_points, memory_limits, stack_plot};
use crate::charts::board::Limit;
use crate::live_board_ids::CPU;
use crate::live_graph_readings::CoreCounts;
use crate::live_graphs::shipped;

#[test]
fn a_processor_chart_never_ends_past_all_of_the_processor() {
    // Goal: the chart of a busy Mac ends at 100% however far its Apps pass it, and one whose cores
    // nobody counted ends at no such place, since nothing it draws is a part of a known whole.
    // Method: ask for the processor's chart on a Mac of 18 cores and on one that doesn't say.
    let split = shipped().graphs.split(CPU).unwrap();
    let ends = |all| {
        let cores = CoreCounts { all, levels: None };
        stack_plot((split, split.units.on(cores)), &Points::new(&[])).all
    };

    assert_eq!(ends(Some(18)), Some(Limit::of(100.0, 50.0)));
    assert_eq!(ends(None), None);
}

#[test]
fn the_charts_of_both_kinds_of_core_end_at_all_of_their_cores_however_little_ran() {
    // Goal: the two charts stand beside each other, so the same height is the same share of a kind.
    // Method: ask each chart for the places it may end at, and the processor's, which stands alone
    // and fits what it read.
    let cores = CoreCounts {
        all: Some(18),
        levels: Some([6, 12]),
    };
    let ends = |id| {
        let split = shipped().graphs.split(id).unwrap();
        stack_plot((split, split.units.on(cores)), &Points::new(&[])).limits
    };

    let all = Limit::of(100.0, 50.0);
    assert_eq!(ends("board-fastest"), [all]);
    assert_eq!(ends("board-slower"), [all]);
    assert!(ends(CPU).iter().any(|limit| limit.top < all.top));
}

#[test]
fn a_memory_chart_ends_at_the_memory_the_mac_has() {
    // Goal: how full the memory is reads straight off the chart's height.
    // Method: ask for a Mac of 48 GB.
    assert_eq!(memory_limits(48 << 30), [Limit::of(48.0, 24.0)]);
}

#[test]
fn what_nobody_used_is_never_below_zero_and_never_guessed() {
    // Goal: layers that pass the Mac leave no negative layer, and a missing reading leaves none.
    // Method: read the layers above the Mac, then each of the two missing.
    let point = |owners, total| StackPoint { owners, total };

    assert_eq!(point(Some(3.0), Some(2.0)).no_owner(), Some(0.0));
    assert_eq!(point(None, Some(2.0)).no_owner(), None);
    assert_eq!(point(Some(3.0), None).no_owner(), None);
}

#[test]
fn a_process_was_not_running_before_its_first_reading_or_after_its_last() {
    // Goal: a second that lost some process of the Mac, as most of a build's do, is not taken for
    // one that lost this process where it had not started or had ended, so its mean over the range
    // counts every second it did not run in.
    // Method: lose a process in a second before it ran, one while it ran and one after, and in the
    // only second of a range that never read it.
    let ran = [None, None, Some(4.0), None, None, Some(2.0), None, None];
    let lost = |index: usize| [0, 3, 6].contains(&index);

    assert_eq!(absent_points(&ran, lost), [0, 1, 4, 6, 7]);
    assert_eq!(absent_points(&[None], |_| true), Vec::<usize>::new());
}
