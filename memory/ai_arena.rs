//! Physically backed, EL1-only memory arena reserved for AI workloads.
//!
//! The arena maps frames on demand into its own kernel virtual range. Its free
//! list and allocation headers live in the arena itself, not in the 64 MiB
//! kernel heap.

use core::alloc::Layout;
use core::ptr::{self, null_mut, NonNull};

use crate::arch::mmu::{self, MemAttr};
use crate::memory::phys::{self, PAGE_SIZE};
use crate::sync::SpinLock;

pub const AI_ARENA_BASE: u64 = mmu::AI_ARENA_VA_BASE;
pub const DEFAULT_AI_LIMIT_BYTES: usize = 5 * 1024 * 1024 * 1024;
pub const MAX_AI_LIMIT_BYTES: usize = mmu::AI_ARENA_VA_LIMIT_BYTES;

const MIN_GROW_BYTES: usize = 64 * 1024;
const FREE_BATCH_PAGES: usize = 64;
const ALLOC_MAGIC: u64 = 0x4E45_584F_5341_494D;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AiArenaError {
    NotInitialized,
    InvalidLimit,
    LimitBelowCommitted,
    LimitExceeded,
    PhysicalAllocatorTestFailed,
    OutOfMemory,
    MappingFailed,
    InvalidPointer,
    CorruptMapping,
    PhysicalFreeFailed,
    InsufficientMemoryForStress,
    PhysicalSaturationNotReached,
    SystemReserveViolation,
}

#[derive(Clone, Copy, Debug)]
pub struct AiArenaStats {
    pub configured_limit_bytes: usize,
    pub mapped_bytes: usize,
    pub free_bytes: usize,
    pub used_bytes: usize,
    pub active_allocations: usize,
    pub physical_free_bytes: usize,
    pub physical_reserve_bytes: usize,
}

#[repr(C)]
struct FreeBlock {
    size: usize,
    next: *mut FreeBlock,
}

#[repr(C)]
struct AllocHeader {
    magic: u64,
    block_start: usize,
    block_size: usize,
    payload_size: usize,
}

struct AiArenaState {
    initialized: bool,
    limit_bytes: usize,
    mapped_end: usize,
    head: *mut FreeBlock,
    mapped_bytes: usize,
    free_bytes: usize,
    active_allocations: usize,
}

unsafe impl Send for AiArenaState {}

impl AiArenaState {
    const fn new() -> Self {
        Self {
            initialized: false,
            limit_bytes: 0,
            mapped_end: AI_ARENA_BASE as usize,
            head: null_mut(),
            mapped_bytes: 0,
            free_bytes: 0,
            active_allocations: 0,
        }
    }

    fn set_limit(&mut self, limit_bytes: usize) -> Result<(), AiArenaError> {
        if limit_bytes == 0 || limit_bytes > MAX_AI_LIMIT_BYTES {
            return Err(AiArenaError::InvalidLimit);
        }
        let aligned_limit = limit_bytes & !(PAGE_SIZE - 1);
        if aligned_limit == 0 {
            return Err(AiArenaError::InvalidLimit);
        }
        if aligned_limit < self.mapped_bytes {
            return Err(AiArenaError::LimitBelowCommitted);
        }
        self.limit_bytes = aligned_limit;
        Ok(())
    }

    #[inline]
    fn align_up(value: usize, align: usize) -> Option<usize> {
        value
            .checked_add(align - 1)
            .map(|n| n & !(align - 1))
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

        (*block).next = curr;
        if prev.is_null() {
            self.head = block;
        } else {
            (*prev).next = block;
        }
        self.free_bytes += size;

        if !curr.is_null() && addr.checked_add(size) == Some(curr as usize) {
            (*block).size += (*curr).size;
            (*block).next = (*curr).next;
        }
        if !prev.is_null() && (prev as usize).checked_add((*prev).size) == Some(addr) {
            (*prev).size += (*block).size;
            (*prev).next = (*block).next;
        }
    }

