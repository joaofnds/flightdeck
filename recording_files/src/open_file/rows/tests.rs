use std::ffi::{c_char, c_int, c_void};
use std::io;

use super::{FAIL_MAP, Rows, Storage, UNMAPPED};
use crate::open_file::DecodedFile;

unsafe extern "C" {
    fn getpagesize() -> c_int;
    fn mincore(address: *const c_void, length: usize, pages: *mut c_char) -> c_int;
}

fn mapped(capacity: usize) -> Rows<u64> {
    Rows::mapped(capacity).unwrap()
}

/// `EINVAL` of `<sys/errno.h>` in the macOS 27.2 SDK.
const EINVAL: i32 = 22;

/// The mappings this thread unmaps in `work`, with its `failing_map`th map failing in `mmap`,
/// counted from one.
fn unmaps_in(failing_map: Option<usize>, work: impl FnOnce()) -> usize {
    FAIL_MAP.set(failing_map.unwrap_or(0));
    UNMAPPED.set(0);

    work();

    assert_eq!(FAIL_MAP.get(), 0, "the failing map was never reached");
    UNMAPPED.get()
}

/// Which of the pages of `rows`' mapping hold memory, one flag a page.
fn resident(rows: &Rows<u64>) -> Vec<bool> {
    let Storage::Mapped(mapping) = &rows.storage else {
        panic!("the rows are in the heap");
    };
    // SAFETY: `getpagesize` reads a constant of the process.
    let page_bytes = usize::try_from(unsafe { getpagesize() }).unwrap();
    let mut pages = vec![c_char::default(); mapping.size().div_ceil(page_bytes)];
    // SAFETY: the range is the mapping's own, and `pages` has a flag for each of its pages.
    let checked = unsafe {
        mincore(
            mapping.start.as_ptr().cast(),
            mapping.size(),
            pages.as_mut_ptr(),
        )
    };
    assert_eq!(checked, 0);
    pages.iter().map(|&page| page & 1 != 0).collect()
}

// Goal: a mapped list holds what a `Vec` holds through every change a read makes. Method: the
// same pushes, resizes and cuts on both, compared after each.
#[test]
fn mapped_rows_hold_what_heap_rows_hold() {
    let mut heap = Rows::new();
    let mut map = mapped(64);

    for rows in [&mut heap, &mut map] {
        rows.push(1);
        rows.resize(5, 2);
        rows[0] = 3;
        rows.truncate(4);
        rows.push(4);
    }

    assert_eq!(heap, map);
    assert_eq!(map.as_slice(), &[3, 2, 2, 2, 4]);
}

// Goal: cutting a mapped list back forgets its rows, and longer cuts change nothing. Method:
// truncate past the length, then clear, and push again.
#[test]
fn mapped_rows_cut_back_and_refill() {
    let mut rows = mapped(8);
    rows.resize(3, 7);

    rows.truncate(5);
    assert_eq!(rows.len(), 3);
    rows.clear();
    rows.push(9);

    assert_eq!(rows.as_slice(), &[9]);
}

// Goal: a mapped list keeps its capacity rather than growing. Method: fill it, then push once
// more.
#[test]
#[should_panic(expected = "length_new <= self.capacity")]
fn mapped_rows_refuse_a_row_past_their_capacity() {
    let mut rows = mapped(2);
    rows.resize(2, 0);
    assert_eq!(rows.capacity(), 2);

    rows.push(0);
}

// Goal: heap rows grow as a `Vec` does. Method: push past an empty list's capacity.
#[test]
fn heap_rows_grow_past_their_capacity() {
    let mut rows = Rows::with_capacity(1);

    rows.push(1_u64);
    rows.push(2);

    assert!(rows.capacity() >= 2);
    assert_eq!(rows.as_slice(), &[1, 2]);
}

// Goal: a mapping takes no memory for the pages its rows never write. Method: ask the system
// which pages of a fresh mapping, and of one with its first row written, hold memory. Whether a
// written page stays in memory is the system's choice, so only the untouched pages are checked.
#[test]
fn mapped_rows_take_no_pages_they_never_write() {
    let mut rows = mapped(1 << 20);
    assert!(resident(&rows).iter().all(|&page| !page));

    rows.push(1);

    assert!(resident(&rows)[1..].iter().all(|&page| !page));
}

// Goal: a mapping no slice could span, or of nothing, is refused before any system call.
// Method: ask for a capacity whose size overflows and for none.
#[test]
fn mapping_refuses_sizes_no_slice_spans() {
    for capacity in [
        0,
        usize::MAX,
        usize::MAX / 8,
        (isize::MAX.unsigned_abs() / 8) + 1,
    ] {
        let refused = Rows::<u64>::mapped(capacity).err().unwrap();

        assert_eq!(refused.kind(), io::ErrorKind::InvalidInput, "{capacity}");
        assert_eq!(refused.raw_os_error(), None, "{capacity}");
    }
}

// Goal: recovery's file reports a map the system refuses and gives back the maps it already
// made. Method: make the third of its three maps ask `mmap` for no bytes, which the system
// refuses, and count the unmaps on this thread.
#[test]
fn recovery_file_gives_back_its_maps_when_one_fails() {
    let mut refused = None;

    let unmapped = unmaps_in(Some(3), || refused = DecodedFile::for_recovery().err());

    let refused = refused.unwrap();
    assert_eq!(refused.raw_os_error(), Some(EINVAL));
    assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(unmapped, 2);
}

