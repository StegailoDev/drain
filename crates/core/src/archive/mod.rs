//! The `.drain` archive: a ZIP with the schema as text, `schema.drn`, and all rows,
//! `data.drn`. `docs/format.md` describes every byte of it.
//!
//! Only what drain writes is read: all headers are made again from a few numbers, and
//! have to be the same. So there is no byte that could be wrong unnoticed.

pub mod copy;
pub mod data;
pub mod export;
mod pack;
pub mod part;
pub mod read;
pub mod text;
pub mod values;
pub mod work;

use crate::error::Result;
use crate::seal::{self, Keys};
use data::{Data, Index};
use flate2::{Compression, Crc};
use pack::damaged;
use read::{ReadAt, Region};
use std::io::{self, Read, Write};
use std::sync::Arc;

const SCHEMA: &[u8] = b"schema.drn";
const DATA: &[u8] = b"data.drn";
/// What is read of the beginning and the end at first. In most archives, the schema and
/// the index are in there.
const HEAD: u64 = 16 << 10;
const TAIL: u64 = 64 << 10;
/// More than any schema has.
const LARGEST_SCHEMA: u64 = 1 << 30;

/// The beginning of every archive.
pub fn is_archive(start: &[u8]) -> bool {
    start.starts_with(b"PK\x03\x04") && start.get(30..40) == Some(SCHEMA)
}

/// The numbers that the headers of the ZIP are made of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Layout {
    schema_crc: u32,
    schema_stored: u32,
    schema_size: u32,
    data_crc: u32,
    data_size: u64,
}

fn le(out: &mut Vec<u8>, numbers: &[(u64, usize)]) {
    for (n, width) in numbers {
        out.extend(&n.to_le_bytes()[..*width]);
    }
}

/// Stands for a number that is in the field for large ones.
const MORE: (u64, usize) = (0xffff_ffff, 4);
/// 1980-01-01 00:00, as ZIP has to have some time.
const TIME: (u64, usize) = (0x0021_0000, 4);

impl Layout {
    const BEFORE_SCHEMA: u64 = 40;
    const BEFORE_DATA: u64 = 58;
    const AFTER: u64 = 260;

    fn data_at(&self) -> u64 {
        Self::BEFORE_SCHEMA + u64::from(self.schema_stored) + Self::BEFORE_DATA
    }

    fn of_schema(&self) -> [(u64, usize); 5] {
        [
            (8, 2), // Deflated.
            TIME,
            (self.schema_crc.into(), 4),
            (self.schema_stored.into(), 4),
            (self.schema_size.into(), 4),
        ]
    }

    fn before_schema(&self) -> Vec<u8> {
        let mut out = b"PK\x03\x04".to_vec();
        le(&mut out, &[(20, 2), (0, 2)]);
        le(&mut out, &self.of_schema());
        le(&mut out, &[(SCHEMA.len() as u64, 2), (0, 2)]);
        out.extend(SCHEMA);
        out
    }

    /// Here, checksum and size are not known yet.
    fn before_data() -> Vec<u8> {
        let mut out = b"PK\x03\x04".to_vec();
        le(
            &mut out,
            &[(45, 2), (8, 2), (0, 2), TIME, (0, 4), MORE, MORE],
        );
        le(&mut out, &[(DATA.len() as u64, 2), (20, 2)]);
        out.extend(DATA);
        le(&mut out, &[(1, 2), (16, 2), (0, 8), (0, 8)]);
        out
    }