    fn rollback_mappings(&self, start: usize, mapped_pages: usize) -> Result<(), AiArenaError> {
        let l0 = mmu::kernel_l0_paddr();
        let mut result = Ok(());
        let mut offset = 0usize;
        while offset < mapped_pages {
            let count = (mapped_pages - offset).min(FREE_BATCH_PAGES);
            let mut frames = [0u64; FREE_BATCH_PAGES];
            let mut frame_count = 0usize;
            for index in 0..count {
                let va = (start + (offset + index) * PAGE_SIZE) as u64;
                match mmu::unmap_ai_page_4k(l0, va) {
                    Ok(Some(pa)) => {
                        frames[frame_count] = pa;
                        frame_count += 1;
                    }
                    Ok(None) | Err(_) => result = Err(AiArenaError::CorruptMapping),
                }
            }
            mmu::invalidate_tlb_all();
            for pa in frames.iter().take(frame_count) {
                if phys::free_ai_frame(*pa).is_err() {
                    result = Err(AiArenaError::PhysicalFreeFailed);
                }
            }
            offset += count;
        }
        result
    }

    fn grow(&mut self, min_bytes: usize) -> Result<(), AiArenaError> {
        let minimum = Self::align_up(min_bytes, PAGE_SIZE)
            .ok_or(AiArenaError::LimitExceeded)?;
        let remaining = self.limit_bytes.saturating_sub(self.mapped_bytes);
        if minimum > remaining {
            return Err(AiArenaError::LimitExceeded);
        }
        let preferred = Self::align_up(min_bytes.max(MIN_GROW_BYTES), PAGE_SIZE)
            .ok_or(AiArenaError::LimitExceeded)?;
        let rounded = preferred.min(remaining);

        let start = self.mapped_end;
        let pages = rounded / PAGE_SIZE;
        let l0 = mmu::kernel_l0_paddr();
        let mut mapped_pages = 0usize;
        for index in 0..pages {
            let Some(pa) = phys::alloc_frame_for_ai() else {
                let rollback = self.rollback_mappings(start, mapped_pages);
                return rollback.and(Err(AiArenaError::OutOfMemory));
            };
            let va = (start + index * PAGE_SIZE) as u64;
            if mmu::map_ai_page_4k_if_unmapped(l0, va, pa).is_err() {
                let free_current = phys::free_ai_frame(pa);
                let rollback = self.rollback_mappings(start, mapped_pages);
                if free_current.is_err() {
                    return Err(AiArenaError::PhysicalFreeFailed);
                }
                return rollback.and(Err(AiArenaError::MappingFailed));
            }
            mapped_pages += 1;
        }

        mmu::invalidate_tlb_all();
        self.mapped_bytes += rounded;
        self.mapped_end += rounded;
        unsafe {
            self.insert_free_block(start, rounded);
        }
        Ok(())
    }

