//! Kernel Heap Allocator (`GlobalAlloc`) with Coalescing Free-List.
//!
//! Backed by non-contiguous 4 KiB physical frames mapped virtually into a
//! contiguous kernel heap VA space (`0x0000_2000_0000_0000..`), enforcing the
//! kernel heap budget ceiling (64 MiB max).

use core::alloc::{GlobalAlloc, Layout};
use core::ptr::null_mut;

use crate::arch::mmu::{self, MemAttr};
use crate::klog;
use crate::log::LogLevel;
use crate::memory::phys::{self, PAGE_SIZE};
use crate::sync::SpinLock;

pub const KERNEL_HEAP_VA_BASE: u64 = 0x0000_2000_0000_0000;
pub const INITIAL_HEAP_PAGES: usize = 128; // 512 KiB initial heap
pub const MAX_HEAP_BYTES: usize = 64 * 1024 * 1024; // 64 MiB hard cap

#[repr(C)]
struct FreeBlock {
    size: usize,
    next: *mut FreeBlock,
}

#[repr(C)]
struct AllocHeader {
    block_start: usize,
    block_size: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct HeapStats {
    pub mapped_bytes: usize,
    pub free_bytes: usize,
    pub used_bytes: usize,
    pub active_allocs: usize,
}

struct LinkedListHeap {
    initialized: bool,
    mapped_end: usize,
    head: *mut FreeBlock,
    total_bytes: usize,
    free_bytes: usize,
    active_allocs: usize,
}

unsafe impl Send for LinkedListHeap {}

impl LinkedListHeap {
    const fn empty() -> Self {
        Self {
            initialized: false,
            mapped_end: KERNEL_HEAP_VA_BASE as usize,
            head: null_mut(),
            total_bytes: 0,
            free_bytes: 0,
            active_allocs: 0,
        }
    }

    #[inline]
    fn align_up(addr: usize, align: usize) -> Option<usize> {
        addr.checked_add(align - 1)
            .map(|value| value & !(align - 1))
    }

    fn growth_bytes(min_bytes: usize, total_bytes: usize) -> Option<usize> {
        let rounded_min = min_bytes.checked_add(PAGE_SIZE - 1)?;
        let pages_needed = (rounded_min / PAGE_SIZE).max(16);
        let add_bytes = pages_needed.checked_mul(PAGE_SIZE)?;
        if total_bytes.checked_add(add_bytes)? > MAX_HEAP_BYTES {
            return None;
        }
        Some(add_bytes)
    }

    unsafe fn insert_free_block(&mut self, addr: usize, size: usize) {
        if size < core::mem::size_of::<FreeBlock>() {
            return;
        }
        let block = addr as *mut FreeBlock;
        (*block).size = size;
        (*block).next = null_mut();

        let mut prev: *mut FreeBlock = null_mut();
        let mut curr = self.head;
        while !curr.is_null() && (curr as usize) < addr {
            prev = curr;
            curr = (*curr).next;
        }

        // Insert between prev and curr
        (*block).next = curr;
        if prev.is_null() {
            self.head = block;
        } else {
            (*prev).next = block;
        }

        self.free_bytes += size;

        // Coalesce with next
        if !curr.is_null() && addr + size == (curr as usize) {
            (*block).size += (*curr).size;
            (*block).next = (*curr).next;
        }

        // Coalesce with prev
        if !prev.is_null() && (prev as usize) + (*prev).size == addr {
            (*prev).size += (*block).size;
            (*prev).next = (*block).next;
        }
    }

