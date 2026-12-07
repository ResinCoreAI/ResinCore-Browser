//! [`BoundedVec`] and [`CapacityError`] (phase-1 design §4.3).

use core::fmt;
use core::ops::Deref;

/// A size limit was reached. Callers turn this into their own "limit exceeded" error or a
/// `truncated` flag; it never means memory corruption.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct CapacityError;

impl fmt::Display for CapacityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("capacity limit reached")
    }
}

impl std::error::Error for CapacityError {}

/// A `Vec` with a maximum length. [`try_push`](BoundedVec::try_push) fails instead of growing
/// past the maximum, so stacks driven by untrusted input stay bounded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundedVec<T> {
    inner: Vec<T>,
    max: usize,
}

impl<T> BoundedVec<T> {
    /// An empty vector that holds at most `max` items. Does not allocate.
    pub const fn new(max: usize) -> Self {
        Self {
            inner: Vec::new(),
            max,
        }
    }

    /// Append `value`, or return `Err(CapacityError)` (dropping nothing) when full.
    pub fn try_push(&mut self, value: T) -> Result<(), CapacityError> {
        if self.inner.len() >= self.max {
            return Err(CapacityError);
        }
        self.inner.push(value);
        Ok(())
    }

    /// Remove and return the last item.
    pub fn pop(&mut self) -> Option<T> {
        self.inner.pop()
    }

    /// Shorten to `len` items (no-op if already shorter).
    pub fn truncate(&mut self, len: usize) {
        self.inner.truncate(len);
    }

    /// Remove all items, keeping the allocation.
    pub fn clear(&mut self) {
        self.inner.clear();
    }

    /// The maximum length.
    pub const fn max(&self) -> usize {
        self.max
    }

    /// `true` when another push would fail.
    pub fn is_full(&self) -> bool {
        self.inner.len() >= self.max
    }

    /// Mutable access to the last item.
    pub fn last_mut(&mut self) -> Option<&mut T> {
        self.inner.last_mut()
    }

    /// Mutable access to item `index`.
    pub fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        self.inner.get_mut(index)
    }

    /// Remove and return item `index`, shifting later items down.
    pub fn remove(&mut self, index: usize) -> Option<T> {
        if index < self.inner.len() {
            Some(self.inner.remove(index))
        } else {
            None
        }
    }

    /// Insert at `index` (shifting later items up). Fails when full or `index > len`.
    pub fn try_insert(&mut self, index: usize, value: T) -> Result<(), CapacityError> {
        if self.inner.len() >= self.max || index > self.inner.len() {
            return Err(CapacityError);
        }
        self.inner.insert(index, value);
        Ok(())
    }

    /// The items as a slice.
    pub fn as_slice(&self) -> &[T] {
        &self.inner
    }

    /// Bytes reserved on the heap.
    pub fn heap_bytes(&self) -> usize {
        self.inner.capacity() * core::mem::size_of::<T>()
    }
}

impl<T> Deref for BoundedVec<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.inner
    }
}

impl<'a, T> IntoIterator for &'a BoundedVec<T> {
    type Item = &'a T;
    type IntoIter = core::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.inner.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_until_full() {
        let mut v = BoundedVec::new(3);
        assert!(v.is_empty());
        for i in 0..3 {
            v.try_push(i).unwrap();
        }
        assert!(v.is_full());
        assert_eq!(v.try_push(9), Err(CapacityError));
        assert_eq!(v.as_slice(), &[0, 1, 2]);
        assert_eq!(v.pop(), Some(2));
        v.try_push(7).unwrap();
        assert_eq!(&*v, &[0, 1, 7]);
        assert_eq!(v.max(), 3);
        assert_eq!(v.iter().sum::<i32>(), 8);
    }

    #[test]
    fn insert_remove_truncate() {
        let mut v = BoundedVec::new(4);
        v.try_push(1).unwrap();
        v.try_push(3).unwrap();
        v.try_insert(1, 2).unwrap();
        assert_eq!(v.as_slice(), &[1, 2, 3]);
        assert_eq!(v.try_insert(9, 0), Err(CapacityError));
        v.try_insert(0, 0).unwrap();
        assert_eq!(v.try_insert(0, 0), Err(CapacityError));
        assert_eq!(v.remove(0), Some(0));
        assert_eq!(v.remove(10), None);
        if let Some(x) = v.last_mut() {
            *x = 30;
        }
        if let Some(x) = v.get_mut(0) {
            *x = 10;
        }
        assert_eq!(v.as_slice(), &[10, 2, 30]);
        v.truncate(1);
        assert_eq!(v.len(), 1);
        v.clear();
        assert!(v.is_empty());
        assert!(v.heap_bytes() >= 4 * core::mem::size_of::<i32>());
    }

    #[test]
    fn zero_max() {
        let mut v: BoundedVec<u8> = BoundedVec::new(0);
        assert_eq!(v.try_push(1), Err(CapacityError));
        assert_eq!(v.heap_bytes(), 0);
    }

    #[test]
    fn error_displays() {
        assert_eq!(CapacityError.to_string(), "capacity limit reached");
    }
}