    fn allocate(&mut self, layout: Layout) -> Result<NonNull<u8>, AiArenaError> {
        if !self.initialized {
            return Err(AiArenaError::NotInitialized);
        }

        let align = layout
            .align()
            .max(core::mem::align_of::<AllocHeader>())
            .max(16);
        let request_size = layout.size().max(1);
        let header_size = core::mem::size_of::<AllocHeader>();
        let grow_size = request_size
            .checked_add(align)
            .and_then(|n| n.checked_add(header_size))
            .ok_or(AiArenaError::LimitExceeded)?;

        loop {
            let mut prev: *mut FreeBlock = null_mut();
            let mut curr = self.head;
            let mut found = None;
            unsafe {
                while !curr.is_null() {
                    let block_addr = curr as usize;
                    let block_end = block_addr
                        .checked_add((*curr).size)
                        .ok_or(AiArenaError::CorruptMapping)?;
                    let payload_addr = Self::align_up(
                        block_addr
                            .checked_add(header_size)
                            .ok_or(AiArenaError::LimitExceeded)?,
                        align,
                    )
                    .ok_or(AiArenaError::LimitExceeded)?;
                    let header_addr = payload_addr - header_size;
                    let total_end = Self::align_up(
                        payload_addr
                            .checked_add(request_size)
                            .ok_or(AiArenaError::LimitExceeded)?,
                        16,
                    )
                    .ok_or(AiArenaError::LimitExceeded)?;
                    if total_end <= block_end {
                        found = Some((
                            prev,
                            curr,
                            block_addr,
                            (*curr).size,
                            header_addr,
                            payload_addr,
                            total_end,
                        ));
                        break;
                    }
                    prev = curr;
                    curr = (*curr).next;
                }
            }

            if let Some((prev, curr, block_addr, block_size, header_addr, payload_addr, total_end)) =
                found
            {
                unsafe {
                    let next = (*curr).next;
                    if prev.is_null() {
                        self.head = next;
                    } else {
                        (*prev).next = next;
                    }
                    self.free_bytes -= block_size;

                    let front_slack = header_addr - block_addr;
                    if front_slack >= core::mem::size_of::<FreeBlock>() {
                        self.insert_free_block(block_addr, front_slack);
                    }

                    let alloc_start = if front_slack >= core::mem::size_of::<FreeBlock>() {
                        header_addr
                    } else {
                        block_addr
                    };
                    let alloc_size = total_end - alloc_start;
                    let tail_slack = block_addr + block_size - total_end;
                    let final_block_size = if tail_slack >= core::mem::size_of::<FreeBlock>() {
                        self.insert_free_block(total_end, tail_slack);
                        alloc_size
                    } else {
                        alloc_size + tail_slack
                    };

                    ptr::write(
                        header_addr as *mut AllocHeader,
                        AllocHeader {
                            magic: ALLOC_MAGIC,
                            block_start: alloc_start,
                            block_size: final_block_size,
                            payload_size: request_size,
                        },
                    );
                    ptr::write_bytes(payload_addr as *mut u8, 0, request_size);
                }
                self.active_allocations += 1;
                return NonNull::new(payload_addr as *mut u8)
                    .ok_or(AiArenaError::CorruptMapping);
            }

            self.grow(grow_size)?;
        }
    }

    unsafe fn deallocate(&mut self, ptr: NonNull<u8>) -> Result<(), AiArenaError> {
        if !self.initialized {
            return Err(AiArenaError::NotInitialized);
        }
        let payload_addr = ptr.as_ptr() as usize;
        let header_size = core::mem::size_of::<AllocHeader>();
        if payload_addr < AI_ARENA_BASE as usize + header_size
            || payload_addr >= self.mapped_end
        {
            return Err(AiArenaError::InvalidPointer);
        }
        let header_addr = payload_addr - header_size;
        let header = &mut *(header_addr as *mut AllocHeader);
        let block_end = header
            .block_start
            .checked_add(header.block_size)
            .ok_or(AiArenaError::InvalidPointer)?;
        let payload_end = payload_addr
            .checked_add(header.payload_size)
            .ok_or(AiArenaError::InvalidPointer)?;
        if header.magic != ALLOC_MAGIC
            || header.block_start < AI_ARENA_BASE as usize
            || header.block_start > header_addr
            || header.block_size < header_size
            || block_end > self.mapped_end
            || payload_end > block_end
        {
            return Err(AiArenaError::InvalidPointer);
        }

        ptr::write_bytes(ptr.as_ptr(), 0, header.payload_size);
        let block_start = header.block_start;
        let block_size = header.block_size;
        header.magic = 0;
        self.active_allocations = self
            .active_allocations
            .checked_sub(1)
            .ok_or(AiArenaError::InvalidPointer)?;
        self.insert_free_block(block_start, block_size);
        Ok(())
    }