    unsafe fn grow(&mut self, min_bytes: usize) -> bool {
        let Some(add_bytes) = Self::growth_bytes(min_bytes, self.total_bytes) else {
            return false;
        };
        let pages_needed = add_bytes / PAGE_SIZE;

        let region_start = self.mapped_end;
        let l0 = mmu::kernel_l0_paddr();
        let mut mapped_ok = 0usize;
        for i in 0..pages_needed {
            let va = (region_start + i * PAGE_SIZE) as u64;
            let Some(pa) = phys::alloc_frame() else {
                break;
            };
            if mmu::map_page_4k(l0, va, pa, MemAttr::NormalRw).is_err() {
                let _ = phys::free_frame(pa);
                break;
            }
            mapped_ok += PAGE_SIZE;
        }

        if mapped_ok == 0 {
            return false;
        }

        mmu::invalidate_tlb_all();
        self.mapped_end += mapped_ok;
        self.total_bytes += mapped_ok;
        self.insert_free_block(region_start, mapped_ok);
        true
    }

    unsafe fn alloc(&mut self, layout: Layout) -> *mut u8 {
        if !self.initialized {
            return null_mut();
        }
        let align = layout
            .align()
            .max(core::mem::align_of::<AllocHeader>())
            .max(16);
        let req_size = layout.size().max(1);
        let header_size = core::mem::size_of::<AllocHeader>();
        let Some(grow_size) = req_size
            .checked_add(align)
            .and_then(|size| size.checked_add(header_size))
            .and_then(|size| size.checked_add(PAGE_SIZE))
        else {
            return null_mut();
        };

        for _attempt in 0..2 {
            let mut prev: *mut FreeBlock = null_mut();
            let mut curr = self.head;

            while !curr.is_null() {
                let block_addr = curr as usize;
                let block_size = (*curr).size;

                let Some(payload_addr) = block_addr
                    .checked_add(header_size)
                    .and_then(|addr| Self::align_up(addr, align))
                else {
                    return null_mut();
                };
                let header_addr = payload_addr - header_size;
                let Some(total_end) = payload_addr
                    .checked_add(req_size)
                    .and_then(|addr| Self::align_up(addr, 16))
                else {
                    return null_mut();
                };
                let Some(needed_from_block) = total_end.checked_sub(block_addr) else {
                    return null_mut();
                };
                let Some(block_end) = block_addr.checked_add(block_size) else {
                    return null_mut();
                };

                if needed_from_block <= block_size && total_end <= block_end {
                    // Remove curr from free list
                    let next = (*curr).next;
                    if prev.is_null() {
                        self.head = next;
                    } else {
                        (*prev).next = next;
                    }
                    self.free_bytes -= block_size;

                    // Return front slack if large enough
                    let front_slack = header_addr - block_addr;
                    if front_slack >= core::mem::size_of::<FreeBlock>() {
                        self.insert_free_block(block_addr, front_slack);
                    }

                    // Return tail slack if large enough
                    let alloc_start = if front_slack >= core::mem::size_of::<FreeBlock>() {
                        header_addr
                    } else {
                        block_addr
                    };
                    let alloc_size = total_end - alloc_start;
                    let tail_slack = block_end - total_end;
                    let final_block_size = if tail_slack >= core::mem::size_of::<FreeBlock>() {
                        self.insert_free_block(total_end, tail_slack);
                        alloc_size
                    } else {
                        alloc_size + tail_slack
                    };

                    let hdr = header_addr as *mut AllocHeader;
                    (*hdr).block_start = alloc_start;
                    (*hdr).block_size = final_block_size;
                    self.active_allocs += 1;
                    return payload_addr as *mut u8;
                }

                prev = curr;
                curr = (*curr).next;
            }

            // Need more virtual/physical backing
            if !self.grow(grow_size) {
                break;
            }
        }
        null_mut()
    }

    unsafe fn dealloc(&mut self, ptr: *mut u8) {
        if ptr.is_null() || !self.initialized {
            return;
        }
        let hdr = (ptr as usize - core::mem::size_of::<AllocHeader>()) as *const AllocHeader;
        let start = (*hdr).block_start;
        let size = (*hdr).block_size;
        self.active_allocs = self.active_allocs.saturating_sub(1);
        self.insert_free_block(start, size);
    }
}

pub struct KernelAllocator {
    inner: SpinLock<LinkedListHeap>,
}

impl KernelAllocator {
    pub const fn new() -> Self {
        Self {
            inner: SpinLock::new(LinkedListHeap::empty()),
        }
    }
}

unsafe impl GlobalAlloc for KernelAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.inner.lock().alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
        self.inner.lock().dealloc(ptr);
    }
}

