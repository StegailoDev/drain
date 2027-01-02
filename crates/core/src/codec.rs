//! Files as they are stored: compressed, then encrypted, with a BLAKE3 hash of the
//! result. Reading finds out by itself how a file was written.

use crate::error::{Result, err};
use crate::seal::{Keys, Sealed, Sealer};
use crate::settings::Compress;
use crate::sys::private_file;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;

/// What a written file turned out to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Written {
    pub size: u64,
    pub hash: blake3::Hash,
}

/// Hashes and counts what is written to a file.
pub struct Hashed<W: Write = File> {
    file: BufWriter<W>,
    hasher: blake3::Hasher,
    size: u64,
}

impl Hashed {
    pub fn create(path: &Path) -> Result<Self> {
        Ok(Self::new(private_file(path)?))
    }
}

impl<W: Write> Hashed<W> {
    pub fn new(out: W) -> Self {
        Self {
            file: BufWriter::with_capacity(256 << 10, out),
            hasher: blake3::Hasher::new(),
            size: 0,
        }
    }

    pub fn finish(mut self) -> Result<Written> {
        self.file.flush()?;
        Ok(Written {
            size: self.size,
            hash: self.hasher.finalize(),
        })
    }
}

impl<W: Write> Write for Hashed<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let n = self.file.write(data)?;
        self.hasher.update(&data[..n]);
        self.size += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

pub fn hash_file(path: &Path) -> Result<Written> {
    let mut file = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0; 256 << 10];
    let mut size = 0;
    loop {
        match file.read(&mut buf)? {
            0 => break,
            n => {
                hasher.update(&buf[..n]);
                size += n as u64;
            }
        }
    }
    let hash = hasher.finalize();
    Ok(Written { size, hash })
}

/// Compresses and encrypts what is written to it.
pub enum Encoder<W: Write> {
    Plain(Sealed<W>),
    Gzip(flate2::write::GzEncoder<Sealed<W>>),
    Zstd(zstd::stream::write::Encoder<'static, Sealed<W>>),
}

impl<W: Write> Encoder<W> {
    pub fn new(
        out: W,
        sealer: Option<&Sealer>,
        compress: Compress,
        threads: u32,
        long: bool,
    ) -> Result<Self> {
        let out = Sealed::new(out, sealer)?;
        Ok(match compress {
            Compress::None => Self::Plain(out),
            Compress::Gzip(level) => Self::Gzip(flate2::write::GzEncoder::new(
                out,
                flate2::Compression::new(level),
            )),
            Compress::Zstd(level) => {
                let mut encoder = zstd::stream::write::Encoder::new(out, level)?;
                encoder.include_checksum(true)?;
                if threads > 1 {
                    encoder.multithread(threads)?;
                }
                if long {
                    // The most that zstd reads without being told to.
                    encoder.long_distance_matching(true)?;
                    encoder.window_log(27)?;
                }
                Self::Zstd(encoder)
            }
        })
    }

    pub fn into_inner(self) -> Result<W> {
        match self {
            Self::Plain(out) => out,
            Self::Gzip(encoder) => encoder.finish()?,
            Self::Zstd(encoder) => encoder.finish()?,
        }
        .finish()
    }
}

impl Encoder<Hashed> {
    pub fn create(
        path: &Path,
        sealer: Option<&Sealer>,
        compress: Compress,
        threads: u32,
        long: bool,
    ) -> Result<Self> {
        Self::new(Hashed::create(path)?, sealer, compress, threads, long)
    }
}

impl<W: Write> Encoder<Hashed<W>> {
    pub fn finish(self) -> Result<Written> {
        self.into_inner()?.finish()
    }
}

impl<W: Write> Write for Encoder<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(out) => out.write(data),
            Self::Gzip(out) => out.write(data),
            Self::Zstd(out) => out.write(data),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(out) => out.flush(),
            Self::Gzip(out) => out.flush(),
            Self::Zstd(out) => out.flush(),
        }
    }
}

pub fn suffix(compress: Compress) -> &'static str {
    match compress {
        Compress::None => "",
        Compress::Gzip(_) => ".gz",
        Compress::Zstd(_) => ".zst",
    }
}

/// Decrypts and decompresses, if necessary.
pub fn decode<'a>(input: impl Read + 'a, keys: &Keys) -> Result<Box<dyn BufRead + 'a>> {
    let mut reader: Box<dyn BufRead + 'a> = Box::new(BufReader::with_capacity(256 << 10, input));
    if starts_with(&mut reader, crate::seal::MAGIC)? {
        reader = Box::new(BufReader::with_capacity(64 << 10, keys.open(reader)?));
    }
    Ok(if starts_with(&mut reader, &[0x28, 0xb5, 0x2f, 0xfd])? {
        let decoder = zstd::stream::read::Decoder::with_buffer(reader)?;
        Box::new(BufReader::with_capacity(128 << 10, decoder))
    } else if starts_with(&mut reader, &[0x1f, 0x8b, 0x08])? {
        let decoder = flate2::bufread::MultiGzDecoder::new(reader);
        Box::new(BufReader::with_capacity(64 << 10, decoder))
    } else {
        reader
    })
}

/// Looks at the beginning, which has to be in the first piece of the buffer.
pub fn starts_with(reader: &mut Box<dyn BufRead + '_>, magic: &[u8]) -> Result<bool> {
    let start = reader.fill_buf().map_err(broken)?;
    Ok(start.starts_with(magic))
}

/// For errors while decoding: they mean that the file is damaged, unless it could
/// not be read.
pub fn broken(e: io::Error) -> crate::Error {
    if e.get_ref().is_some_and(|inner| inner.is::<crate::Error>()) || e.raw_os_error().is_some() {
        return e.into();
    }
    err!(Corrupt, "the file is damaged: {e}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::TempDir;

    #[test]
    fn round_trips() {
        let dir = TempDir::new(None).unwrap();
        let path = dir.join("x");
        let data: Vec<u8> = (0..700_000u32)
            .map(|i| (i.wrapping_mul(i) >> 7) as u8)
            .collect();
        for (compress, threads, long) in [
            (Compress::None, 1, false),
            (Compress::Gzip(6), 1, false),
            (Compress::Zstd(3), 1, false),
            (Compress::Zstd(5), 3, true),
        ] {
            let mut out = Encoder::create(&path, None, compress, threads, long).unwrap();
            out.write_all(&data).unwrap();
            let written = out.finish().unwrap();
            assert_eq!(written, hash_file(&path).unwrap());
            let mut back = Vec::new();
            let file = File::open(&path).unwrap();
            decode(file, &Keys::default())
                .unwrap()
                .read_to_end(&mut back)
                .unwrap();
            assert!(back == data, "{compress}");
        }
    }
}
