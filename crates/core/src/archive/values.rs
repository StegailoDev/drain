//! Columns: values in PostgreSQL's binary form are taken apart by their type, so that
//! what is alike lies together, and put together again bit by bit.

use super::pack::{self, Input, damaged};
use crate::error::{Result, err};

/// How the values of a type are stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Bool,
    /// Whole numbers of 1, 2, 4 or 8 bytes, also dates and times.
    Int(u8),
    /// 4 or 8 bytes.
    Float(u8),
    /// Always so many bytes.
    Fixed(u8),
    Bytes,
    Numeric,
    Interval,
    TimeTz,
    Enum,
    /// PostgreSQL's text form of a value, for types whose binary form means nothing
    /// elsewhere, or is not known.
    Text,
    /// The numbers of other types, which come before this one.
    Array(u32),
    Domain(u32),
    Range(u32),
    /// The range it has several of.
    Multirange(u32),
    Composite(Vec<(String, u32)>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Type {
    /// In the database that the archive is of.
    pub oid: u32,
    pub schema: String,
    pub name: String,
    pub kind: Kind,
}

/// How deep types may be inside of each other.
pub const DEEPEST: usize = 64;

/// The types of PostgreSQL itself whose binary form is the same everywhere.
pub fn builtin(name: &str) -> Option<Kind> {
    Some(match name {
        "bool" => Kind::Bool,
        "char" => Kind::Int(1),
        "int2" => Kind::Int(2),
        "int4" | "oid" | "xid" | "cid" | "date" => Kind::Int(4),
        "int8" | "xid8" | "money" | "pg_lsn" | "time" | "timestamp" | "timestamptz" => Kind::Int(8),
        "float4" => Kind::Float(4),
        "float8" => Kind::Float(8),
        "numeric" => Kind::Numeric,
        "interval" => Kind::Interval,
        "timetz" => Kind::TimeTz,
        "uuid" | "point" => Kind::Fixed(16),
        "macaddr" | "tid" => Kind::Fixed(6),
        "macaddr8" => Kind::Fixed(8),
        "line" | "circle" => Kind::Fixed(24),
        "lseg" | "box" => Kind::Fixed(32),
        "text" | "varchar" | "bpchar" | "name" | "json" | "jsonb" | "jsonpath" | "bytea"
        | "refcursor" | "inet" | "cidr" | "bit" | "varbit" | "path" | "polygon" | "tsvector"
        | "tsquery" | "txid_snapshot" | "pg_snapshot" => Kind::Bytes,
        _ => return None,
    })
}

/// A value and its length before it, as in PostgreSQL's binary `COPY`: -1 for none.
pub fn field(out: &mut Vec<u8>, value: Option<&[u8]>) {
    match value {
        Some(value) => {
            out.extend((value.len() as i32).to_be_bytes());
            out.extend_from_slice(value);
        }
        None => out.extend((-1i32).to_be_bytes()),
    }
}

/// Reads what PostgreSQL has sent. `None` if it is not in the form that is expected.
struct Sent<'a>(&'a [u8]);

impl<'a> Sent<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }

    fn int(&mut self) -> Option<i32> {
        Some(i32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }

    fn field(&mut self) -> Option<Option<&'a [u8]>> {
        match self.int()? {
            -1 => Some(None),
            n => Some(Some(self.take(usize::try_from(n).ok()?)?)),
        }
    }

    fn end(&self) -> Option<()> {
        self.0.is_empty().then_some(())
    }
}

/// Takes fields apart, which [`field`] has written.
pub fn fields(data: &[u8], count: usize) -> Option<Vec<Option<&[u8]>>> {
    let mut sent = Sent(data);
    let all = (0..count)
        .map(|_| sent.field())
        .collect::<Option<Vec<_>>>()?;
    sent.end()?;
    Some(all)
}

fn int_of(bytes: &[u8]) -> Option<i64> {
    Some(match bytes.len() {
        1 => i64::from(bytes[0] as i8),
        2 => i64::from(i16::from_be_bytes(bytes.try_into().ok()?)),
        4 => i64::from(i32::from_be_bytes(bytes.try_into().ok()?)),
        8 => i64::from_be_bytes(bytes.try_into().ok()?),
        _ => return None,
    })
}