    fn trim(&mut self) -> Result<usize, AiArenaError> {
        if !self.initialized {
            return Err(AiArenaError::NotInitialized);
        }
        let mut prev: *mut FreeBlock = null_mut();
        let mut curr = self.head;
        let mut tail = None;
        unsafe {
            while !curr.is_null() {
                if (curr as usize).checked_add((*curr).size) == Some(self.mapped_end) {
                    tail = Some((prev, curr, (*curr).size));
                    break;
                }
                prev = curr;
                curr = (*curr).next;
            }
        }
        let Some((prev, block, _block_size)) = tail else {
            return Ok(0);
        };
        let block_addr = block as usize;
        let trim_start = Self::align_up(block_addr, PAGE_SIZE)
            .ok_or(AiArenaError::CorruptMapping)?;
        if trim_start >= self.mapped_end {
            return Ok(0);
        }
        let l0 = mmu::kernel_l0_paddr();
        let pages = (self.mapped_end - trim_start) / PAGE_SIZE;
        for index in 0..pages {
            let va = (trim_start + index * PAGE_SIZE) as u64;
            if !mmu::is_page_mapped_in_l0(l0, va) {
                return Err(AiArenaError::CorruptMapping);
            }
        }

        let released_bytes = self.mapped_end - trim_start;
        unsafe {
            let prefix_bytes = trim_start - block_addr;
            if prefix_bytes >= core::mem::size_of::<FreeBlock>() {
                (*block).size = trim_start - block_addr;
            } else {
                if prev.is_null() {
                    self.head = (*block).next;
                } else {
                    (*prev).next = (*block).next;
                }
            }
            self.free_bytes -= if prefix_bytes >= core::mem::size_of::<FreeBlock>() {
                released_bytes
            } else {
                (*block).size
            };
        }
        self.mapped_bytes -= released_bytes;
        self.mapped_end = trim_start;

        let mut offset = 0usize;
        let mut trim_result = Ok(());
        while offset < pages {
            let count = (pages - offset).min(FREE_BATCH_PAGES);
            let mut frames = [0u64; FREE_BATCH_PAGES];
            let mut frame_count = 0usize;
            let mut result = Ok(());
            for index in 0..count {
                let va = (trim_start + (offset + index) * PAGE_SIZE) as u64;
                match mmu::unmap_ai_page_4k(l0, va) {
                    Ok(Some(pa)) => {
                        frames[frame_count] = pa;
                        frame_count += 1;
                    }
                    Ok(None) | Err(_) => result = Err(AiArenaError::CorruptMapping),
                }
            }
            mmu::invalidate_tlb_all();
            for pa in frames.iter().take(frame_count) {
                if phys::free_ai_frame(*pa).is_err() {
                    result = Err(AiArenaError::PhysicalFreeFailed);
                }
            }
            if result.is_err() && trim_result.is_ok() {
                trim_result = result;
            }
            offset += count;
        }
        trim_result?;
        Ok(released_bytes)
    }
}

static AI_ARENA: SpinLock<AiArenaState> = SpinLock::new(AiArenaState::new());

pub fn init(limit_bytes: usize) -> Result<(), AiArenaError> {
    if mmu::kernel_l0_paddr() == 0 || phys::stats().bitmap_paddr == 0 {
        return Err(AiArenaError::NotInitialized);
    }
    let mut arena = AI_ARENA.lock();
    if arena.initialized {
        return arena.set_limit(limit_bytes);
    }
    arena.set_limit(limit_bytes)?;
    arena.initialized = true;
    Ok(())
}

pub fn set_limit_bytes(limit_bytes: usize) -> Result<(), AiArenaError> {
    AI_ARENA.lock().set_limit(limit_bytes)
}

pub fn allocate(layout: Layout) -> Result<NonNull<u8>, AiArenaError> {
    AI_ARENA.lock().allocate(layout)
}

