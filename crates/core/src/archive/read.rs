//! Reading parts of a file, wherever it is.

use super::pack::damaged;
use crate::error::{Error, Result};
use crate::seal::Keys;
use std::fs::File;
use std::io::{self, BufRead, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

/// Something of a known size that can be read anywhere.
pub trait ReadAt: Send + Sync {
    fn size(&self) -> u64;

    /// All of `buf` is inside of it.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()>;
}

impl ReadAt for Vec<u8> {
    fn size(&self) -> u64 {
        self.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        buf.copy_from_slice(&self[offset as usize..][..buf.len()]);
        Ok(())
    }
}

/// A local file.
pub struct Local {
    file: Mutex<File>,
    size: u64,
}

impl Local {
    pub fn new(file: File) -> Result<Self> {
        let size = file.metadata()?.len();
        let file = Mutex::new(file);
        Ok(Self { file, size })
    }
}

impl ReadAt for Local {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        file.seek(SeekFrom::Start(offset))?;
        Ok(file.read_exact(buf)?)
    }
}

/// Counts what is read.
pub struct Counted {
    pub inner: Arc<dyn ReadAt>,
    pub bytes: Arc<AtomicU64>,
}

impl ReadAt for Counted {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.bytes.fetch_add(buf.len() as u64, Relaxed);
        self.inner.read_at(offset, buf)
    }
}

/// A part of something larger.
#[derive(Clone)]
pub struct Region {
    source: Arc<dyn ReadAt>,
    start: u64,
    size: u64,
}

impl Region {
    pub fn all(source: Arc<dyn ReadAt>) -> Self {
        let size = source.size();
        Self {
            source,
            start: 0,
            size,
        }
    }

    pub fn into_inner(self) -> Arc<dyn ReadAt> {
        self.source
    }

    pub fn part(&self, start: u64, size: u64) -> Result<Self> {
        match start.checked_add(size) {
            Some(end) if end <= self.size => Ok(Self {
                source: self.source.clone(),
                start: self.start + start,
                size,
            }),
            _ => Err(damaged("something lies behind its end")),
        }
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn read(&self, offset: u64, len: u64) -> Result<Vec<u8>> {
        let part = self.part(offset, len)?;
        let mut buf = vec![0; len as usize];
        if len > 0 {
            self.source.read_at(part.start, &mut buf)?;
        }
        Ok(buf)
    }
}

/// How much is asked for if nobody knows how much it will be.
const USUAL: u64 = 64 << 10;

/// An encrypted file, read from where it is needed.
struct Window {
    source: Arc<dyn ReadAt>,
    at: u64,
    buf: Vec<u8>,
    used: usize,
    /// Bytes that will be needed from here on.
    ahead: Arc<AtomicU64>,
}

impl BufRead for Window {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.used == self.buf.len() {
            self.at += self.buf.len() as u64;
            self.used = 0;
            let len = self.ahead.swap(USUAL, Relaxed).max(USUAL);
            let len = len.min(self.source.size().saturating_sub(self.at));
            self.buf.resize(len as usize, 0);
            if len > 0 {
                let read = self.source.read_at(self.at, &mut self.buf);
                read.map_err(Error::into_io)?;
            }
        }
        Ok(&self.buf[self.used..])
    }

    fn consume(&mut self, n: usize) {
        self.used += n;
    }
}

impl Read for Window {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.fill_buf()?.read(out)?;
        self.consume(n);
        Ok(n)
    }
}

impl Seek for Window {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let now = self.at + self.used as u64;
        let to = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.source.size().checked_add_signed(n),
            SeekFrom::Current(n) => now.checked_add_signed(n),
        };
        let to = to.ok_or(io::ErrorKind::InvalidInput)?;
        match to.checked_sub(self.at) {
            Some(used) if used <= self.buf.len() as u64 => self.used = used as usize,
            _ => {
                (self.at, self.used) = (to, 0);
                self.buf.clear();
            }
        }
        Ok(to)
    }
}

/// What is in an encrypted file. It has pieces that can be opened one by one, so a part
/// of it takes no more than a part of the file.
struct Opened<S> {
    stream: Mutex<S>,
    size: u64,
    ahead: Arc<AtomicU64>,
}

impl<S: Read + Seek + Send> ReadAt for Opened<S> {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        // Each piece has 64 KiB and 16 bytes, and the ends need not be at its ends.
        let pieces = buf.len() as u64 / (64 << 10) + 2;
        self.ahead.store(pieces * ((64 << 10) + 16), Relaxed);
        let mut stream = self.stream.lock().unwrap_or_else(PoisonError::into_inner);
        let read = stream.seek(SeekFrom::Start(offset));
        read.and_then(|_| stream.read_exact(buf))
            .map_err(crate::codec::broken)
    }
}

pub fn decrypt(source: Arc<dyn ReadAt>, keys: &Keys) -> Result<Arc<dyn ReadAt>> {
    let ahead = Arc::new(AtomicU64::new(USUAL));
    let window = Window {
        source,
        at: 0,
        buf: Vec::new(),
        used: 0,
        ahead: ahead.clone(),
    };
    let mut stream = keys.open(window)?;
    // This also makes certain that the last piece is there.
    let size = stream
        .seek(SeekFrom::End(0))
        .map_err(crate::codec::broken)?;
    Ok(Arc::new(Opened {
        stream: Mutex::new(stream),
        size,
        ahead,
    }))
}