fn all<T>(values: &[&[u8]], read: impl FnMut(&&[u8]) -> Option<T>) -> Option<Vec<T>> {
    values.iter().map(read).collect()
}

const ALL: u8 = 0;
const NONE: u8 = 1;
const SOME: u8 = 2;

/// What is in the binary form of a range besides its bounds.
const NO_LOWER: u8 = 0x01 | 0x08 | 0x20;
const NO_UPPER: u8 = 0x01 | 0x10 | 0x40;

/// Writes the values of a column.
pub fn write(out: &mut Vec<u8>, types: &[Type], ty: u32, values: &[Option<&[u8]>]) -> Result<()> {
    if values.is_empty() {
        return Ok(());
    }
    let there: Vec<&[u8]> = values.iter().filter_map(|v| *v).collect();
    if there.is_empty() {
        out.push(NONE);
        return Ok(());
    }
    if there.len() == values.len() {
        out.push(ALL);
    } else {
        out.push(SOME);
        pack::bits(out, values.iter().map(Option::is_none));
    }
    write_there(out, types, ty, &there)
}

fn write_there(out: &mut Vec<u8>, types: &[Type], ty: u32, v: &[&[u8]]) -> Result<()> {
    let this = &types[ty as usize];
    let odd = || {
        err!(
            Other,
            "PostgreSQL has sent a value of the type {}.{} that drain cannot read",
            this.schema,
            this.name
        )
    };
    let has = |n: u8| v.iter().all(|x| x.len() == usize::from(n));
    match &this.kind {
        Kind::Domain(of) => write_there(out, types, *of, v)?,
        Kind::Bool => {
            let values = all(v, |x| match x {
                [b @ (0 | 1)] => Some(*b == 1),
                _ => None,
            });
            pack::bits(out, values.ok_or_else(odd)?.into_iter());
        }
        Kind::Int(width) if has(*width) => pack::ints(out, &all(v, |x| int_of(x)).ok_or_else(odd)?),
        Kind::Float(width) if has(*width) => pack::fixed(out, (*width).into(), &v.concat(), true),
        Kind::Fixed(width) if has(*width) => pack::fixed(out, (*width).into(), &v.concat(), false),
        Kind::Bytes | Kind::Text | Kind::Enum => pack::strings(out, v),
        Kind::Interval if has(16) => {
            for part in [12..16, 8..12, 0..8] {
                pack::ints(out, &all(v, |x| int_of(&x[part.clone()])).ok_or_else(odd)?);
            }
        }
        Kind::TimeTz if has(12) => {
            for part in [0..8, 8..12] {
                pack::ints(out, &all(v, |x| int_of(&x[part.clone()])).ok_or_else(odd)?);
            }
        }
        Kind::Numeric => {
            // Exact numbers of up to 18 digits, or else as they are.
            match all(v, |x| decimal::read(x)) {
                Some(numbers) => {
                    out.push(1);
                    pack::ints(out, &numbers.iter().map(|n| n.1.into()).collect::<Vec<_>>());
                    pack::ints(out, &numbers.iter().map(|n| n.0).collect::<Vec<_>>());
                }
                None => {
                    out.push(0);
                    pack::strings(out, v);
                }
            }
        }
        Kind::Array(of) => {
            let oid = types[*of as usize].oid as i32;
            let (mut depths, mut flags) = (Vec::new(), Vec::new());
            let (mut sizes, mut starts) = (Vec::new(), Vec::new());
            let mut inside = Vec::new();
            for x in v {
                let mut read = || {
                    let mut sent = Sent(x);
                    let depth = sent.int()?;
                    depths.push(i64::from(depth));
                    flags.push(i64::from(sent.int()?));
                    if sent.int()? != oid || !(0..=6).contains(&depth) {
                        return None;
                    }
                    let mut count = usize::from(depth > 0);
                    for _ in 0..depth {
                        let size = sent.int()?;
                        sizes.push(i64::from(size));
                        starts.push(i64::from(sent.int()?));
                        count = count.checked_mul(usize::try_from(size).ok()?)?;
                    }
                    for _ in 0..count {
                        inside.push(sent.field()?);
                    }
                    sent.end()
                };
                read().ok_or_else(odd)?;
            }
            for numbers in [&depths, &flags, &sizes, &starts] {
                pack::ints(out, numbers);
            }
            write(out, types, *of, &inside)?;
        }
        Kind::Composite(parts) => {
            let mut columns = vec![Vec::with_capacity(v.len()); parts.len()];
            for x in v {
                let mut read = || {
                    let mut sent = Sent(x);
                    if sent.int()? as usize != parts.len() {
                        return None;
                    }
                    for ((_, of), column) in parts.iter().zip(&mut columns) {
                        if sent.int()? != types[*of as usize].oid as i32 {
                            return None;
                        }
                        column.push(sent.field()?);
                    }
                    sent.end()
                };
                read().ok_or_else(odd)?;
            }
            for ((_, of), column) in parts.iter().zip(&columns) {
                write(out, types, *of, column)?;
            }
        }
        Kind::Range(of) => write_ranges(out, types, *of, v)?.ok_or_else(odd)?,
        Kind::Multirange(range) => {
            let Kind::Range(of) = types[*range as usize].kind else {
                return Err(odd());
            };
            let (mut counts, mut ranges) = (Vec::new(), Vec::new());
            for x in v {
                let mut read = || {
                    let mut sent = Sent(x);
                    let count = sent.int()?;
                    counts.push(i64::from(count));
                    for _ in 0..count {
                        ranges.push(sent.field()??);
                    }
                    sent.end()
                };
                read().ok_or_else(odd)?;
            }
            pack::ints(out, &counts);
            write_ranges(out, types, of, &ranges)?.ok_or_else(odd)?;
        }
        _ => return Err(odd()),
    }
    Ok(())
}