#[global_allocator]
static KERNEL_HEAP: KernelAllocator = KernelAllocator::new();

/// Initialize kernel heap by mapping `INITIAL_HEAP_PAGES` into virtual memory.
pub fn init() -> Result<(), &'static str> {
    let l0 = mmu::kernel_l0_paddr();
    if l0 == 0 {
        return Err("Cannot initialize heap before MMU");
    }

    let mut guard = KERNEL_HEAP.inner.lock();
    if guard.initialized {
        return Err("Kernel heap is already initialized");
    }

    let initial_bytes = INITIAL_HEAP_PAGES * PAGE_SIZE;
    let mut mapped_pages = 0usize;
    for i in 0..INITIAL_HEAP_PAGES {
        let va = KERNEL_HEAP_VA_BASE + (i * PAGE_SIZE) as u64;
        let Some(pa) = phys::alloc_frame() else {
            let cleanup_failed = rollback_heap_mappings(l0, mapped_pages);
            return Err(if cleanup_failed {
                "Out of physical memory during heap init; rollback incomplete"
            } else {
                "Out of physical memory during heap init"
            });
        };
        if let Err(error) = mmu::map_page_4k(l0, va, pa, MemAttr::NormalRw) {
            let current_frame_cleanup_failed = phys::free_frame(pa).is_err();
            let previous_mapping_cleanup_failed = rollback_heap_mappings(l0, mapped_pages);
            return Err(if current_frame_cleanup_failed || previous_mapping_cleanup_failed {
                "Heap mapping failed; rollback incomplete"
            } else {
                error
            });
        }
        mapped_pages += 1;
    }
    mmu::invalidate_tlb_all();

    guard.initialized = true;
    guard.mapped_end = KERNEL_HEAP_VA_BASE as usize + initial_bytes;
    guard.total_bytes = initial_bytes;
    unsafe {
        guard.insert_free_block(KERNEL_HEAP_VA_BASE as usize, initial_bytes);
    }
    drop(guard);

    klog!(
        LogLevel::Info,
        "heap",
        "Kernel heap initialized: VA={:#x}, initial={} KiB, max={} MiB",
        KERNEL_HEAP_VA_BASE,
        initial_bytes / 1024,
        MAX_HEAP_BYTES / (1024 * 1024)
    );

    Ok(())
}

fn rollback_heap_mappings(l0: u64, mapped_pages: usize) -> bool {
    let mut cleanup_failed = false;
    for page in 0..mapped_pages {
        let va = KERNEL_HEAP_VA_BASE + (page * PAGE_SIZE) as u64;
        match mmu::unmap_page_4k(l0, va) {
            Ok(Some(pa)) => {
                if phys::free_frame(pa).is_err() {
                    cleanup_failed = true;
                }
            }
            Ok(None) | Err(_) => cleanup_failed = true,
        }
    }
    mmu::invalidate_tlb_all();
    cleanup_failed
}

/// Check the heap's checked alignment and growth arithmetic without changing allocator state.
pub fn self_test() -> Result<(), &'static str> {
    if LinkedListHeap::align_up(usize::MAX, 16).is_some() {
        return Err("Heap alignment overflow was not rejected");
    }
    if LinkedListHeap::growth_bytes(usize::MAX, INITIAL_HEAP_PAGES * PAGE_SIZE).is_some() {
        return Err("Heap growth overflow was not rejected");
    }
    Ok(())
}

pub fn stats() -> HeapStats {
    let guard = KERNEL_HEAP.inner.lock();
    HeapStats {
        mapped_bytes: guard.total_bytes,
        free_bytes: guard.free_bytes,
        used_bytes: guard.total_bytes.saturating_sub(guard.free_bytes),
        active_allocs: guard.active_allocs,
    }
}
