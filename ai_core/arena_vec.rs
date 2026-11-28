use core::alloc::Layout;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::ptr::NonNull;
use core::slice;

use crate::memory::ai_arena::{self, AiArenaError};

pub struct ArenaVec<T: Copy> {
    ptr: NonNull<T>,
    len: usize,
    marker: PhantomData<T>,
}

unsafe impl<T: Copy + Send> Send for ArenaVec<T> {}

impl<T: Copy> ArenaVec<T> {
    pub fn zeroed(len: usize) -> Result<Self, AiArenaError> {
        let layout = Layout::array::<T>(len).map_err(|_| AiArenaError::LimitExceeded)?;
        let ptr = ai_arena::allocate(layout)?.cast::<T>();
        Ok(Self {
            ptr,
            len,
            marker: PhantomData,
        })
    }

    pub fn from_slice(values: &[T]) -> Result<Self, AiArenaError> {
        let mut result = Self::zeroed(values.len())?;
        result.copy_from_slice(values);
        Ok(result)
    }
}

impl<T: Copy> Deref for ArenaVec<T> {
    type Target = [T];

    fn deref(&self) -> &Self::Target {
        unsafe { slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }
}

impl<T: Copy> DerefMut for ArenaVec<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        unsafe { slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }
}

impl<T: Copy> Drop for ArenaVec<T> {
    fn drop(&mut self) {
        if let Err(error) = unsafe { ai_arena::deallocate(self.ptr.cast()) } {
            crate::klog!(
                crate::log::LogLevel::Error,
                "ai",
                "Failed to release AI arena buffer: {:?}",
                error
            );
        }
    }
}