/// `None` if one is not in the form that is expected.
fn write_ranges(out: &mut Vec<u8>, types: &[Type], of: u32, v: &[&[u8]]) -> Result<Option<()>> {
    let (mut flags, mut lower, mut upper) = (Vec::new(), Vec::new(), Vec::new());
    let read = v.iter().try_for_each(|x| {
        let mut sent = Sent(x);
        let flag = sent.take(1)?[0];
        flags.push(i64::from(flag));
        if flag & NO_LOWER == 0 {
            lower.push(Some(sent.field()??));
        }
        if flag & NO_UPPER == 0 {
            upper.push(Some(sent.field()??));
        }
        sent.end()
    });
    if read.is_some() {
        pack::ints(out, &flags);
        write(out, types, of, &lower)?;
        write(out, types, of, &upper)?;
    }
    Ok(read)
}

/// Values that are there or not, one behind the other.
#[derive(Default)]
pub struct Values {
    /// -1 for none.
    sizes: Vec<i32>,
    data: Vec<u8>,
}

impl Values {
    fn push(&mut self, value: &[u8]) {
        self.sizes.push(value.len() as i32);
        self.data.extend_from_slice(value);
    }

    /// What was added to `data` since it had `start` bytes is a value.
    fn close(&mut self, start: usize) {
        self.sizes.push((self.data.len() - start) as i32);
    }

    fn of_width(width: usize, data: Vec<u8>) -> Self {
        Self {
            sizes: vec![width as i32; data.len() / width],
            data,
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = Option<&[u8]>> {
        let mut rest = &self.data[..];
        self.sizes.iter().map(move |size| {
            let (value, left) = rest.split_at(usize::try_from(*size).ok()?);
            rest = left;
            Some(value)
        })
    }

    pub fn len(&self) -> usize {
        self.sizes.len()
    }

    /// Bytes that all of it has as [`field`]s.
    pub fn size(&self) -> usize {
        self.data.len() + 4 * self.sizes.len()
    }
}

/// Reads columns back.
pub struct Reader<'a> {
    pub types: &'a [Type],
    /// The number that each type has in the database that gets the values.
    pub oids: &'a [u32],
    /// Bytes of the whole column as [`field`]s. Nothing in it can be larger, nor more.
    pub limit: usize,
}

impl Reader<'_> {
    fn check(&self, n: usize) -> Result<usize> {
        match n <= self.limit {
            true => Ok(n),
            false => Err(damaged("there is more in a block than it may have")),
        }
    }

