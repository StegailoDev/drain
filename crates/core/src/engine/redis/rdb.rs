//! Reads a snapshot, only as far as to know where each value ends: a server takes
//! values as they are in there.

use super::load::Loader;
use crate::error::{Result, bail, err};
use std::collections::HashMap;
use std::io::BufRead;

struct Reader<'a> {
    input: &'a mut dyn BufRead,
    /// What has been read since the value began.
    taken: Vec<u8>,
}

/// A length, or a string that is written in a special way.
enum Length {
    Plain(u64),
    Special(u8),
}

impl Reader<'_> {
    /// The next bytes, which stay in `taken`.
    fn take(&mut self, len: u64) -> Result<&[u8]> {
        let start = self.taken.len();
        let mut input = std::io::Read::take(&mut *self.input, len);
        let read = std::io::Read::read_to_end(&mut input, &mut self.taken);
        if read.map_err(crate::codec::broken)? as u64 != len {
            bail!(Corrupt, "the snapshot ends too early");
        }
        Ok(&self.taken[start..])
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let bytes = self.take(N as u64)?;
        bytes
            .try_into()
            .map_err(|_| err!(Corrupt, "the snapshot is damaged"))
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    fn length(&mut self) -> Result<Length> {
        let first = self.byte()?;
        let low = u64::from(first & 0x3f);
        Ok(match (first >> 6, first) {
            (0, _) => Length::Plain(low),
            (1, _) => Length::Plain(low << 8 | u64::from(self.byte()?)),
            (_, 0x80) => Length::Plain(u32::from_be_bytes(self.array()?).into()),
            (_, 0x81) => Length::Plain(u64::from_be_bytes(self.array()?)),
            (3, _) => Length::Special(first & 0x3f),
            _ => bail!(Corrupt, "the snapshot is damaged"),
        })
    }

    fn number(&mut self) -> Result<u64> {
        match self.length()? {
            Length::Plain(n) => Ok(n),
            Length::Special(_) => bail!(Corrupt, "the snapshot is damaged"),
        }
    }

    fn numbers(&mut self, count: usize) -> Result<()> {
        (0..count).try_for_each(|_| self.number().map(drop))
    }

    /// Passes over strings.
    fn strings(&mut self, count: u64) -> Result<()> {
        for _ in 0..count {
            let len = match self.length()? {
                Length::Plain(len) => len,
                Length::Special(n @ 0..=2) => 1 << n,
                Length::Special(3) => {
                    let packed = self.number()?;
                    self.number()?;
                    packed
                }
                Length::Special(_) => bail!(Corrupt, "the snapshot is damaged"),
            };
            self.take(len)?;
        }
        Ok(())
    }

    /// The contents of a string.
    fn string(&mut self) -> Result<Vec<u8>> {
        Ok(match self.length()? {
            Length::Plain(len) => self.take(len)?.to_vec(),
            Length::Special(0) => i8::from_le_bytes(self.array()?).to_string().into(),
            Length::Special(1) => i16::from_le_bytes(self.array()?).to_string().into(),
            Length::Special(2) => i32::from_le_bytes(self.array()?).to_string().into(),
            Length::Special(3) => {
                let (packed, len) = (self.number()?, self.number()?);
                unpack(self.take(packed)?, len)
                    .ok_or_else(|| err!(Corrupt, "the snapshot is damaged"))?
            }
            Length::Special(_) => bail!(Corrupt, "the snapshot is damaged"),
        })
    }

    /// Passes over a value.
    fn value(&mut self, kind: u8, valkey: bool) -> Result<()> {
        match kind {
            0 | 9..=13 | 16 | 17 | 20 => self.strings(1)?,
            // Lists and sets, and lists of packed lists.
            1 | 2 | 14 => {
                let n = self.number()?;
                self.strings(n)?;
            }
            // Sorted sets, with numbers as text.
            3 => {
                for _ in 0..self.number()? {
                    self.strings(1)?;
                    match self.byte()? {
                        253.. => {}
                        len => drop(self.take(len.into())?),
                    }
                }
            }
            4 => {
                let n = self.number()?;
                self.strings(n.saturating_mul(2))?;
            }
            5 => {
                for _ in 0..self.number()? {
                    self.strings(1)?;
                    self.take(8)?;
                }
            }
            7 => {
                self.number()?;
                self.module()?;
            }
            18 => {
                for _ in 0..self.number()? {
                    self.number()?;
                    self.strings(1)?;
                }
            }
            15 | 19 | 21 | 26 | 27 => self.stream(kind)?,
            // Hashes whose fields expire.
            22 if valkey => {
                for _ in 0..self.number()? {
                    self.strings(2)?;
                    self.take(8)?;
                }
            }
            24 => {
                self.take(8)?;
                for _ in 0..self.number()? {
                    self.number()?;
                    self.strings(2)?;
                }
            }
            // And sets.
            25 | 34 => {
                self.take(8)?;
                self.strings(1)?;
            }
            35 => {
                self.take(8)?;
                for _ in 0..self.number()? {
                    self.number()?;
                    self.strings(1)?;
                }
            }
            28 => self.sparse()?,
            // Bitmaps.
            33 => {
                self.number()?;
                self.strings(1)?;
            }
            _ => {
                let e = err!(
                    Incompatible,
                    "drain does not know values of type {kind} in snapshots"
                );
                return Err(
                    e.with_hint("make a backup with --format resp, which works with any type")
                );
            }
        }
        Ok(())
    }

    /// Arrays, with a number before each element.
    fn sparse(&mut self) -> Result<()> {
        let count = self.number()?;
        if self.number()? == 1 {
            self.number()?;
        }
        for _ in 0..count {
            self.number()?;
            match self.number()? {
                0 | 3 => self.strings(1)?,
                1 | 2 => drop(self.take(8)?),
                _ => bail!(Corrupt, "the snapshot is damaged"),
            }
        }
        Ok(())
    }

    /// Hashes that only have the number of a list of names. A server wants the names
    /// in the value itself.
    fn templated(&mut self, kind: u8, templates: &Templates) -> Result<()> {
        let blob = if kind == 30 {
            self.string()?
        } else {
            Vec::new()
        };
        let id = match kind {
            30 => packed_number(&blob),
            _ => Some(self.number()?),
        };
        let (count, names) = id
            .and_then(|id| templates.get(&id))
            .ok_or_else(|| err!(Corrupt, "the snapshot is damaged"))?;
        let mut value = vec![kind - 1, 1];
        value.extend_from_slice(names);
        if kind == 30 {
            value.extend_from_slice(&self.taken[1..]);
        } else {
            let start = self.taken.len();
            self.strings(*count)?;
            value.extend_from_slice(&self.taken[start..]);
        }
        self.taken = value;
        Ok(())
    }

    fn stream(&mut self, kind: u8) -> Result<()> {
        let nodes = self.number()?;
        self.strings(nodes.saturating_mul(2))?;
        self.numbers(if kind >= 19 { 8 } else { 3 })?;
        for _ in 0..self.number()? {
            self.strings(1)?;
            self.numbers(if kind >= 19 { 3 } else { 2 })?;
            for _ in 0..self.number()? {
                self.take(16 + 8)?;
                self.number()?;
            }
            for _ in 0..self.number()? {
                self.strings(1)?;
                self.take(if kind >= 21 { 16 } else { 8 })?;
                for _ in 0..self.number()? {
                    self.take(16)?;
                }
            }
            if kind >= 27 {
                for _ in 0..self.number()? {
                    self.take(16)?;
                }
            }
        }
        if kind >= 26 {
            // What producers have sent, so that nothing comes twice.
            self.numbers(2)?;
            for _ in 0..self.number()? {
                self.strings(1)?;
                for _ in 0..self.number()? {
                    self.strings(1)?;
                    self.numbers(2)?;
                }
            }
            self.numbers(2)?;
        }
        Ok(())
    }

    /// What a module writes says itself how long it is.
    fn module(&mut self) -> Result<()> {
        loop {
            match self.number()? {
                0 => return Ok(()),
                1 | 2 => drop(self.number()?),
                3 => drop(self.take(4)?),
                4 => drop(self.take(8)?),
                5 => self.strings(1)?,
                _ => bail!(Corrupt, "the snapshot is damaged"),
            }
        }
    }
}