/// # Safety
/// `ptr` must be a live pointer returned by `allocate` and not previously freed.
pub unsafe fn deallocate(ptr: NonNull<u8>) -> Result<(), AiArenaError> {
    AI_ARENA.lock().deallocate(ptr)
}

pub fn trim() -> Result<usize, AiArenaError> {
    AI_ARENA.lock().trim()
}

pub fn stats() -> AiArenaStats {
    let arena = AI_ARENA.lock();
    let physical = phys::stats();
    let reserve_frames = phys::ai_reserve_frames();
    AiArenaStats {
        configured_limit_bytes: arena.limit_bytes,
        mapped_bytes: arena.mapped_bytes,
        free_bytes: arena.free_bytes,
        used_bytes: arena.mapped_bytes.saturating_sub(arena.free_bytes),
        active_allocations: arena.active_allocations,
        physical_free_bytes: physical.free_frames.saturating_mul(PAGE_SIZE),
        physical_reserve_bytes: reserve_frames.saturating_mul(PAGE_SIZE),
    }
}

pub fn self_test() -> Result<(), AiArenaError> {
    phys::self_test()
        .map_err(|_| AiArenaError::PhysicalAllocatorTestFailed)?;

    let before = stats();
    let before_ai_frames = phys::stats().ai_allocated_frames;
    let too_large = before
        .configured_limit_bytes
        .checked_add(PAGE_SIZE)
        .ok_or(AiArenaError::InvalidLimit)?;
    let too_large_layout =
        Layout::from_size_align(too_large, 16).map_err(|_| AiArenaError::InvalidLimit)?;
    match allocate(too_large_layout) {
        Err(AiArenaError::LimitExceeded) => {}
        Ok(ptr) => {
            unsafe { deallocate(ptr)?; }
            return Err(AiArenaError::LimitExceeded);
        }
        Err(error) => return Err(error),
    }
    if phys::stats().ai_allocated_frames != before_ai_frames {
        return Err(AiArenaError::CorruptMapping);
    }

    let small_layout = Layout::from_size_align(37, 64).map_err(|_| AiArenaError::InvalidLimit)?;
    let page_layout =
        Layout::from_size_align(PAGE_SIZE + 1, PAGE_SIZE).map_err(|_| AiArenaError::InvalidLimit)?;
    set_limit_bytes(16 * 1024)?;
    let first = allocate(small_layout)?;
    let second = match allocate(page_layout) {
        Ok(ptr) => ptr,
        Err(e) => {
            unsafe { let _ = deallocate(first); }
            let _ = trim();
            return Err(e);
        }
    };
    let saturated_ai_frames = phys::stats().ai_allocated_frames;
    let saturation_layout =
        Layout::from_size_align(16 * 1024, 16).map_err(|_| AiArenaError::InvalidLimit)?;
    match allocate(saturation_layout) {
        Err(AiArenaError::LimitExceeded) => {}
        Ok(ptr) => {
            unsafe { deallocate(ptr)?; }
            return Err(AiArenaError::LimitExceeded);
        }
        Err(error) => return Err(error),
    }
    if phys::stats().ai_allocated_frames != saturated_ai_frames {
        return Err(AiArenaError::CorruptMapping);
    }
    let first_start = first.as_ptr() as usize;
    let first_end = first_start + 37;
    let second_start = second.as_ptr() as usize;
    let second_end = second_start + PAGE_SIZE + 1;
    if first_start % 64 != 0
        || second_start % PAGE_SIZE != 0
        || (first_start < second_end && second_start < first_end)
    {
        unsafe {
            let _ = deallocate(first);
            let _ = deallocate(second);
        }
        let _ = trim();
        return Err(AiArenaError::CorruptMapping);
    }
    let first_page_va = (first_start & !(PAGE_SIZE - 1)) as u64;
    let kernel_l0 = mmu::kernel_l0_paddr();
    if mmu::map_page_4k(kernel_l0, first_page_va, 0, MemAttr::NormalRw).is_ok()
        || mmu::unmap_page_4k(kernel_l0, first_page_va).is_ok()
        || !mmu::is_page_mapped_in_l0(kernel_l0, first_page_va)
    {
        unsafe {
            let _ = deallocate(first);
            let _ = deallocate(second);
        }
        let _ = trim();
        return Err(AiArenaError::CorruptMapping);
    }
    unsafe {
        for index in 0..37 {
            if first.as_ptr().add(index).read() != 0 {
                let _ = deallocate(first);
                let _ = deallocate(second);
                let _ = trim();
                return Err(AiArenaError::CorruptMapping);
            }
        }
        first.as_ptr().write_bytes(0xA5, 37);
        if first.as_ptr().read() != 0xA5 {
            let _ = deallocate(first);
            let _ = deallocate(second);
            let _ = trim();
            return Err(AiArenaError::CorruptMapping);
        }
        deallocate(first)?;
        deallocate(second)?;
    }
    if trim()? == 0 || stats().mapped_bytes != 0 || stats().active_allocations != 0 {
        return Err(AiArenaError::CorruptMapping);
    }
    set_limit_bytes(before.configured_limit_bytes)?;
    if phys::stats().ai_allocated_frames != before_ai_frames {
        return Err(AiArenaError::CorruptMapping);
    }
    if unsafe { deallocate(first) } != Err(AiArenaError::InvalidPointer) {
        return Err(AiArenaError::InvalidPointer);
    }
    Ok(())
}

