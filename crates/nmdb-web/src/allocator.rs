//! Makes the memory grow in large steps. The one of the C library asks for 64 KB each time, and a browser can look for garbage after each.

use core::alloc::{GlobalAlloc, Layout};
use core::arch::wasm32::memory_size;
use core::hint::black_box;
use core::sync::atomic::{AtomicUsize, Ordering};
use std::alloc::System;

const PAGE: usize = 64 << 10;

pub struct Allocator {
    /// The pages when this last looked
    pages: AtomicUsize,
}

impl Allocator {
    pub const fn new() -> Self {
        Allocator { pages: AtomicUsize::new(0) }
    }

    /// If the memory has grown, this lets it grow by a quarter more. What is free stays with the allocator, so the next ones get it.
    fn grow_ahead(&self) {
        let pages = memory_size(0);
        if pages == self.pages.load(Ordering::Relaxed) {
            return;
        }
        let ahead = Layout::array::<u8>(pages / 4 * PAGE).expect("it is a part of the memory");
        // SAFETY: the size is not 0, because the module starts with more than four pages. The block is freed as it was made.
        unsafe {
            // Without `black_box`, the compiler leaves both calls out.
            let block = black_box(System.alloc(ahead));
            if !block.is_null() {
                System.dealloc(block, ahead);
            }
        }
        self.pages.store(memory_size(0), Ordering::Relaxed);
    }
}

// SAFETY: all blocks come from `System`, and go back to it with the same layout.
unsafe impl GlobalAlloc for Allocator {
    /// # Safety
    /// As for [`GlobalAlloc::alloc`].
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: same contract.
        let block = unsafe { System.alloc(layout) };
        self.grow_ahead();
        block
    }

    /// # Safety
    /// As for [`GlobalAlloc::alloc_zeroed`].
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: same contract.
        let block = unsafe { System.alloc_zeroed(layout) };
        self.grow_ahead();
        block
    }

    /// # Safety
    /// As for [`GlobalAlloc::realloc`].
    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: same contract.
        let block = unsafe { System.realloc(block, layout, size) };
        self.grow_ahead();
        block
    }

    /// # Safety
    /// As for [`GlobalAlloc::dealloc`].
    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        // SAFETY: same contract.
        unsafe { System.dealloc(block, layout) }
    }
}