    pub fn read(&self, input: &mut Input, ty: u32, n: usize) -> Result<Values> {
        if n == 0 {
            return Ok(Values::default());
        }
        self.check(n.saturating_mul(4))?;
        let missing = match input.byte()? {
            ALL => return self.there(input, ty, n),
            NONE => {
                return Ok(Values {
                    sizes: vec![-1; n],
                    data: Vec::new(),
                });
            }
            SOME => pack::read_bits(input, n)?,
            _ => return Err(damaged("an unknown mark for missing values")),
        };
        let there = self.there(input, ty, missing.iter().filter(|m| !**m).count())?;
        let mut sizes = there.sizes.into_iter();
        let sizes = missing
            .into_iter()
            .map(|m| if m { Some(-1) } else { sizes.next() });
        Ok(Values {
            sizes: sizes
                .collect::<Option<_>>()
                .ok_or_else(|| damaged("values are missing"))?,
            data: there.data,
        })
    }

    fn there(&self, input: &mut Input, ty: u32, n: usize) -> Result<Values> {
        let mut out = Values::default();
        let small = |x: i64| i32::try_from(x).map_err(|_| damaged("a number is too large"));
        match &self.types[ty as usize].kind {
            Kind::Domain(of) => return self.there(input, *of, n),
            Kind::Bool => {
                let data = pack::read_bits(input, n)?.into_iter().map(u8::from);
                return Ok(Values::of_width(1, data.collect()));
            }
            Kind::Int(width) => {
                let width = usize::from(*width);
                out.data.reserve(width * n);
                for x in pack::read_ints(input, n)? {
                    out.data.extend_from_slice(&x.to_be_bytes()[8 - width..]);
                }
                return Ok(Values::of_width(width, out.data));
            }
            Kind::Float(width) | Kind::Fixed(width) => {
                let width = usize::from(*width);
                self.check(width.saturating_mul(n))?;
                return Ok(Values::of_width(width, pack::read_fixed(input, width, n)?));
            }
            Kind::Bytes | Kind::Text | Kind::Enum => self.strings(&mut out, input, n)?,
            Kind::Interval => {
                let months = pack::read_ints(input, n)?;
                let days = pack::read_ints(input, n)?;
                for ((time, day), month) in pack::read_ints(input, n)?.iter().zip(days).zip(months)
                {
                    out.data.extend(time.to_be_bytes());
                    out.data.extend(small(day)?.to_be_bytes());
                    out.data.extend(small(month)?.to_be_bytes());
                }
                return Ok(Values::of_width(16, out.data));
            }
            Kind::TimeTz => {
                let times = pack::read_ints(input, n)?;
                for (time, zone) in times.iter().zip(pack::read_ints(input, n)?) {
                    out.data.extend(time.to_be_bytes());
                    out.data.extend(small(zone)?.to_be_bytes());
                }
                return Ok(Values::of_width(12, out.data));
            }
            Kind::Numeric if n == 0 => {}
            Kind::Numeric => match input.byte()? {
                0 => self.strings(&mut out, input, n)?,
                1 => {
                    let scales = pack::read_ints(input, n)?;
                    for (number, scale) in pack::read_ints(input, n)?.into_iter().zip(scales) {
                        let scale = u16::try_from(scale).ok().filter(|s| *s <= decimal::MOST);
                        let scale = scale.ok_or_else(|| damaged("too many digits"))?;
                        let start = out.data.len();
                        decimal::write(&mut out.data, number, scale);
                        out.close(start);
                    }
                }
                _ => return Err(damaged("an unknown form of numbers")),
            },
            Kind::Array(of) => {
                let depths = pack::read_ints(input, n)?;
                let flags = pack::read_ints(input, n)?;
                let mut all = 0usize;
                for depth in &depths {
                    match depth {
                        0..=6 => all += *depth as usize,
                        _ => return Err(damaged("an array is too deep")),
                    }
                }
                self.check(all)?;
                let sizes = pack::read_ints(input, all)?;
                let starts = pack::read_ints(input, all)?;
                let (mut counts, mut total) = (Vec::with_capacity(n), 0usize);
                let mut at = 0;
                for depth in &depths {
                    let of_this = &sizes[at..at + *depth as usize];
                    at += of_this.len();
                    let mut count = usize::from(!of_this.is_empty());
                    for size in of_this {
                        let size = usize::try_from(*size).map_err(|_| damaged("an odd array"))?;
                        count = self.check(count.saturating_mul(size))?;
                    }
                    total = self.check(total + count)?;
                    counts.push(count);
                }
                let inside = self.read(input, *of, total)?;
                let (mut inside, mut dims) = (inside.iter(), sizes.iter().zip(&starts));
                let oid = self.oids[*of as usize];
                for ((depth, flag), count) in depths.iter().zip(flags).zip(counts) {
                    let start = out.data.len();
                    out.data.extend((*depth as i32).to_be_bytes());
                    out.data.extend(small(flag)?.to_be_bytes());
                    out.data.extend(oid.to_be_bytes());
                    for (size, first) in dims.by_ref().take(*depth as usize) {
                        out.data.extend(small(*size)?.to_be_bytes());
                        out.data.extend(small(*first)?.to_be_bytes());
                    }
                    for value in inside.by_ref().take(count) {
                        field(&mut out.data, value);
                    }
                    out.close(start);
                }
            }
            Kind::Composite(parts) => {
                let columns = parts.iter().map(|(_, of)| self.read(input, *of, n));
                let columns = columns.collect::<Result<Vec<_>>>()?;
                let mut columns: Vec<_> = columns.iter().map(Values::iter).collect();
                for _ in 0..n {
                    let start = out.data.len();
                    out.data.extend((parts.len() as i32).to_be_bytes());
                    for ((_, of), column) in parts.iter().zip(&mut columns) {
                        out.data.extend(self.oids[*of as usize].to_be_bytes());
                        field(&mut out.data, column.next().flatten());
                    }
                    out.close(start);
                    self.check(out.data.len())?;
                }
            }
            Kind::Range(of) => return self.ranges(input, *of, n),
            Kind::Multirange(range) => {
                let Kind::Range(of) = self.types[*range as usize].kind else {
                    return Err(damaged("a type is not what it should be"));
                };
                let (mut counts, mut total) = (Vec::with_capacity(n), 0usize);
                for count in pack::read_ints(input, n)? {
                    let count = usize::try_from(count).map_err(|_| damaged("an odd range"))?;
                    total = self.check(total.saturating_add(count))?;
                    counts.push(count);
                }
                let ranges = self.ranges(input, of, total)?;
                let mut ranges = ranges.iter();
                for count in counts {
                    let start = out.data.len();
                    out.data.extend((count as i32).to_be_bytes());
                    for range in ranges.by_ref().take(count) {
                        field(&mut out.data, range);
                    }
                    out.close(start);
                }
            }
        }
        self.check(out.data.len())?;
        Ok(out)
    }

