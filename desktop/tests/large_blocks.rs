//! What the app's memory footprint does as large blocks come and go. A footprint counts the
//! whole process, so this test runs in one of its own, apart from the app's other tests.

#[path = "../src/footprint.rs"]
mod footprint;
#[path = "../src/large_blocks.rs"]
mod large_blocks;

use footprint::Footprint;

const BLOCK_BYTES: u64 = 32 * 1024 * 1024;
const BLOCKS: u64 = 8;

#[test]
fn a_freed_large_block_leaves_the_footprint_at_once() {
    // Goal: opening a long range fills buffers of tens of megabytes and frees them, and the
    // system's own allocator keeps such blocks charged to the app for seconds.
    // Method: fill eight blocks of the format's largest column, free them, and read the
    // footprint each time, allowing one block of difference for what the test itself takes.
    let footprint_bytes = || Footprint::read().unwrap().current_bytes;
    let before = footprint_bytes();

    let blocks: Vec<Vec<u8>> = (0..BLOCKS)
        .map(|_| vec![1; usize::try_from(BLOCK_BYTES).unwrap()])
        .collect();
    let filled = footprint_bytes();
    drop(blocks);
    let after = footprint_bytes();

    assert!(filled + BLOCK_BYTES >= before + BLOCKS * BLOCK_BYTES);
    assert!(
        after <= before + BLOCK_BYTES,
        "{after} bytes after the free against {before} before the blocks"
    );
}

#[test]
fn a_block_keeps_its_bytes_as_it_grows_large_and_shrinks_back() {
    // Goal: a list that outgrows the small blocks, grows on and gives its spare room back
    // moves between the two allocators without losing a byte.
    // Method: grow a list from a few bytes to 2 MiB one byte at a time, cut it to a few bytes,
    // and compare it at each end.
    let bytes = |count: usize| (0..count).map(|index| u8::try_from(index % 251).unwrap());
    let mut list = Vec::with_capacity(8);

    for byte in bytes(2 * 1024 * 1024) {
        list.push(byte);
    }
    assert!(list.iter().copied().eq(bytes(2 * 1024 * 1024)));
    list.truncate(100);
    list.shrink_to_fit();

    assert!(list.iter().copied().eq(bytes(100)));
}

#[test]
fn a_new_zeroed_block_holds_only_zeros() {
    // Goal: a large block asked for as zeros holds none of the bytes an earlier one left.
    // Method: fill and free a block, then ask for a zeroed one of its size.
    drop(vec![7_u8; 1024 * 1024]);

    let zeroed = vec![0_u8; 1024 * 1024];

    assert!(zeroed.iter().all(|&byte| byte == 0));
}
