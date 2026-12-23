//! A growable array bounded in both modes.

use core::fmt;
use core::ops::{Deref, DerefMut};

use crate::error::Full;

/// A growable array holding at most `N` items, with or without `alloc`.
///
/// For tables whose bound is a policy rather than an allocator limit, and for
/// temporaries that are bounded by the table they are built from.
pub struct BoundedVec<T, const N: usize> {
    // Modified for VTS1176: upstream stores the items inline, with `heapless`.
    inner: alloc::vec::Vec<T>,
}

impl<T, const N: usize> BoundedVec<T, N> {
    pub const fn new() -> Self {
        Self {
            inner: alloc::vec::Vec::new(),
        }
    }

    /// Append an item, handing it back if there is no room.
    pub fn push(&mut self, item: T) -> Result<(), T> {
        if self.is_full() {
            return Err(item);
        }
        self.inner.push(item);
        Ok(())
    }

    /// Append every item of `iter`, stopping at the first that does not fit.
    pub fn try_extend(&mut self, iter: impl IntoIterator<Item = T>) -> Result<(), Full> {
        for item in iter {
            self.push(item).map_err(|_| Full)?;
        }
        Ok(())
    }

    pub fn is_full(&self) -> bool {
        self.inner.len() >= N
    }

    /// Remove the item at `index`, shifting the ones after it down.
    ///
    /// # Panics
    /// Panics if `index` is out of bounds.
    pub fn remove(&mut self, index: usize) -> T {
        self.inner.remove(index)
    }

    /// Remove the item at `index`, moving the last item into its place.
    ///
    /// # Panics
    /// Panics if `index` is out of bounds.
    pub fn swap_remove(&mut self, index: usize) -> T {
        self.inner.swap_remove(index)
    }

    pub fn clear(&mut self) {
        self.inner.clear()
    }

    pub fn retain(&mut self, f: impl FnMut(&T) -> bool) {
        self.inner.retain(f)
    }

    pub fn as_slice(&self) -> &[T] {
        &self.inner
    }
}

// Modified for VTS1176: the rest of what the stack uses of `heapless::Vec`.
impl<T: Clone, const N: usize> BoundedVec<T, N> {
    /// Copy `items`, if at most `N`.
    pub fn from_slice(items: &[T]) -> Result<Self, Full> {
        if items.len() > N {
            return Err(Full);
        }
        Ok(Self { inner: items.to_vec() })
    }

    /// Append a copy of `items`, all or nothing.
    pub fn extend_from_slice(&mut self, items: &[T]) -> Result<(), Full> {
        if items.len() > N - self.inner.len() {
            return Err(Full);
        }
        self.inner.extend_from_slice(items);
        Ok(())
    }
}

impl<T: Clone, const N: usize> Clone for BoundedVec<T, N> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<T: PartialEq, const N: usize> PartialEq for BoundedVec<T, N> {
    fn eq(&self, other: &Self) -> bool {
        self.inner == other.inner
    }
}

impl<T: Eq, const N: usize> Eq for BoundedVec<T, N> {}

impl<T, const N: usize> Default for BoundedVec<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, const N: usize> Deref for BoundedVec<T, N> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.inner
    }
}

impl<T, const N: usize> DerefMut for BoundedVec<T, N> {
    fn deref_mut(&mut self) -> &mut [T] {
        &mut self.inner
    }
}

impl<T: fmt::Debug, const N: usize> fmt::Debug for BoundedVec<T, N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_slice(), f)
    }
}

impl<T, const N: usize> IntoIterator for BoundedVec<T, N> {
    type Item = T;
    type IntoIter = alloc::vec::IntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        self.inner.into_iter()
    }
}

impl<'a, T, const N: usize> IntoIterator for &'a BoundedVec<T, N> {
    type Item = &'a T;
    type IntoIter = core::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a, T, const N: usize> IntoIterator for &'a mut BoundedVec<T, N> {
    type Item = &'a mut T;
    type IntoIter = core::slice::IterMut<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}