#[cfg(feature = "ai-arena-memory-stress")]
pub fn stress_test() -> Result<(), AiArenaError> {
    let before_arena = stats();
    if before_arena.mapped_bytes != 0 || before_arena.active_allocations != 0 {
        return Err(AiArenaError::CorruptMapping);
    }

    let before_phys = phys::stats();
    let reserve_frames = phys::ai_reserve_frames();
    let allocatable_frames = before_phys.free_frames.saturating_sub(reserve_frames);
    if allocatable_frames < 4096 {
        return Err(AiArenaError::InsufficientMemoryForStress);
    }
    let request_frames = allocatable_frames
        .checked_add(2)
        .ok_or(AiArenaError::LimitExceeded)?;
    let request_bytes = request_frames
        .checked_mul(PAGE_SIZE)
        .ok_or(AiArenaError::LimitExceeded)?;
    let minimum_with_overhead = request_bytes
        .checked_add(PAGE_SIZE + core::mem::size_of::<AllocHeader>())
        .ok_or(AiArenaError::LimitExceeded)?;
    let minimum_with_overhead = AiArenaState::align_up(minimum_with_overhead, PAGE_SIZE)
        .ok_or(AiArenaError::LimitExceeded)?;
    if minimum_with_overhead > before_arena.configured_limit_bytes {
        return Err(AiArenaError::InvalidLimit);
    }
    let layout = Layout::from_size_align(request_bytes, PAGE_SIZE)
        .map_err(|_| AiArenaError::InvalidLimit)?;

    match allocate(layout) {
        Err(AiArenaError::OutOfMemory) => {}
        Ok(ptr) => {
            unsafe { deallocate(ptr)?; }
            trim()?;
            return Err(AiArenaError::PhysicalSaturationNotReached);
        }
        Err(error) => return Err(error),
    }

    let after_arena = stats();
    let after_phys = phys::stats();
    if after_arena.mapped_bytes != before_arena.mapped_bytes
        || after_arena.free_bytes != before_arena.free_bytes
        || after_arena.active_allocations != before_arena.active_allocations
        || after_phys.ai_allocated_frames != before_phys.ai_allocated_frames
    {
        return Err(AiArenaError::CorruptMapping);
    }
    if after_phys.free_frames < phys::ai_system_reserve_frames() {
        return Err(AiArenaError::SystemReserveViolation);
    }
    Ok(())
}
