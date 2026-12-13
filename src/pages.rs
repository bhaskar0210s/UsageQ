//! Fixed-size arrays on their own anonymous VM pages. The scanner's large buffers live here
//! instead of in malloc, so they start zeroed and go straight back to the OS when released,
//! without fragmenting the heap the UI shares.

use core::ptr;

use crate::os::*;

/// Holds plain data only: zeroed memory must be a valid `T`.
pub struct PageArray<T: Copy> {
    data: *mut T,
    len: usize,
}

unsafe impl<T: Copy + Send> Send for PageArray<T> {}

impl<T: Copy> PageArray<T> {
    pub const fn new() -> PageArray<T> {
        PageArray { data: ptr::null_mut(), len: 0 }
    }

    /// Replaces the contents with `n` zeroed elements. Returns false if the mapping failed.
    pub fn allocate(&mut self, n: usize) -> bool {
        self.release();
        if n == 0 {
            return true;
        }
        let p = unsafe {
            mmap(ptr::null_mut(), n * size_of::<T>(), PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0)
        };
        if p == MAP_FAILED {
            return false;
        }
        self.data = p.cast();
        self.len = n;
        true
    }

    /// Grows to `n` elements, keeping the existing ones.
    pub fn grow(&mut self, n: usize) -> bool {
        if n <= self.len {
            return true;
        }
        let mut bigger = PageArray::new();
        if !bigger.allocate(n) {
            return false;
        }
        if self.len > 0 {
            unsafe { ptr::copy_nonoverlapping(self.data, bigger.data, self.len) };
        }
        core::mem::swap(self, &mut bigger);
        true
    }

    pub fn release(&mut self) {
        if !self.data.is_null() {
            unsafe { munmap(self.data.cast(), self.len * size_of::<T>()) };
        }
        self.data = ptr::null_mut();
        self.len = 0;
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn as_ptr(&self) -> *const T {
        self.data
    }

    pub fn as_mut_ptr(&mut self) -> *mut T {
        self.data
    }
}

impl<T: Copy> core::ops::Deref for PageArray<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        if self.data.is_null() { &[] } else { unsafe { core::slice::from_raw_parts(self.data, self.len) } }
    }
}

impl<T: Copy> core::ops::DerefMut for PageArray<T> {
    fn deref_mut(&mut self) -> &mut [T] {
        if self.data.is_null() { &mut [] } else { unsafe { core::slice::from_raw_parts_mut(self.data, self.len) } }
    }
}

impl<T: Copy> Default for PageArray<T> {
    fn default() -> Self {
        PageArray::new()
    }
}

impl<T: Copy> Drop for PageArray<T> {
    fn drop(&mut self) {
        self.release();
    }
}