/// Names of fields that many hashes share: how many, and as they are written.
type Templates = HashMap<u64, (u64, Vec<u8>)>;

/// The first entry of a packed list, which is a number.
fn packed_number(list: &[u8]) -> Option<u64> {
    let (first, rest) = list.get(6..)?.split_first()?;
    let number = |len| {
        let bytes = rest.get(..len)?.iter().rev();
        Some(bytes.fold(0, |n, b| n << 8 | u64::from(*b)))
    };
    match first {
        ..=0x7f => Some(u64::from(*first)),
        0xc0..=0xcf => Some(u64::from(first & 0x0f) << 8 | number(1)?),
        0xf1..=0xf3 => number(usize::from(first - 0xef)),
        0xf4 => number(8),
        _ => None,
    }
}

/// Hands every key to `loader`.
pub fn read(input: &mut dyn BufRead, loader: &mut Loader) -> Result<()> {
    let mut r = Reader {
        input,
        taken: Vec::new(),
    };
    // REDIS0011, VALKEY080
    let head = r.array::<9>()?;
    let valkey = head.starts_with(b"VALKEY");
    let digits = head.iter().filter(|b| b.is_ascii_digit());
    let version = digits.fold(0, |n: u16, b| n * 10 + u16::from(b - b'0'));
    if !valkey && !head.starts_with(b"REDIS") {
        bail!(Corrupt, "this is no snapshot of Redis or Valkey");
    }
    // The end of what DUMP returns: the version and a checksum.
    let seal = |taken: &mut Vec<u8>| {
        taken.extend(version.to_le_bytes());
        taken.extend(checksum(taken).to_le_bytes());
    };
    let mut expires = 0;
    let mut templates = Templates::new();
    loop {
        r.taken.clear();
        match r.byte()? {
            255 => return Ok(()),
            254 => {
                let db = r.number()?;
                let db = u32::try_from(db).map_err(|_| err!(Corrupt, "the snapshot is damaged"))?;
                loader.select(db)?;
            }
            253 => expires = i64::from(u32::from_le_bytes(r.array()?)) * 1000,
            252 => expires = i64::from_le_bytes(r.array()?),
            251 => r.numbers(2)?,
            // How a cluster is divided.
            244 => r.numbers(3)?,
            250 => r.strings(2)?,
            // How often it is used, and for how long it has not been.
            249 => drop(r.byte()?),
            248 => drop(r.number()?),
            // What a module writes about no key.
            247 => {
                r.numbers(3)?;
                r.module()?;
            }
            242 if !valkey => {
                let id = r.number()?;
                r.taken.clear();
                let count = r.number()?;
                r.strings(count)?;
                templates.insert(id, (count, std::mem::take(&mut r.taken)));
            }
            // Keys that are never thrown out.
            241 if !valkey => {}
            245 => {
                r.strings(1)?;
                seal(&mut r.taken);
                loader.functions(&r.taken)?;
            }
            kind @ ..=127 => {
                let key = r.string()?;
                r.taken.clear();
                r.taken.push(kind);
                match kind {
                    30 | 32 if !valkey => r.templated(kind, &templates)?,
                    _ => r.value(kind, valkey)?,
                }
                seal(&mut r.taken);
                loader.key(&key, expires, &r.taken)?;
                expires = 0;
            }
            other => bail!(
                Incompatible,
                "drain does not know the part {other} of snapshots"
            ),
        }
    }
}

