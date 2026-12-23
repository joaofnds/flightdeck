//! The app's allocator, which maps each large block from the system and unmaps it as it is
//! freed. The system's own allocator keeps freed blocks for reuse and macOS goes on charging
//! the app for them, about 300 MB after a long range opens, and asking for them back through
//! `malloc_zone_pressure_relief` returned nothing on macOS 27.3.

use std::alloc::{GlobalAlloc, Layout, System};

#[global_allocator]
static ALLOCATOR: LargeBlocks = LargeBlocks;

struct LargeBlocks;

/// Mapping costs two system calls and the clearing of each page, so small blocks stay with the
/// system, though one live block holds the pages around it. After a tour of the ranges the system
/// held 131 MB of pages for its blocks at a limit of 32 KB, and 66 MB at 8 KB. A block just over
/// 8 KB leaves half of its page unused.
const MAPPED_BYTES_MIN: usize = 8 * 1024;
/// Every mapping starts on a page, and Intel Macs have the smaller pages.
const MAPPED_ALIGNMENT_MAX: usize = 4_096;
/// The larger page of the two, so a block ends on a page on every Mac.
const PAGE_BYTES: usize = 16 * 1024;

fn mapped(layout: Layout) -> bool {
    layout.size() >= MAPPED_BYTES_MIN && layout.align() <= MAPPED_ALIGNMENT_MAX
}

// SAFETY: a layout alone decides who holds a block, and the caller frees or resizes a block
// with the layout it was made with, so each block goes back to the allocator it came from. No
// path panics.
unsafe impl GlobalAlloc for LargeBlocks {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if mapped(layout) {
            block_map(layout.size())
        } else {
            // SAFETY: the caller keeps the contract, which is the system allocator's too.
            unsafe { System.alloc(layout) }
        }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if mapped(layout) {
            // The system hands out new pages zeroed.
            block_map(layout.size())
        } else {
            // SAFETY: as in `alloc`.
            unsafe { System.alloc_zeroed(layout) }
        }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if mapped(layout) {
            // SAFETY: the block is a whole mapping of this size, which the caller has let go.
            unsafe { block_unmap(block, layout.size()) };
        } else {
            // SAFETY: as in `alloc`.
            unsafe { System.dealloc(block, layout) };
        }
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: the caller promises a size that is not zero and that fits with this alignment.
        let resized = unsafe { Layout::from_size_align_unchecked(size, layout.align()) };
        if !mapped(layout) && !mapped(resized) {
            // SAFETY: as in `alloc`.
            return unsafe { System.realloc(block, layout, size) };
        }
        if mapped(layout) && mapped(resized) {
            // SAFETY: the block is a whole mapping of the old size, which the caller owns.
            if unsafe { block_resize(block, layout.size(), size) } {
                return block;
            }
        }

        // SAFETY: `resized` is a valid layout, as above.
        let moved = unsafe { self.alloc(resized) };
        if !moved.is_null() {
            // SAFETY: both blocks hold the shorter of the two sizes, and the new one overlaps
            // nothing. The caller gives the old block up once it has the new one.
            unsafe {
                std::ptr::copy_nonoverlapping(block, moved, layout.size().min(size));
                self.dealloc(block, layout);
            }
        }
        moved
    }
}

/// A new zeroed mapping with room for `bytes`, or null where the system refuses one, as an
/// allocator answers a refusal.
fn block_map(bytes: usize) -> *mut u8 {
    let address = pages_map(std::ptr::null_mut(), pages_bytes(bytes));
    if address == libc::MAP_FAILED {
        std::ptr::null_mut()
    } else {
        address.cast()
    }
}

/// Makes room for `bytes_new` where the block stands: false where another mapping follows it, and
/// the block is as it was. A list that doubles would otherwise hold both of its copies at once,
/// which for an hour of every App is 90 MB more.
///
/// # Safety
///
/// `block` is a mapping `block_map` made of `bytes`, and nothing uses it past `bytes_new`.
unsafe fn block_resize(block: *mut u8, bytes: usize, bytes_new: usize) -> bool {
    let kept = pages_bytes(bytes);
    let wanted = pages_bytes(bytes_new);
    if wanted <= kept {
        // SAFETY: the tail lies inside the block, past every byte the caller keeps.
        unsafe { pages_unmap(block.wrapping_add(wanted).cast(), kept - wanted) };
        return true;
    }

    // The system takes the address as a wish and never maps over another mapping.
    let end = block.wrapping_add(kept).cast();
    let added = pages_map(end, wanted - kept);
    if added == end {
        return true;
    }
    if added != libc::MAP_FAILED {
        // SAFETY: the mapping was just made, and nothing uses it.
        unsafe { pages_unmap(added, wanted - kept) };
    }
    false
}

/// # Safety
///
/// `block` is a mapping `block_map` made of `bytes`, which nothing uses again.
unsafe fn block_unmap(block: *mut u8, bytes: usize) {
    // SAFETY: the caller gives the whole block up.
    unsafe { pages_unmap(block.cast(), pages_bytes(bytes)) };
}

/// The whole pages `bytes` take. A layout's size leaves room to round up.
fn pages_bytes(bytes: usize) -> usize {
    bytes.next_multiple_of(PAGE_BYTES)
}

fn pages_map(wish: *mut libc::c_void, bytes: usize) -> *mut libc::c_void {
    // SAFETY: a new anonymous mapping, never over an existing one, touches no other memory.
    unsafe {
        libc::mmap(
            wish,
            bytes,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    }
}

/// # Safety
///
/// The pages are mapped by `pages_map`, and nothing uses them again.
unsafe fn pages_unmap(pages: *mut libc::c_void, bytes: usize) {
    if bytes == 0 {
        return;
    }
    // SAFETY: the caller gives the pages up.
    if unsafe { libc::munmap(pages, bytes) } != 0 {
        // The report asks only for small blocks, so it never comes back here.
        collector::diagnostics::error(format_args!(
            "releasing {bytes} bytes of pages: {}",
            std::io::Error::last_os_error()
        ));
    }
}