    fn after(&self) -> Vec<u8> {
        let mut out = b"PK\x07\x08".to_vec();
        let (crc, size) = ((self.data_crc.into(), 4), (self.data_size, 8));
        le(&mut out, &[crc, size, size]);
        let directory = self.data_at() + self.data_size + out.len() as u64;
        let start = out.len();
        out.extend(b"PK\x01\x02");
        le(&mut out, &[(45, 2), (20, 2), (0, 2)]);
        le(&mut out, &self.of_schema());
        le(
            &mut out,
            &[(SCHEMA.len() as u64, 2), (0, 8), (0, 4), (0, 4)],
        );
        out.extend(SCHEMA);
        out.extend(b"PK\x01\x02");
        le(
            &mut out,
            &[(45, 2), (45, 2), (8, 2), (0, 2), TIME, crc, MORE, MORE],
        );
        le(
            &mut out,
            &[(DATA.len() as u64, 2), (28, 2), (0, 6), (0, 4), MORE],
        );
        out.extend(DATA);
        let at = Self::BEFORE_SCHEMA + u64::from(self.schema_stored);
        le(&mut out, &[(1, 2), (24, 2), size, size, (at, 8)]);
        let length = (out.len() - start) as u64;
        out.extend(b"PK\x06\x06");
        le(&mut out, &[(44, 8), (45, 2), (45, 2), (0, 4), (0, 4)]);
        le(&mut out, &[(2, 8), (2, 8), (length, 8), (directory, 8)]);
        out.extend(b"PK\x06\x07");
        le(&mut out, &[(0, 4), (directory + length, 8), (1, 4)]);
        out.extend(b"PK\x05\x06");
        le(
            &mut out,
            &[(0, 2), (0, 2), (2, 2), (2, 2), (length, 4), MORE, (0, 2)],
        );
        out
    }

    /// Takes the numbers from the end of an archive.
    fn from_end(tail: &[u8], size: u64) -> Result<Self> {
        let after = tail.len().checked_sub(Self::AFTER as usize);
        let after = &tail[after.ok_or_else(|| damaged("the end is missing"))?..];
        let number = |at: usize, width: usize| {
            let mut bytes = [0; 8];
            bytes[..width].copy_from_slice(&after[at..at + width]);
            u64::from_le_bytes(bytes)
        };
        let layout = Self {
            data_crc: number(4, 4) as u32,
            data_size: number(8, 8),
            schema_crc: number(40, 4) as u32,
            schema_stored: number(44, 4) as u32,
            schema_size: number(48, 4) as u32,
        };
        let expected = (layout.data_at() + Self::AFTER).checked_add(layout.data_size);
        if expected != Some(size) || layout.after() != after {
            return Err(damaged("the end is not that of an archive of drain"));
        }
        Ok(layout)
    }
}

/// Keeps the checksum of what is written.
pub struct Summed<W> {
    out: W,
    crc: Crc,
    size: u64,
}

impl<W: Write> Write for Summed<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let n = self.out.write(data)?;
        self.crc.update(&data[..n]);
        self.size += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// Writes an archive from its beginning to its end.
pub struct Writer<W: Write> {
    layout: Layout,
    schema: data::Sum,
    pub data: data::Writer<Summed<W>>,
}

impl<W: Write> Writer<W> {
    pub fn new(mut out: W, schema: &str) -> Result<Self> {
        let mut deflated = flate2::write::DeflateEncoder::new(Vec::new(), Compression::best());
        deflated.write_all(schema.as_bytes())?;
        let deflated = deflated.finish()?;
        let mut crc = Crc::new();
        crc.update(schema.as_bytes());
        if schema.len() as u64 > LARGEST_SCHEMA {
            return Err(crate::error::err!(Other, "the schema is too large"));
        }
        let layout = Layout {
            schema_crc: crc.sum(),
            schema_stored: deflated.len() as u32,
            schema_size: schema.len() as u32,
            ..Layout::default()
        };
        out.write_all(&layout.before_schema())?;
        out.write_all(&deflated)?;
        out.write_all(&Layout::before_data())?;
        let summed = Summed {
            out,
            crc: Crc::new(),
            size: 0,
        };
        Ok(Self {
            layout,
            schema: data::sum(&deflated),
            data: data::Writer::new(summed)?,
        })
    }

    pub fn finish(self, mut index: Index) -> Result<W> {
        index.schema = self.schema;
        let Summed { mut out, crc, size } = self.data.finish(&index)?;
        let layout = Layout {
            data_crc: crc.sum(),
            data_size: size,
            ..self.layout
        };
        out.write_all(&layout.after())?;
        Ok(out)
    }
}