/// LZF, with which longer strings are packed.
fn unpack(packed: &[u8], len: u64) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut next = || {
        i += 1;
        packed.get(i - 1).copied().map(usize::from)
    };
    while let Some(control) = next() {
        if control < 32 {
            for _ in 0..=control {
                out.push(next()? as u8);
            }
            continue;
        }
        let mut count = control >> 5;
        if count == 7 {
            count += next()?;
        }
        let back = ((control & 31) << 8 | next()?) + 1;
        let start = out.len().checked_sub(back)?;
        for at in start..start + count + 2 {
            out.push(out[at]);
        }
    }
    (out.len() as u64 == len).then_some(out)
}

/// CRC-64 of Jones, from the lowest bit on.
fn checksum(data: &[u8]) -> u64 {
    const TABLE: [u64; 256] = {
        let mut table = [0; 256];
        let mut n = 0;
        while n < 256 {
            let mut crc = n as u64;
            let mut bit = 0;
            while bit < 8 {
                crc = if crc & 1 == 1 {
                    crc >> 1 ^ 0x95ac_9329_ac4b_c9b5
                } else {
                    crc >> 1
                };
                bit += 1;
            }
            table[n] = crc;
            n += 1;
        }
        table
    };
    let step = |crc: u64, b: &u8| TABLE[usize::from(crc as u8 ^ b)] ^ crc >> 8;
    data.iter().fold(0, step)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_values() {
        // From the sources of Redis.
        assert_eq!(checksum(b"123456789"), 0xe9c6_d914_c4b8_d9ca);
        // "a" 25 times.
        let packed = [0, b'a', 0xe0, 15, 0];
        assert_eq!(unpack(&packed, 25).unwrap(), [b'a'; 25]);
        assert_eq!(unpack(&packed, 24), None);
        assert_eq!(unpack(&[0x20, 5], 3), None);
    }
}
