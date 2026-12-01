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

fn counted(size: usize) {
    if COUNTING.get() {
        CALLS.set(CALLS.get() + 1);
        LARGEST.set(LARGEST.get().max(size));
    }
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        counted(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        counted(0);
        unsafe { System.dealloc(pointer, layout) }
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        counted(size);
        unsafe { System.realloc(pointer, layout, size) }
    }
}