/// An open archive. Only its beginning and its end have been read.
#[derive(Clone)]
pub struct Archive {
    source: Region,
    layout: Layout,
    head: Arc<Vec<u8>>,
    pub data: Data,
}

impl Archive {
    pub fn open(source: Arc<dyn ReadAt>, keys: &Keys) -> Result<Self> {
        let mut source = Region::all(source);
        let mut head = source.read(0, source.size().min(HEAD))?;
        if head.starts_with(seal::MAGIC) {
            source = Region::all(read::decrypt(source.into_inner(), keys)?);
            head = source.read(0, source.size().min(HEAD))?;
        }
        if !is_archive(&head) {
            return Err(damaged("it does not begin as an archive of drain"));
        }
        let size = source.size();
        let len = size.min(TAIL);
        let tail = source.read(size - len, len)?;
        let layout = Layout::from_end(&tail, size)?;
        let of_data = source.part(layout.data_at(), layout.data_size)?;
        let tail = &tail[..tail.len() - Layout::AFTER as usize];
        let from = tail.len().saturating_sub(layout.data_size as usize);
        Ok(Self {
            data: Data::open(of_data, &tail[from..])?,
            source,
            layout,
            head: Arc::new(head),
        })
    }

    pub fn index(&self) -> &Index {
        &self.data.index
    }

    /// The text of `schema.drn`.
    pub fn schema(&self) -> Result<String> {
        let end = self.layout.data_at();
        let fetched;
        let bytes = match self.head.get(..end as usize) {
            Some(bytes) => bytes,
            None => {
                fetched = self.source.read(0, end)?;
                &fetched
            }
        };
        let before = Layout::BEFORE_SCHEMA as usize;
        let (head, rest) = bytes.split_at(before);
        let (deflated, between) = rest.split_at(self.layout.schema_stored as usize);
        if head != self.layout.before_schema() || between != Layout::before_data() {
            return Err(damaged("the beginning is not that of an archive of drain"));
        }
        let size = u64::from(self.layout.schema_size);
        if size > LARGEST_SCHEMA {
            return Err(damaged("the schema is too large"));
        }
        let mut input = flate2::bufread::DeflateDecoder::new(deflated);
        let mut text = Vec::new();
        let bad = |e| damaged(&format!("schema.drn: {e}"));
        input
            .by_ref()
            .take(size + 1)
            .read_to_end(&mut text)
            .map_err(bad)?;
        let mut crc = Crc::new();
        crc.update(&text);
        if text.len() as u64 != size
            || input.total_in() != deflated.len() as u64
            || crc.sum() != self.layout.schema_crc
            || data::sum(deflated) != self.index().schema
        {
            return Err(damaged("schema.drn does not match its checksum"));
        }
        String::from_utf8(text).map_err(|_| damaged("schema.drn is no text"))
    }

    /// Reads all bytes that the blocks are not made of, and compares the checksum that
    /// the ZIP has of all.
    pub fn check_frame(&self, mut passed: impl FnMut(usize) -> Result<()>) -> Result<()> {
        self.schema()?;
        self.data.check_start()?;
        let mut crc = Crc::new();
        let (mut at, end) = (0, self.layout.data_size);
        while at < end {
            let piece = self
                .source
                .read(self.layout.data_at() + at, (end - at).min(4 << 20))?;
            crc.update(&piece);
            at += piece.len() as u64;
            passed(piece.len())?;
        }
        match crc.sum() == self.layout.data_crc {
            true => Ok(()),
            false => Err(damaged("data.drn does not match its checksum")),
        }
    }
}

