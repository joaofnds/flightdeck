use super::{Mac, board_specifications};
use crate::charts::board::Limit;
use crate::live_graphs::shipped;
use crate::live_projection::Specification;

const KINDS: &str = "board-memory-kinds";

/// The shipped graph `id` on a Mac with 48 GiB of memory.
fn drawn(id: &str) -> Specification {
    let mac = Mac {
        memory_bytes: Some(48 << 30),
        ..Mac::UNKNOWN
    };
    let drawn = board_specifications(&shipped().graphs, mac);
    drawn.into_iter().find(|graph| graph.id == id).unwrap()
}

#[test]
fn what_memory_holds_stacks_from_the_apps_up_to_the_files() {
    // Goal: the parts of memory stand on each other, so near-equal ones never lie on one line.
    // Method: read the order in which the shipped graph draws them.
    let kinds = drawn(KINDS);

    let names: Vec<_> = kinds.lines.iter().map(|line| line.name.as_ref()).collect();
    assert_eq!(names, ["Apps", "Locked", "Compressed", "Cached"]);
    assert!(kinds.stack);
}

#[test]
fn what_memory_holds_ends_at_the_memory_installed() {
    // Goal: the empty room over the stack is the memory still free.
    // Method: draw it for a Mac with 48 GiB, beside a graph of part of its memory.
    let limits = |id| drawn(id).board.unwrap().limits;

    assert_eq!(limits(KINDS), [Limit::of(48.0, 24.0)]);
    assert_ne!(limits("board-swap"), [Limit::of(48.0, 24.0)]);
}