// Goal: recovery's file gives back each of its maps once it drops, and none before. Method:
// count the unmaps on this thread while the file lives and after it drops.
#[test]
fn recovery_file_gives_back_its_maps_when_dropped() {
    let mut unmapped_while_open = None;

    let unmapped = unmaps_in(None, || {
        let file = DecodedFile::for_recovery().unwrap();
        unmapped_while_open = Some(UNMAPPED.get());
        drop(file);
    });

    assert_eq!(unmapped_while_open, Some(0));
    assert_eq!(unmapped, 3);
}

// <mach/vm_statistics.h> and <mach/mach_vm.h> of the macOS SDK.
const VM_PAGE_QUERY_PAGE_PRESENT: c_int = 0x0001;
const VM_PAGE_QUERY_PAGE_PAGED_OUT: c_int = 0x0010;
const VM_PAGE_QUERY_PAGE_REUSABLE: c_int = 0x0800;

unsafe extern "C" {
    static mach_task_self_: u32;
    fn mach_vm_page_query(
        target_map: u32,
        offset: u64,
        disposition: *mut c_int,
        ref_count: *mut c_int,
    ) -> c_int;
}

fn charged(address: usize) -> bool {
    let mut disposition = 0;
    let mut references = 0;
    // SAFETY: this queries our task and writes only the two supplied integers.
    let result = unsafe {
        mach_vm_page_query(
            mach_task_self_,
            u64::try_from(address).unwrap(),
            &raw mut disposition,
            &raw mut references,
        )
    };
    assert_eq!(result, 0);

    disposition & (VM_PAGE_QUERY_PAGE_PRESENT | VM_PAGE_QUERY_PAGE_PAGED_OUT) != 0
        && disposition & VM_PAGE_QUERY_PAGE_REUSABLE == 0
}

#[test]
fn the_seal_returns_spare_pages_and_takes_back_only_the_pages_it_needs() {
    // Ask the kernel about two distant pages after a large seal, a smaller one and a refill.
    let mut rows = mapped(131_072);
    rows.resize(rows.capacity(), 1);
    let middle = std::ptr::from_ref(&rows[32_768]).addr();
    let last = std::ptr::from_ref(&rows[131_071]).addr();

    rows.release().unwrap();
    assert!(!charged(middle));
    assert!(!charged(last));

    rows.prepare(32_769).unwrap();
    rows.resize(32_769, 2);
    assert_eq!(rows[32_768], 2);
    assert!(charged(middle));
    assert!(!charged(last));

    rows.prepare(rows.capacity()).unwrap();
    rows.resize(rows.capacity(), 3);
    assert_eq!(rows[131_071], 3);
    assert!(charged(last));
}

#[test]
fn oscillating_across_the_first_batch_keeps_the_second_batch_ready() {
    // Alternate by one row around the boundary. The next release should only
    // happen when a substantially larger pass has ended.
    let mut rows = mapped(131_072);
    let batch = super::BATCH_BYTES / size_of::<u64>();
    rows.release_spare().unwrap();
    rows.prepare(batch + 1).unwrap();
    rows.resize(batch + 1, 1);
    rows.truncate(batch);
    super::fail_next_release();

    rows.release_spare().unwrap();

    rows.prepare(rows.capacity()).unwrap();
    rows.resize(rows.capacity(), 2);
    rows.truncate(batch);
    assert_eq!(
        rows.release_spare().unwrap_err().raw_os_error(),
        Some(EINVAL)
    );
}

#[test]
fn a_smaller_busy_pass_keeps_its_prefix_and_returns_the_tail() {
    // Keep a live row just past the first batch and check the distant page separately.
    let mut rows = mapped(131_072);
    rows.resize(rows.capacity(), 7);
    let last = std::ptr::from_ref(&rows[131_071]).addr();
    rows.truncate(16_385);

    rows.release_spare().unwrap();

    assert_eq!(rows[16_384], 7);
    assert!(charged(std::ptr::from_ref(&rows[16_384]).addr()));
    assert!(!charged(last));
}

#[test]
fn returning_spare_pages_keeps_live_rows_and_retries_only_failed_returns() {
    // Refuse the first return. A full batch and a quiet pass after a successful
    // return must both leave the next injected failure for a later small pass.
    let mut rows = mapped(131_072);
    rows.resize(rows.capacity(), 1);
    let last = std::ptr::from_ref(&rows[131_071]).addr();
    super::fail_next_release();
    rows.release_spare().unwrap();
    assert_eq!(rows[131_071], 1);
    rows.truncate(3);

    assert_eq!(
        rows.release_spare().unwrap_err().raw_os_error(),
        Some(EINVAL)
    );
    rows.release_spare().unwrap();
    assert!(!charged(last));
    super::fail_next_reuse();
    assert_eq!(
        rows.prepare(rows.capacity()).unwrap_err().raw_os_error(),
        Some(EINVAL)
    );
    super::fail_next_release();
    rows.release_spare().unwrap();
    rows.prepare(rows.capacity()).unwrap();
    rows.resize(rows.capacity(), 2);

    assert_eq!(&rows[..4], &[1, 1, 1, 2]);
    assert_eq!(rows[131_071], 2);
    assert!(charged(last));
    rows.clear();
    assert_eq!(
        rows.release_spare().unwrap_err().raw_os_error(),
        Some(EINVAL)
    );
}

#[test]
fn a_small_pass_retries_returning_pages_after_an_error() {
    // Refuse the first return, then check the last page after a pass using only the first.
    let mut rows = mapped(131_072);
    rows.resize(rows.capacity(), 1);
    let last = std::ptr::from_ref(&rows[131_071]).addr();
    super::fail_next_release();
    assert_eq!(
        rows.release().unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    rows.push(2);
    rows.release().unwrap();
    assert!(!charged(last));
}
