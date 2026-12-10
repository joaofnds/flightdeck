//! Counts the calls a test makes to the allocator, as the collector's own counter does, so a
//! test proves that an encoder the collector calls allocates nothing.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static CALLS: Cell<u64> = const { Cell::new(0) };
    static LARGEST: Cell<usize> = const { Cell::new(0) };
    static KEPT: Cell<i64> = const { Cell::new(0) };
}

pub(crate) fn allocator_calls_in(work: impl FnOnce()) -> u64 {
    CALLS.set(0);
    COUNTING.set(true);
    work();
    COUNTING.set(false);
    CALLS.get()
}

/// The bytes of the largest allocation `work` makes.
pub(crate) fn largest_allocation_in(work: impl FnOnce()) -> usize {
    LARGEST.set(0);
    COUNTING.set(true);
    work();
    COUNTING.set(false);
    LARGEST.get()
}

/// The bytes `work` allocated and had not freed when it returned, less the bytes it freed that
/// were allocated before it, so a test proves how much memory a call keeps.
pub(crate) fn bytes_kept_by(work: impl FnOnce()) -> i64 {
    KEPT.set(0);
    COUNTING.set(true);
    work();
    COUNTING.set(false);
    KEPT.get()
}

fn counted(size: usize) {
    if COUNTING.get() {
        CALLS.set(CALLS.get() + 1);
        LARGEST.set(LARGEST.get().max(size));
    }
}

/// Takes `allocated` bytes more into the bytes kept, and `freed` bytes fewer.
fn kept(allocated: usize, freed: usize) {
    if COUNTING.get() {
        let change = i64::try_from(allocated)
            .unwrap()
            .strict_sub(i64::try_from(freed).unwrap());
        KEPT.set(KEPT.get().strict_add(change));
    }
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        counted(layout.size());
        kept(layout.size(), 0);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        counted(0);
        kept(0, layout.size());
        unsafe { System.dealloc(pointer, layout) }
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        counted(size);
        kept(size, layout.size());
        unsafe { System.realloc(pointer, layout, size) }
    }
}
