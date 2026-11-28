//! Byte sinks used by the YAML and JSON emitters.
//!
//! Implement `Writer` to emit output to any destination: a slice, a vector,
//! a `fmt::Write` sink, or an I/O writer.

use core::fmt;

use super::EmitError;

/// A byte sink used by the YAML and JSON emitters.
///
/// Implement this to write output to any destination: a slice, a vector,
/// a formatter, or an I/O writer.
pub trait Writer {
    /// Append all bytes, or return the sink's error.
    fn append(&mut self, bytes: &[u8]) -> Result<(), EmitError>;

    /// Append one byte `count` times.
    fn repeat(&mut self, byte: u8, count: usize) -> Result<(), EmitError> {
        const ZEROS: [u8; 64] = [0; 64];
        let mut block = ZEROS;
        block.fill(byte);
        let mut left = count;
        while left >= block.len() {
            self.append(&block)?;
            left -= block.len();
        }
        self.append(&block[..left])
    }
}

impl<W: Writer + ?Sized> Writer for &mut W {
    fn append(&mut self, bytes: &[u8]) -> Result<(), EmitError> {
        (**self).append(bytes)
    }

    fn repeat(&mut self, byte: u8, count: usize) -> Result<(), EmitError> {
        (**self).repeat(byte, count)
    }
}

pub(crate) struct SliceWriter<'a> {
    buf: &'a mut [u8],
    pos: usize,
}

impl<'a> SliceWriter<'a> {
    pub(crate) fn new(buf: &'a mut [u8]) -> Self {
        SliceWriter { buf, pos: 0 }
    }

    pub(crate) fn finish(self) -> (&'a mut [u8], usize) {
        let len = if self.pos <= self.buf.len() {
            self.pos
        } else {
            0
        };
        (&mut self.buf[..len], self.pos)
    }
}

impl Writer for SliceWriter<'_> {
    fn append(&mut self, bytes: &[u8]) -> Result<(), EmitError> {
        let end = self.pos.saturating_add(bytes.len());
        if end <= self.buf.len() {
            self.buf[self.pos..end].copy_from_slice(bytes);
        }
        self.pos = end;
        Ok(())
    }

    fn repeat(&mut self, byte: u8, count: usize) -> Result<(), EmitError> {
        let end = self.pos.saturating_add(count);
        if end <= self.buf.len() {
            self.buf[self.pos..end].fill(byte);
        }
        self.pos = end;
        Ok(())
    }
}

/// Adapt a [`fmt::Write`] sink to the byte-oriented emitter.
///
/// Each emitted fragment must be valid UTF-8. Invalid bytes are reported as
/// [`EmitError::Fmt`], just like an underlying formatting failure.
pub struct FmtWriter<W> {
    inner: W,
}

impl<W> FmtWriter<W> {
    /// Wrap a formatting sink.
    pub fn new(inner: W) -> Self {
        FmtWriter { inner }
    }

    /// Recover the formatting sink.
    pub fn into_inner(self) -> W {
        self.inner
    }
}

impl<W: fmt::Write> Writer for FmtWriter<W> {
    fn append(&mut self, bytes: &[u8]) -> Result<(), EmitError> {
        let text = core::str::from_utf8(bytes).map_err(|_| EmitError::Fmt)?;
        self.inner.write_str(text).map_err(|_| EmitError::Fmt)
    }
}

/// Adapt a [`std::io::Write`] sink, using `write_all` for every fragment.
#[cfg(feature = "std")]
pub struct IoWriter<W> {
    inner: W,
}

#[cfg(feature = "std")]
impl<W> IoWriter<W> {
    /// Wrap an I/O sink.
    pub fn new(inner: W) -> Self {
        IoWriter { inner }
    }

    /// Recover the I/O sink.
    pub fn into_inner(self) -> W {
        self.inner
    }
}

#[cfg(feature = "std")]
impl<W: std::io::Write> Writer for IoWriter<W> {
    fn append(&mut self, bytes: &[u8]) -> Result<(), EmitError> {
        self.inner.write_all(bytes).map_err(EmitError::Io)
    }
}
