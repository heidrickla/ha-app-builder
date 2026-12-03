//! The file handle this crate gives out. It holds a standard file that no caller can reach, and
//! every call that reads, writes, seeks or syncs it goes through [`crate::blocking::check`], so
//! a read on an async task is caught the same as an open is.

use std::fs;
use std::io::{self, IoSlice, IoSliceMut, Read, Seek, SeekFrom, Write};

use crate::blocking::check;

/// An open file. Made by [`crate::Tree::open_file`] and the opening calls of [`crate::local`].
#[derive(Debug)]
pub struct File {
    inner: fs::File,
}

impl File {
    pub(crate) fn new(inner: fs::File) -> Self {
        Self { inner }
    }

    /// Flushes the data and the metadata to the disk.
    ///
    /// # Errors
    /// The disk refuses the flush.
    pub fn sync_all(&self) -> io::Result<()> {
        check("File::sync_all");
        self.inner.sync_all()
    }

    /// Flushes the data to the disk.
    ///
    /// # Errors
    /// The disk refuses the flush.
    pub fn sync_data(&self) -> io::Result<()> {
        check("File::sync_data");
        self.inner.sync_data()
    }
}

impl Read for File {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        check("File::read");
        self.inner.read(buf)
    }

    fn read_vectored(&mut self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        check("File::read_vectored");
        self.inner.read_vectored(bufs)
    }

    fn read_to_end(&mut self, buf: &mut Vec<u8>) -> io::Result<usize> {
        check("File::read_to_end");
        self.inner.read_to_end(buf)
    }

    fn read_to_string(&mut self, buf: &mut String) -> io::Result<usize> {
        check("File::read_to_string");
        self.inner.read_to_string(buf)
    }
}

impl Write for File {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        check("File::write");
        self.inner.write(buf)
    }

    fn write_vectored(&mut self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        check("File::write_vectored");
        self.inner.write_vectored(bufs)
    }

    fn flush(&mut self) -> io::Result<()> {
        check("File::flush");
        self.inner.flush()
    }
}

impl Seek for File {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        check("File::seek");
        self.inner.seek(pos)
    }
}