    fn strings(&self, out: &mut Values, input: &mut Input, n: usize) -> Result<()> {
        let all = pack::read_strings(input, n)?;
        let size = all
            .iter()
            .fold(0usize, |sum, x| sum.saturating_add(x.len()));
        out.data.reserve(self.check(size)?);
        all.into_iter().for_each(|x| out.push(x));
        Ok(())
    }

    fn ranges(&self, input: &mut Input, of: u32, n: usize) -> Result<Values> {
        let flags = pack::read_ints(input, n)?;
        let flags: Vec<u8> = flags
            .into_iter()
            .map(|f| u8::try_from(f).map_err(|_| damaged("an odd range")))
            .collect::<Result<_>>()?;
        let count = |without: u8| flags.iter().filter(|f| *f & without == 0).count();
        let lower = self.read(input, of, count(NO_LOWER))?;
        let upper = self.read(input, of, count(NO_UPPER))?;
        let (mut lower, mut upper) = (lower.iter(), upper.iter());
        let mut out = Values::default();
        for flag in flags {
            let start = out.data.len();
            out.data.push(flag);
            for (without, bounds) in [(NO_LOWER, &mut lower), (NO_UPPER, &mut upper)] {
                if flag & without == 0 {
                    field(&mut out.data, bounds.next().flatten());
                }
            }
            out.close(start);
        }
        self.check(out.data.len())?;
        Ok(out)
    }
}

/// `numeric` as a whole number, and how many of its digits are behind the point.
pub mod decimal {
    /// More digits behind the point than any `i64` needs, but PostgreSQL may show them.
    pub const MOST: u16 = 1000;

