//! C and Rust use the same WASI-libc allocator, so there is one heap.
use std::alloc::{GlobalAlloc, Layout};
use std::ptr::null_mut;
unsafe extern "C" {
    fn malloc(size: usize) -> *mut u8;
    fn aligned_alloc(alignment: usize, size: usize) -> *mut u8;
    fn free(ptr: *mut u8);
}
struct LibcAllocator;
unsafe impl GlobalAlloc for LibcAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let size = layout.size().max(1);
        if layout.align() <= 16 { unsafe { malloc(size) } } else {
            let Some(rounded) = size.checked_next_multiple_of(layout.align()) else { return null_mut() };
            unsafe { aligned_alloc(layout.align(), rounded) }
        }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) { unsafe { free(ptr) } }
}
#[global_allocator]
static ALLOCATOR: LibcAllocator = LibcAllocator;