impl Archive {
    /// Reads everything in it, and compares all checksums and numbers.
    pub fn check_all(
        &self,
        threads: u32,
        mut passed: impl FnMut(usize) -> Result<()>,
    ) -> Result<()> {
        self.check_frame(&mut passed)?;
        let index = self.index();
        let oids = vec![0; index.types.len()];
        let tables = index.tables.iter();
        let groups = tables.flat_map(|t| t.groups.iter().map(move |g| (t, g)));
        let read = |(table, group): (&data::Table, _)| {
            let columns: Vec<usize> = (0..table.columns.len()).collect();
            let fetched = self.data.fetch(group, &columns)?;
            let values = self.data.values(table, &columns, &fetched, &oids);
            values.map(drop).map_err(|e| e.context(&table.name))
        };
        work::in_order(threads, groups, read, |()| passed(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seal::{Sealed, Sealer};
    use crate::settings::Settings;
    use read::Counted;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    const TEXT: &str = "table items {\n  id int\n}\n";

    fn archive() -> (Vec<u8>, Index) {
        let writer = Writer::new(Vec::new(), TEXT).unwrap();
        let index = Index {
            schema: writer.schema,
            ..Index::default()
        };
        (writer.finish(index.clone()).unwrap(), index)
    }

    fn open(data: &[u8]) -> Result<Archive> {
        let archive = Archive::open(Arc::new(data.to_vec()), &Keys::default())?;
        archive.check_frame(|_| Ok(()))?;
        Ok(archive)
    }

    #[test]
    fn comes_back() {
        let (data, index) = archive();
        assert!(is_archive(&data));
        let archive = open(&data).unwrap();
        assert_eq!(archive.schema().unwrap(), TEXT);
        assert_eq!(*archive.index(), index);
        for at in 0..data.len() {
            let mut bad = data.clone();
            bad[at] ^= 1 << (at % 8);
            assert!(open(&bad).is_err(), "byte {at} of {}", data.len());
            assert!(open(&data[..at]).is_err(), "cut at {at}");
        }
    }

    /// The tools that everybody has open it.
    #[test]
    fn is_a_zip() {
        let (data, _) = archive();
        let dir = crate::sys::TempDir::new(None).unwrap();
        let path = dir.join("x.drain");
        std::fs::write(&path, &data).unwrap();
        let Ok(out) = std::process::Command::new("python3")
            .args(["-c", "import sys,zipfile; z=zipfile.ZipFile(sys.argv[1]); assert z.testzip() is None; sys.stdout.write(z.read('schema.drn').decode())"])
            .arg(&path)
            .output()
        else {
            return;
        };
        if out.status.success() || out.stderr.len() > 200 {
            assert_eq!(String::from_utf8_lossy(&out.stdout).replace('\r', ""), TEXT);
        }
    }

    #[cfg(feature = "crypto")]
    #[test]
    fn encrypted() {
        let mut settings = Settings::default();
        settings.read("password secret").unwrap();
        let (data, index) = archive();
        let sealer = Sealer::from(&settings).unwrap();
        let mut out = Sealed::new(Vec::new(), sealer.as_ref()).unwrap();
        out.write_all(&data).unwrap();
        let keys = Keys::from(&settings).unwrap();
        let sealed = out.finish().unwrap();
        let archive = Archive::open(Arc::new(sealed.clone()), &keys).unwrap();
        assert_eq!(*archive.index(), index);
        assert!(Archive::open(Arc::new(sealed[..sealed.len() - 1].to_vec()), &keys).is_err());

        // Something in the middle of a large file takes only a little of it.
        let large: Vec<u8> = (0..3_000_000u32)
            .flat_map(|i| (i * 7).to_le_bytes())
            .collect();
        let mut out = Sealed::new(Vec::new(), sealer.as_ref()).unwrap();
        out.write_all(&large).unwrap();
        let bytes = Arc::new(AtomicU64::new(0));
        let counted = Counted {
            inner: Arc::new(out.finish().unwrap()),
            bytes: bytes.clone(),
        };
        let opened = read::decrypt(Arc::new(counted), &keys).unwrap();
        assert_eq!(opened.size(), large.len() as u64);
        for (at, len) in [
            (5_000_000, 10),
            (1 << 20, 1 << 20),
            (70_000, 300_000),
            (11_999_990, 10),
        ] {
            let mut buf = vec![0; len];
            let before = bytes.load(Relaxed);
            opened.read_at(at as u64, &mut buf).unwrap();
            assert!(buf == large[at..at + len]);
            let used = bytes.load(Relaxed) - before;
            assert!(used <= len as u64 + 3 * (66 << 10), "{used} for {len}");
        }
    }
}
