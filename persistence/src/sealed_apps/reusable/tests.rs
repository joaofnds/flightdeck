use std::ffi::c_int;

use super::{Reusable, whole_pages};

const PAGE_BYTES: usize = 16_384;

// <mach/vm_statistics.h> and <mach/kern_return.h>, checked against the macOS 27.2 SDK.
const VM_PAGE_QUERY_PAGE_PRESENT: c_int = 0x0001;
const VM_PAGE_QUERY_PAGE_REUSABLE: c_int = 0x0800;
const KERN_SUCCESS: c_int = 0;

unsafe extern "C" {
    static mach_task_self_: u32;
    fn mach_vm_page_query(
        target_map: u32,
        offset: u64,
        disposition: *mut c_int,
        ref_count: *mut c_int,
    ) -> c_int;
}

#[test]
fn marks_the_whole_pages_of_the_rows_reusable_when_put_away() {
    // Goal: rows put away leave the memory footprint.
    // Method: fill rows over many pages, have the kernel charge a page inside them, put them
    // away, and ask the kernel about the page before and after.
    let mut rows = written_rows();
    let page = first_whole_page(&rows);
    charge(page);
    assert!(page_is_charged(page));

    rows.put_away();

    assert!(rows.is_empty());
    assert!(!page_is_charged(page));
}

#[test]
fn takes_the_pages_back_before_the_rows_are_written() {
    // Goal: rows taken back are charged again before anything writes them, so a write after a
    // seal counts in the footprint.
    // Method: put rows away, take them back, look at a page, then write the rows again and look
    // at it once more.
    let mut rows = written_rows();
    let page = first_whole_page(&rows);
    rows.put_away();

    rows.take_back();

    assert!(!page_is_reusable(page));
    rows.rows_mut().extend(0..ROWS);
    assert!(page_is_charged(page));
}

#[test]
#[should_panic(expected = "Pages::Charged | Pages::Kept")]
fn refuses_a_write_to_rows_put_away() {
    // Goal: nothing writes rows whose pages are marked reusable.
    // Method: put rows away and ask to write them.
    let mut rows = written_rows();
    rows.put_away();

    rows.rows_mut();
}

#[test]
fn covers_every_page_of_a_room_that_starts_and_ends_on_pages() {
    // Goal: a room laid on whole pages gives every one of them back.
    // Method: ask for the pages of a room of three pages that starts on a page.
    let first = 4 * PAGE_BYTES;

    let pages = whole_pages(first, 3 * PAGE_BYTES, PAGE_BYTES);

    assert_eq!(pages, first..first + 3 * PAGE_BYTES);
}

#[test]
fn leaves_out_the_pages_a_room_shares_at_either_end() {
    // Goal: no page another block may hold part of is given back, so no other block's rows are
    // lost.
    // Method: ask for the pages of a room that starts a byte past a page and ends a byte short of
    // one, three pages later.
    let first = 4 * PAGE_BYTES + 1;

    let pages = whole_pages(first, 3 * PAGE_BYTES - 2, PAGE_BYTES);

    assert_eq!(pages, 5 * PAGE_BYTES..6 * PAGE_BYTES);
}

#[test]
fn gives_back_nothing_of_a_room_within_one_page() {
    // Goal: a room smaller than a page gives back no page, and names no range that runs
    // backwards.
    // Method: ask for the pages of a room inside one page.
    let pages = whole_pages(4 * PAGE_BYTES + 8, 64, PAGE_BYTES);

    assert_eq!(pages, 5 * PAGE_BYTES..5 * PAGE_BYTES);
}

#[test]
fn gives_back_nothing_of_a_room_that_straddles_a_page_boundary() {
    // Goal: a room across a page boundary that covers neither page whole gives back no page.
    // Method: ask for the pages of a room that ends 100 bytes past the boundary it starts 100
    // bytes before.
    let pages = whole_pages(5 * PAGE_BYTES - 100, 200, PAGE_BYTES);

    assert_eq!(pages, 5 * PAGE_BYTES..5 * PAGE_BYTES);
}

#[test]
fn gives_back_nothing_of_an_empty_room() {
    // Goal: rows that never held a row have no pages to give back.
    // Method: ask for the pages of a room of no bytes at a page boundary.
    let pages = whole_pages(4 * PAGE_BYTES, 0, PAGE_BYTES);

    assert_eq!(pages, 4 * PAGE_BYTES..4 * PAGE_BYTES);
}

/// Rows over many pages.
const ROWS: u64 = 65_536;

fn written_rows() -> Reusable<u64> {
    let mut rows = Reusable::default();
    rows.rows_mut().extend(0..ROWS);
    rows
}

/// The address of the first whole page of the room of `rows`.
pub(in crate::sealed_apps) fn first_whole_page<T>(rows: &Reusable<T>) -> usize {
    let first = rows.rows.as_ptr().addr();
    let pages = whole_pages(first, rows.rows.capacity() * size_of::<T>(), PAGE_BYTES);
    assert!(!pages.is_empty());
    pages.start
}

/// Has the kernel charge the page at `address` to the memory footprint. `malloc` can hand out a
/// block whose pages it marked reusable itself, and a page written while marked so stays marked,
/// so a page of rows just written may count in no footprint before anything puts it away.
fn charge(address: usize) {
    let status = unsafe {
        super::madvise(
            std::ptr::without_provenance_mut(address),
            PAGE_BYTES,
            super::MADV_FREE_REUSE,
        )
    };

    assert_eq!(status, 0);
}

/// Whether the page at `address` is in RAM and not marked reusable, as the footprint counts it.
pub(in crate::sealed_apps) fn page_is_charged(address: usize) -> bool {
    let disposition = page_disposition(address);
    disposition & VM_PAGE_QUERY_PAGE_PRESENT != 0 && disposition & VM_PAGE_QUERY_PAGE_REUSABLE == 0
}

/// Whether the page at `address` is marked reusable.
pub(in crate::sealed_apps) fn page_is_reusable(address: usize) -> bool {
    page_disposition(address) & VM_PAGE_QUERY_PAGE_REUSABLE != 0
}

fn page_disposition(address: usize) -> c_int {
    let mut disposition = 0;
    let mut ref_count = 0;

    let status = unsafe {
        mach_vm_page_query(
            mach_task_self_,
            u64::try_from(address).unwrap(),
            &raw mut disposition,
            &raw mut ref_count,
        )
    };

    assert_eq!(status, KERN_SUCCESS);
    disposition
}