    /// `None` if it is too long, or not a number. It comes back exactly.
    pub fn read(data: &[u8]) -> Option<(i64, u16)> {
        let word = |i: usize| -> Option<u16> {
            let bytes = data.get(2 * i..2 * i + 2)?;
            Some(u16::from_be_bytes(bytes.try_into().ok()?))
        };
        let (count, weight) = (usize::from(word(0)?), i32::from(word(1)? as i16));
        let (sign, scale) = (word(2)?, word(3)?);
        if data.len() != 8 + 2 * count || count > 6 || sign & !0x4000 != 0 || scale > MOST {
            return None;
        }
        let mut number = 0i128;
        for i in 0..count {
            number = number * 10_000 + i128::from(word(4 + i)?);
        }
        // Digits that are missing at the end, or that are only there to fill a group.
        let more = 4 * (weight + 1 - count as i32) + i32::from(scale);
        if count > 0 {
            let power = 10i128.checked_pow(more.unsigned_abs())?;
            match more {
                0.. => number = number.checked_mul(power)?,
                _ if number % power != 0 => return None,
                _ => number /= power,
            }
        }
        if sign != 0 {
            number = -number;
        }
        let number = i64::try_from(number).ok()?;
        let mut back = Vec::with_capacity(data.len());
        write(&mut back, number, scale);
        (back == data).then_some((number, scale))
    }

