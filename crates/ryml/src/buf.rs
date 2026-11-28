//! Fallible contiguous scratch storage shared by growable and fixed paths.
//!
//! A logical buffer over either an owned `Vec` or a borrowed slice. Growth is
/// fallible: report the required capacity instead of panicking.
use core::ops::{Deref, DerefMut};

use crate::CapacityError;

/// A contiguous logical buffer with fallible growth.
///
/// The growable implementation allocates; the fixed implementation only uses
/// the initialized prefix of a caller-provided slice. Indexing and iteration
/// are shared through the slice deref, keeping parser and resolver algorithms
/// independent of the storage backend.
pub(crate) trait Buf<T>: Deref<Target = [T]> + DerefMut {
    fn clear(&mut self);
    fn push(&mut self, value: T) -> Result<(), CapacityError>;
    fn pop(&mut self) -> Option<T>;
    fn resize(&mut self, len: usize, value: T) -> Result<(), CapacityError>
    where
        T: Clone;
}

#[cfg(feature = "alloc")]
impl<T> Buf<T> for alloc::vec::Vec<T> {
    fn clear(&mut self) {
        alloc::vec::Vec::clear(self);
    }

    fn push(&mut self, value: T) -> Result<(), CapacityError> {
        let required = self.len().saturating_add(1);
        self.try_reserve(1)
            .map_err(|_| CapacityError::nodes(required))?;
        alloc::vec::Vec::push(self, value);
        Ok(())
    }

    fn pop(&mut self) -> Option<T> {
        alloc::vec::Vec::pop(self)
    }

    fn resize(&mut self, len: usize, value: T) -> Result<(), CapacityError>
    where
        T: Clone,
    {
        if len > self.len() {
            self.try_reserve_exact(len - self.len())
                .map_err(|_| CapacityError::nodes(len))?;
        }
        alloc::vec::Vec::resize(self, len, value);
        Ok(())
    }
}

/// Initialized-prefix storage over a caller-provided slice.
#[doc(hidden)]
pub struct FixedBuf<'a, T> {
    buf: &'a mut [T],
    len: usize,
}

impl<'a, T> FixedBuf<'a, T> {
    pub(crate) fn new(buf: &'a mut [T]) -> Self {
        FixedBuf { buf, len: 0 }
    }
}

impl<T> Deref for FixedBuf<'_, T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.buf[..self.len]
    }
}

impl<T> DerefMut for FixedBuf<'_, T> {
    fn deref_mut(&mut self) -> &mut [T] {
        &mut self.buf[..self.len]
    }
}

/// Type-erased choice between owned growable storage and borrowed fixed
/// storage. Resolver entry points share one implementation through this enum.
pub(crate) enum Scratch<'a, T> {
    #[cfg(feature = "alloc")]
    Growable(alloc::vec::Vec<T>),
    Fixed(FixedBuf<'a, T>),
}

impl<'a, T> Scratch<'a, T> {
    #[cfg(feature = "alloc")]
    pub(crate) fn growable() -> Self {
        Scratch::Growable(alloc::vec::Vec::new())
    }

    pub(crate) fn fixed(buf: &'a mut [T]) -> Self {
        Scratch::Fixed(FixedBuf::new(buf))
    }
}

impl<T> Deref for Scratch<'_, T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        match self {
            #[cfg(feature = "alloc")]
            Scratch::Growable(buf) => buf,
            Scratch::Fixed(buf) => buf,
        }
    }
}

impl<T> DerefMut for Scratch<'_, T> {
    fn deref_mut(&mut self) -> &mut [T] {
        match self {
            #[cfg(feature = "alloc")]
            Scratch::Growable(buf) => buf,
            Scratch::Fixed(buf) => buf,
        }
    }
}

impl<T: Copy> Buf<T> for Scratch<'_, T> {
    fn clear(&mut self) {
        match self {
            #[cfg(feature = "alloc")]
            Scratch::Growable(buf) => Buf::clear(buf),
            Scratch::Fixed(buf) => Buf::clear(buf),
        }
    }

    fn push(&mut self, value: T) -> Result<(), CapacityError> {
        match self {
            #[cfg(feature = "alloc")]
            Scratch::Growable(buf) => Buf::push(buf, value),
            Scratch::Fixed(buf) => Buf::push(buf, value),
        }
    }

    fn pop(&mut self) -> Option<T> {
        match self {
            #[cfg(feature = "alloc")]
            Scratch::Growable(buf) => Buf::pop(buf),
            Scratch::Fixed(buf) => Buf::pop(buf),
        }
    }

    fn resize(&mut self, len: usize, value: T) -> Result<(), CapacityError>
    where
        T: Clone,
    {
        match self {
            #[cfg(feature = "alloc")]
            Scratch::Growable(buf) => Buf::resize(buf, len, value),
            Scratch::Fixed(buf) => Buf::resize(buf, len, value),
        }
    }
}

impl<T: Copy> Buf<T> for FixedBuf<'_, T> {
    fn clear(&mut self) {
        self.len = 0;
    }

    fn push(&mut self, value: T) -> Result<(), CapacityError> {
        if self.len == self.buf.len() {
            return Err(CapacityError::nodes(self.len.saturating_add(1)));
        }
        self.buf[self.len] = value;
        self.len += 1;
        Ok(())
    }

    fn pop(&mut self) -> Option<T> {
        if self.len == 0 {
            return None;
        }
        self.len -= 1;
        Some(self.buf[self.len])
    }

    fn resize(&mut self, len: usize, value: T) -> Result<(), CapacityError>
    where
        T: Clone,
    {
        if len > self.buf.len() {
            return Err(CapacityError::nodes(len));
        }
        if len > self.len {
            self.buf[self.len..len].fill(value);
        }
        self.len = len;
        Ok(())
    }
}