    pub fn write(out: &mut Vec<u8>, number: i64, scale: u16) {
        // Groups of four digits begin at the point.
        let fill = (4 - scale % 4) % 4;
        let mut rest = u128::from(number.unsigned_abs()) * 10u128.pow(fill.into());
        let mut groups = [0u16; 8];
        let mut count = 0;
        let mut lowest = -i32::from((scale + fill) / 4);
        while rest > 0 {
            let group = (rest % 10_000) as u16;
            rest /= 10_000;
            if count == 0 && group == 0 {
                lowest += 1;
                continue;
            }
            groups[count] = group;
            count += 1;
        }
        let weight = match count {
            0 => 0,
            _ => lowest + count as i32 - 1,
        };
        let sign = if number < 0 { 0x4000u16 } else { 0 };
        for word in [count as u16, weight as i16 as u16, sign, scale] {
            out.extend(word.to_be_bytes());
        }
        for group in groups[..count].iter().rev() {
            out.extend(group.to_be_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types() -> Vec<Type> {
        let ty = |oid, name: &str, kind| Type {
            oid,
            schema: "pg_catalog".into(),
            name: name.into(),
            kind,
        };
        vec![
            ty(23, "int4", Kind::Int(4)),
            ty(25, "text", Kind::Bytes),
            ty(1007, "_int4", Kind::Array(0)),
            ty(3904, "int4range", Kind::Range(0)),
            ty(4451, "int4multirange", Kind::Multirange(3)),
            ty(
                70_000,
                "pair",
                Kind::Composite(vec![("a".into(), 0), ("b".into(), 2)]),
            ),
            ty(70_001, "_pair", Kind::Array(5)),
            ty(1700, "numeric", Kind::Numeric),
            ty(16, "bool", Kind::Bool),
        ]
    }

    /// Writes, reads, and returns the bytes between. Damage must not panic.
    fn round(ty: u32, values: &[Option<&[u8]>]) -> Vec<u8> {
        let types = types();
        let oids: Vec<u32> = types.iter().map(|t| t.oid).collect();
        let mut out = Vec::new();
        write(&mut out, &types, ty, values).unwrap();
        let limit = values.iter().map(|v| 4 + v.map_or(0, <[u8]>::len)).sum();
        let (types, oids) = (&types[..], &oids[..]);
        let reader = Reader { types, oids, limit };
        let mut input = Input(&out);
        let back = reader.read(&mut input, ty, values.len()).unwrap();
        input.end().unwrap();
        assert!(back.iter().eq(values.iter().copied()));
        assert_eq!(back.size(), limit);
        for cut in 0..out.len().min(200) {
            let mut input = Input(&out[..cut]);
            assert!(reader.read(&mut input, ty, values.len()).is_err());
            for bit in 0..8 {
                let mut bad = out.clone();
                bad[cut] ^= 1 << bit;
                let _ = reader.read(&mut Input(&bad), ty, values.len());
            }
        }
        out
    }

    fn array(oid: i32, dims: &[(i32, i32)], values: &[Option<&[u8]>]) -> Vec<u8> {
        let mut out = Vec::new();
        let missing = i32::from(values.contains(&None));
        for n in [dims.len() as i32, missing, oid] {
            out.extend(n.to_be_bytes());
        }
        for (size, first) in dims {
            out.extend(size.to_be_bytes());
            out.extend(first.to_be_bytes());
        }
        values.iter().for_each(|v| field(&mut out, *v));
        out
    }

    #[test]
    fn nested() {
        let n: Vec<[u8; 4]> = (0..9i32).map(|i| (i * i - 7).to_be_bytes()).collect();
        let n = |i: usize| Some(&n[i][..]);
        let empty = array(23, &[], &[]);
        let one = array(23, &[(3, 1)], &[n(0), None, n(2)]);
        let two = array(23, &[(2, 1), (2, -5)], &[n(1), n(2), n(3), n(4)]);
        round(
            2,
            &[Some(&empty), None, Some(&one), Some(&two), Some(&empty)],
        );

        let pair = |a: Option<&[u8]>, b: Option<&[u8]>| {
            let mut out = 2i32.to_be_bytes().to_vec();
            for (oid, x) in [(23i32, a), (1007, b)] {
                out.extend(oid.to_be_bytes());
                field(&mut out, x);
            }
            out
        };
        let (p, q) = (pair(n(5), Some(&one)), pair(None, None));
        round(5, &[Some(&p), Some(&q), None]);
        let list = array(70_000, &[(2, 1)], &[Some(&p), Some(&q)]);
        round(6, &[Some(&list), None]);

        let range = |flags: u8, bounds: &[Option<&[u8]>]| {
            let mut out = vec![flags];
            bounds.iter().for_each(|b| field(&mut out, *b));
            out
        };
        let (a, b) = (range(2, &[n(1), n(5)]), range(0x12, &[n(6)]));
        let (c, d) = (range(1, &[]), range(0x18, &[]));
        round(3, &[Some(&a), Some(&b), None, Some(&c), Some(&d)]);
        let mut several = 2i32.to_be_bytes().to_vec();
        field(&mut several, Some(&a));
        field(&mut several, Some(&b));
        round(4, &[Some(&several), Some(&0i32.to_be_bytes()), None]);
    }

    #[test]
    fn simple() {
        round(0, &[]);
        round(0, &[None, None]);
        round(1, &[Some(b""), None, Some("ä\0".as_bytes()), Some(b"")]);
        round(8, &[Some(&[1]), Some(&[0]), None]);
        assert!(write(&mut Vec::new(), &types(), 0, &[Some(b"abc")]).is_err());
    }

    #[test]
    fn decimals() {
        let of = |count: u16, weight: i16, sign: u16, scale: u16, digits: &[u16]| {
            let head = [count, weight as u16, sign, scale];
            let words = head.iter().chain(digits);
            words.flat_map(|w| w.to_be_bytes()).collect::<Vec<u8>>()
        };
        for (data, number) in [
            (of(0, 0, 0, 0, &[]), Some((0, 0))),
            (of(0, 0, 0, 5, &[]), Some((0, 5))),
            (of(1, 0, 0, 0, &[7]), Some((7, 0))),
            // 12345.67
            (of(3, 1, 0, 2, &[1, 2345, 6700]), Some((1_234_567, 2))),
            // -0.00001
            (of(1, -2, 0x4000, 5, &[1000]), Some((-1, 5))),
            // 10000000000
            (of(1, 2, 0, 0, &[100]), Some((10_000_000_000, 0))),
            // 1.50, and 1.5
            (of(2, 0, 0, 2, &[1, 5000]), Some((150, 2))),
            (of(2, 0, 0, 1, &[1, 5000]), Some((15, 1))),
            // Too long, and no numbers.
            (of(6, 5, 0, 0, &[1, 1, 1, 1, 1, 1]), None),
            (of(0, 0, 0xc000, 0, &[]), None),
            (of(0, 0, 0xd000, 32, &[]), None),
        ] {
            assert_eq!(decimal::read(&data), number, "{data:?}");
            round(7, &[Some(&data), None, Some(&data)]);
        }
        for number in [i64::MAX, i64::MIN, 1, -10, 99_999, 100_000] {
            for scale in [0, 1, 2, 3, 4, 7, 18, 30] {
                let mut data = Vec::new();
                decimal::write(&mut data, number, scale);
                assert_eq!(decimal::read(&data), Some((number, scale)));
            }
        }
    }
}
