//! Values as PostgreSQL writes them, made of its binary form, for `COPY` as text.
//!
//! It is what a server shows with the settings that [`SETTINGS`] makes. Only the bits of a
//! `NaN` beyond being one are lost.

use super::data::Table;
use super::pack::damaged;
use super::values::{Kind, Type, Values};
use crate::error::{Result, err};
use crate::sys::civil;
use std::fmt::Write as _;

/// What a server needs to read these texts as they are meant.
pub const SETTINGS: &str = "\
    SET datestyle = 'ISO, YMD';\n\
    SET intervalstyle = 'postgres';\n\
    SET timezone = 'UTC';\n\
    SET lc_monetary = 'C';\n\
    SET xmloption = 'content';\n";

/// Rows for `COPY … FROM STDIN`, without the end.
pub fn rows(
    types: &[Type],
    table: &Table,
    columns: &[usize],
    values: &[Values],
    count: usize,
) -> Result<Vec<u8>> {
    let size: usize = values.iter().map(Values::size).sum();
    let mut out = Vec::with_capacity(size + size / 4);
    let mut all: Vec<_> = values.iter().map(Values::iter).collect();
    let mut value = Vec::new();
    for _ in 0..count {
        for (i, column) in all.iter_mut().enumerate() {
            if i > 0 {
                out.push(b'\t');
            }
            let Some(data) = column.next().flatten() else {
                out.extend(b"\\N");
                continue;
            };
            value.clear();
            let of = &table.columns[columns[i]];
            write(&mut value, types, of.ty, data).ok_or_else(|| {
                let name = &types[of.ty as usize].name;
                damaged(&format!("{} has a value that no {name} has", of.name))
            })?;
            escape(&mut out, &value);
        }
        out.push(b'\n');
    }
    Ok(out)
}

fn escape(out: &mut Vec<u8>, value: &[u8]) {
    for b in value {
        let c = match b {
            b'\\' => b'\\',
            b'\n' => b'n',
            b'\r' => b'r',
            b'\t' => b't',
            8 => b'b',
            11 => b'v',
            12 => b'f',
            _ => {
                out.push(*b);
                continue;
            }
        };
        out.extend([b'\\', c]);
    }
}

/// Whether the format cannot say what this column holds on servers before 16.
pub fn check_old(
    types: &[Type],
    table: &Table,
    columns: &[usize],
    values: &[Values],
) -> Result<()> {
    for (column, values) in columns.iter().map(|c| &table.columns[*c]).zip(values) {
        if is_char(&types[column.ty as usize]) && values.iter().flatten().any(|v| v[0] > 127) {
            return Err(err!(
                Incompatible,
                "{}.{} has a \"char\" that only PostgreSQL 16 and later can read as text",
                table.name,
                column.name
            ));
        }
    }
    Ok(())
}

fn is_char(ty: &Type) -> bool {
    ty.kind == Kind::Int(1)
}

struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn i32(&mut self) -> Option<i32> {
        self.array().map(i32::from_be_bytes)
    }

    fn count(&mut self) -> Option<usize> {
        usize::try_from(self.i32()?).ok()
    }

    fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_be_bytes)
    }

    fn i64(&mut self) -> Option<i64> {
        self.array().map(i64::from_be_bytes)
    }

    fn f64(&mut self) -> Option<f64> {
        self.array().map(f64::from_be_bytes)
    }

    fn byte(&mut self) -> Option<u8> {
        self.array::<1>().map(|[b]| b)
    }

    /// Up to a zero, which is not part of it.
    fn string(&mut self) -> Option<&'a [u8]> {
        let end = self.0.iter().position(|b| *b == 0)?;
        let text = self.take(end)?;
        self.take(1)?;
        Some(text)
    }

    /// A value with its length before it.
    fn field(&mut self) -> Option<Option<&'a [u8]>> {
        match self.i32()? {
            -1 => Some(None),
            n => Some(Some(self.take(usize::try_from(n).ok()?)?)),
        }
    }

    fn end(&self) -> Option<()> {
        self.0.is_empty().then_some(())
    }
}

fn put(out: &mut Vec<u8>, text: std::fmt::Arguments) {
    // Writing into memory does not fail.
    let _ = std::io::Write::write_fmt(out, text);
}

macro_rules! put {
    ($out:expr, $($text:tt)*) => { put($out, format_args!($($text)*)) };
}

/// `None` if `data` is not the binary form of such a value.
fn write(out: &mut Vec<u8>, types: &[Type], ty: u32, data: &[u8]) -> Option<()> {
    let of = &types[ty as usize];
    let mut input = Input(data);
    match &of.kind {
        Kind::Domain(base) => return write(out, types, *base, data),
        Kind::Text | Kind::Enum => out.extend(input.take(data.len())?),
        Kind::Bool => out.push(if input.byte()? == 0 { b'f' } else { b't' }),
        Kind::Int(_) => int(out, &of.name, &mut input)?,
        Kind::Float(4) => float32(out, f32::from_be_bytes(input.array()?)),
        Kind::Float(_) => float(out, input.f64()?),
        Kind::Numeric => numeric(out, &mut input)?,
        Kind::Interval => interval(out, &mut input)?,
        Kind::TimeTz => {
            time(out, input.i64()?);
            zone(out, -i64::from(input.i32()?));
        }
        Kind::Fixed(_) | Kind::Bytes => other(out, &of.name, &mut input)?,
        Kind::Array(element) => array(out, types, *element, &mut input)?,
        Kind::Composite(parts) => {
            if input.count()? != parts.len() {
                return None;
            }
            out.push(b'(');
            for (i, (_, ty)) in parts.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                input.i32()?;
                if let Some(value) = input.field()? {
                    let mut text = Vec::new();
                    write(&mut text, types, *ty, value)?;
                    double(out, &text, b"(),");
                }
            }
            out.push(b')');
        }
        Kind::Range(of) => range(out, types, *of, &mut input)?,
        Kind::Multirange(of) => {
            out.push(b'{');
            for i in 0..input.count()? {
                if i > 0 {
                    out.push(b',');
                }
                write(out, types, *of, input.field()??)?;
            }
            out.push(b'}');
        }
    }
    input.end()
}

/// In composite types and ranges, quotes and backslashes are written twice.
fn double(out: &mut Vec<u8>, text: &[u8], special: &[u8]) {
    let plain = |b: &u8| !special.contains(b) && !matches!(b, b'"' | b'\\' | 9..=13 | b' ');
    if !text.is_empty() && text.iter().all(plain) {
        out.extend(text);
        return;
    }
    out.push(b'"');
    for b in text {
        if matches!(b, b'"' | b'\\') {
            out.push(*b);
        }
        out.push(*b);
    }
    out.push(b'"');
}

fn range(out: &mut Vec<u8>, types: &[Type], of: u32, input: &mut Input) -> Option<()> {
    let flags = input.byte()?;
    if flags & 1 != 0 {
        out.extend(b"empty");
        return Some(());
    }
    let mut bound = |out: &mut Vec<u8>, infinite: u8| {
        if flags & infinite == 0 {
            let mut text = Vec::new();
            write(&mut text, types, of, input.field()??)?;
            double(out, &text, b"()[],");
        }
        Some(())
    };
    out.push(if flags & 0x02 != 0 { b'[' } else { b'(' });
    bound(out, 0x08)?;
    out.push(b',');
    bound(out, 0x10)?;
    out.push(if flags & 0x04 != 0 { b']' } else { b')' });
    Some(())
}

/// What is between the elements. Only boxes have commas themselves.
fn between(types: &[Type], mut ty: u32) -> u8 {
    while let Kind::Domain(base) = types[ty as usize].kind {
        ty = base;
    }
    let ty = &types[ty as usize];
    match ty.name == "box" && ty.schema == "pg_catalog" {
        true => b';',
        false => b',',
    }
}

fn array(out: &mut Vec<u8>, types: &[Type], of: u32, input: &mut Input) -> Option<()> {
    let depth = input.count()?;
    input.take(8)?;
    if depth == 0 {
        out.extend(b"{}");
        return Some(());
    }
    let sizes = (0..depth).map(|_| Some((input.count()?, input.i32()?)));
    let sizes: Vec<(usize, i32)> = sizes.collect::<Option<_>>()?;
    if sizes.iter().any(|(_, low)| *low != 1) {
        for (size, low) in &sizes {
            put!(out, "[{low}:{}]", i64::from(*low) + *size as i64 - 1);
        }
        out.push(b'=');
    }
    let between = between(types, of);
    let mut at = vec![0; depth];
    let count: usize = sizes
        .iter()
        .try_fold(1usize, |n, (size, _)| n.checked_mul(*size))?;
    let mut text = Vec::new();
    out.extend(std::iter::repeat_n(b'{', depth));
    for n in 0..count {
        if n > 0 {
            // As many lists have ended as places that begin again.
            let mut ended = 0;
            for (place, (size, _)) in at.iter_mut().zip(&sizes).rev() {
                *place += 1;
                if *place < *size {
                    break;
                }
                *place = 0;
                ended += 1;
            }
            out.extend(std::iter::repeat_n(b'}', ended));
            out.push(between);
            out.extend(std::iter::repeat_n(b'{', ended));
        }
        let Some(value) = input.field()? else {
            out.extend(b"NULL");
            continue;
        };
        text.clear();
        write(&mut text, types, of, value)?;
        let plain = |b: &u8| {
            *b != between && !matches!(b, b'{' | b'}' | b',' | b'"' | b'\\' | 9..=13 | b' ')
        };
        if !text.is_empty() && !text.eq_ignore_ascii_case(b"null") && text.iter().all(plain) {
            out.extend(&text);
            continue;
        }
        out.push(b'"');
        for b in &text {
            if matches!(b, b'"' | b'\\') {
                out.push(b'\\');
            }
            out.push(*b);
        }
        out.push(b'"');
    }
    out.extend(std::iter::repeat_n(b'}', depth));
    Some(())
}

const DAY: i64 = 86_400_000_000;

fn int(out: &mut Vec<u8>, name: &str, input: &mut Input) -> Option<()> {
    match name {
        "char" => match input.byte()? {
            0 => {}
            b @ 1..=127 => out.push(b),
            b => put!(out, "\\{b:03o}"),
        },
        "int2" => put!(out, "{}", input.u16()? as i16),
        "int4" => put!(out, "{}", input.i32()?),
        "oid" | "xid" | "cid" => put!(out, "{}", input.i32()? as u32),
        "int8" => put!(out, "{}", input.i64()?),
        "xid8" => put!(out, "{}", input.i64()? as u64),
        "money" => {
            let n = input.i64()?;
            let (sign, n) = (if n < 0 { "-" } else { "" }, n.unsigned_abs());
            put!(out, "{sign}{}.{:02}", n / 100, n % 100);
        }
        "pg_lsn" => put!(out, "{:X}/{:X}", input.i32()? as u32, input.i32()? as u32),
        "date" => match input.i32()? {
            i32::MAX => out.extend(b"infinity"),
            i32::MIN => out.extend(b"-infinity"),
            days => {
                let before = date(out, days.into());
                out.extend(before.as_bytes());
            }
        },
        "time" => time(out, input.i64()?),
        "timestamp" | "timestamptz" => match input.i64()? {
            i64::MAX => out.extend(b"infinity"),
            i64::MIN => out.extend(b"-infinity"),
            n => {
                let before = date(out, n.div_euclid(DAY));
                out.push(b' ');
                time(out, n.rem_euclid(DAY));
                if name == "timestamptz" {
                    out.extend(b"+00");
                }
                out.extend(before.as_bytes());
            }
        },
        _ => return None,
    }
    Some(())
}

/// Days since 2000. Returns what comes at the very end.
fn date(out: &mut Vec<u8>, days: i64) -> &'static str {
    let (year, month, day) = civil(days + 10_957);
    // There is no year 0.
    let (year, before) = match year {
        1.. => (year, ""),
        _ => (1 - year, " BC"),
    };
    put!(out, "{year:04}-{month:02}-{day:02}");
    before
}

fn time(out: &mut Vec<u8>, n: i64) {
    let (sign, n) = (if n < 0 { "-" } else { "" }, n.unsigned_abs());
    let (seconds, rest) = (n / 1_000_000, n % 1_000_000);
    let (hours, minutes) = (seconds / 3600, seconds / 60 % 60);
    put!(out, "{sign}{hours:02}:{minutes:02}:{:02}", seconds % 60);
    if rest > 0 {
        let text = format!("{rest:06}");
        put!(out, ".{}", text.trim_end_matches('0'));
    }
}

/// Seconds east of Greenwich.
fn zone(out: &mut Vec<u8>, seconds: i64) {
    out.push(if seconds < 0 { b'-' } else { b'+' });
    let n = seconds.abs();
    put!(out, "{:02}", n / 3600);
    if n % 3600 > 0 {
        put!(out, ":{:02}", n / 60 % 60);
    }
    if n % 60 > 0 {
        put!(out, ":{:02}", n % 60);
    }
}

fn interval(out: &mut Vec<u8>, input: &mut Input) -> Option<()> {
    let (micros, days, months) = (input.i64()?, input.i32()?, input.i32()?);
    match (months, days, micros) {
        (i32::MAX, i32::MAX, i64::MAX) => out.extend(b"infinity"),
        (i32::MIN, i32::MIN, i64::MIN) => out.extend(b"-infinity"),
        _ => {
            if months != 0 {
                put!(out, "{months} mons ");
            }
            if days != 0 {
                put!(out, "{days} days ");
            }
            time(out, micros);
        }
    }
    Some(())
}

macro_rules! float {
    ($name:ident, $ty:ty) => {
        /// The shortest text that is read as the same number.
        fn $name(out: &mut Vec<u8>, n: $ty) {
            let size = n.abs();
            match () {
                _ if n.is_nan() => out.extend(b"NaN"),
                _ if n.is_infinite() => out.extend(if n < 0.0 {
                    &b"-Infinity"[..]
                } else {
                    b"Infinity"
                }),
                _ if size != 0.0 && !(1e-4..1e15).contains(&size) => put!(out, "{n:e}"),
                _ => put!(out, "{n}"),
            }
        }
    };
}
float!(float, f64);
float!(float32, f32);

fn numeric(out: &mut Vec<u8>, input: &mut Input) -> Option<()> {
    let count = usize::from(input.u16()?);
    let weight = i32::from(input.u16()? as i16);
    let (sign, scale) = (input.u16()?, usize::from(input.u16()?));
    match sign {
        0 => {}
        0x4000 => out.push(b'-'),
        0xC000 | 0xD000 | 0xF000 => {
            out.extend(match sign {
                0xC000 => &b"NaN"[..],
                0xD000 => b"Infinity",
                _ => b"-Infinity",
            });
            return Some(());
        }
        _ => return None,
    }
    let digits = (0..count).map(|_| input.u16());
    let digits: Vec<u16> = digits.collect::<Option<_>>()?;
    let digit = |i: i32| {
        usize::try_from(i)
            .ok()
            .and_then(|i| digits.get(i))
            .copied()
            .unwrap_or(0)
    };
    match weight < 0 {
        true => out.push(b'0'),
        false => {
            put!(out, "{}", digit(0));
            for i in 1..=weight {
                put!(out, "{:04}", digit(i));
            }
        }
    }
    if scale > 0 {
        out.push(b'.');
        let end = out.len() + scale;
        let mut i = weight + 1;
        // Groups that are not there are zeros.
        while out.len() < end {
            put!(out, "{:04}", digit(i));
            i += 1;
        }
        out.truncate(end);
    }
    Some(())
}

fn point(out: &mut Vec<u8>, input: &mut Input) -> Option<()> {
    out.push(b'(');
    float(out, input.f64()?);
    out.push(b',');
    float(out, input.f64()?);
    out.push(b')');
    Some(())
}

fn points(out: &mut Vec<u8>, input: &mut Input, count: usize) -> Option<()> {
    for i in 0..count {
        if i > 0 {
            out.push(b',');
        }
        point(out, input)?;
    }
    Some(())
}

fn hex(out: &mut Vec<u8>, data: &[u8]) {
    for b in data {
        out.extend([b >> 4, b & 15].map(|n| b"0123456789abcdef"[usize::from(n)]));
    }
}

fn other(out: &mut Vec<u8>, name: &str, input: &mut Input) -> Option<()> {
    match name {
        "jsonb" | "jsonpath" => {
            if input.byte()? != 1 {
                return None;
            }
            out.extend(input.take(input.0.len())?);
        }
        "bytea" => {
            out.extend(b"\\x");
            hex(out, input.take(input.0.len())?);
        }
        "uuid" => {
            for (i, n) in [4, 2, 2, 2, 6].into_iter().enumerate() {
                if i > 0 {
                    out.push(b'-');
                }
                hex(out, input.take(n)?);
            }
        }
        "macaddr" | "macaddr8" => {
            for (i, b) in input.take(input.0.len())?.iter().enumerate() {
                if i > 0 {
                    out.push(b':');
                }
                hex(out, &[*b]);
            }
        }
        "tid" => put!(out, "({},{})", input.i32()? as u32, input.u16()?),
        "point" => point(out, input)?,
        "box" => points(out, input, 2)?,
        "lseg" => {
            out.push(b'[');
            points(out, input, 2)?;
            out.push(b']');
        }
        "line" => {
            for before in *b"{,," {
                out.push(before);
                float(out, input.f64()?);
            }
            out.push(b'}');
        }
        "circle" => {
            out.push(b'<');
            point(out, input)?;
            out.push(b',');
            float(out, input.f64()?);
            out.push(b'>');
        }
        "path" => {
            let closed = input.byte()? != 0;
            let count = input.count()?;
            out.push(if closed { b'(' } else { b'[' });
            points(out, input, count)?;
            out.push(if closed { b')' } else { b']' });
        }
        "polygon" => {
            let count = input.count()?;
            out.push(b'(');
            points(out, input, count)?;
            out.push(b')');
        }
        "bit" | "varbit" => {
            let count = input.count()?;
            let data = input.take(count.div_ceil(8))?;
            out.extend((0..count).map(|i| b'0' + (data[i / 8] >> (7 - i % 8) & 1)));
        }
        "inet" | "cidr" => address(out, name, input)?,
        "txid_snapshot" | "pg_snapshot" => {
            let count = input.count()?;
            put!(out, "{}:{}:", input.i64()?, input.i64()?);
            for i in 0..count {
                let comma = if i > 0 { "," } else { "" };
                put!(out, "{comma}{}", input.i64()?);
            }
        }
        "tsvector" => {
            for i in 0..input.count()? {
                if i > 0 {
                    out.push(b' ');
                }
                word(out, input.string()?);
                for n in 0..input.u16()? {
                    let at = input.u16()?;
                    out.push(if n == 0 { b':' } else { b',' });
                    put!(
                        out,
                        "{}{}",
                        at & 0x3fff,
                        ["", "C", "B", "A"][usize::from(at >> 14)]
                    );
                }
            }
        }
        "tsquery" => {
            let count = input.count()?;
            query(out, input, count)?;
        }
        // Everything else is sent as text.
        _ => out.extend(input.take(input.0.len())?),
    }
    Some(())
}

/// A word of a text search.
fn word(out: &mut Vec<u8>, text: &[u8]) {
    out.push(b'\'');
    for b in text {
        if matches!(b, b'\'' | b'\\') {
            out.push(*b);
        }
        out.push(*b);
    }
    out.push(b'\'');
}

/// It is sent with the operators first, and the right side of each before the left one.
fn query(out: &mut Vec<u8>, input: &mut Input, count: usize) -> Option<()> {
    // What was read backwards is a tree that is simple to write.
    enum Item {
        Word(Vec<u8>),
        Not,
        Two(String),
    }
    let mut items = Vec::new();
    for _ in 0..count {
        items.push(match input.byte()? {
            1 => {
                let (weights, prefix) = (input.byte()?, input.byte()? != 0);
                let mut text = Vec::new();
                word(&mut text, input.string()?);
                if prefix || weights != 0 {
                    text.push(b':');
                }
                if prefix {
                    text.push(b'*');
                }
                let letters = b"DCBA".iter().enumerate().rev();
                text.extend(
                    letters
                        .filter(|(i, _)| weights >> i & 1 != 0)
                        .map(|(_, c)| *c),
                );
                Item::Word(text)
            }
            2 => match input.byte()? {
                1 => Item::Not,
                2 => Item::Two("&".into()),
                3 => Item::Two("|".into()),
                4 => Item::Two(match input.u16()? {
                    1 => "<->".into(),
                    n => format!("<{n}>"),
                }),
                _ => return None,
            },
            _ => return None,
        });
    }
    let mut done: Vec<Vec<u8>> = Vec::new();
    for item in items.into_iter().rev() {
        let text = match item {
            Item::Word(text) => text,
            Item::Not => [b"!( ", &done.pop()?[..], b" )"].concat(),
            Item::Two(operator) => {
                // Read backwards, the left side comes first.
                let (right, left) = (done.pop()?, done.pop()?);
                let mut between = String::new();
                let _ = write!(between, " ) {operator} ( ");
                [b"( ", &left[..], between.as_bytes(), &right, b" )"].concat()
            }
        };
        done.push(text);
    }
    if let Some(text) = done.pop() {
        out.extend(text);
    }
    done.is_empty().then_some(())
}

fn address(out: &mut Vec<u8>, name: &str, input: &mut Input) -> Option<()> {
    let (family, bits) = (input.byte()?, input.byte()?);
    input.byte()?;
    let size = usize::from(input.byte()?);
    let data = input.take(size)?;
    let most = match (family, size) {
        (2, 4) => {
            let data: [u8; 4] = data.try_into().ok()?;
            put!(out, "{}", std::net::Ipv4Addr::from(data));
            32
        }
        (3, 16) => {
            let data: [u8; 16] = data.try_into().ok()?;
            put!(out, "{}", std::net::Ipv6Addr::from(data));
            128
        }
        _ => return None,
    };
    if name == "cidr" || bits != most {
        put!(out, "/{bits}");
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(name: &str, kind: Kind, data: &[u8]) -> String {
        let ty = |name: &str, kind| Type {
            oid: 1,
            schema: "pg_catalog".into(),
            name: name.into(),
            kind,
        };
        let types = [
            ty("int4", Kind::Int(4)),
            ty("text", Kind::Bytes),
            ty(name, kind),
        ];
        let mut out = Vec::new();
        match write(&mut out, &types, 2, data) {
            Some(()) => String::from_utf8(out).unwrap(),
            None => "-".into(),
        }
    }

    #[test]
    fn numbers_and_times() {
        let int8 = |name: &str, n: i64| text(name, Kind::Int(8), &n.to_be_bytes());
        assert_eq!(int8("money", -5), "-0.05");
        assert_eq!(int8("timestamp", -1), "1999-12-31 23:59:59.999999");
        assert_eq!(int8("timestamptz", i64::MAX), "infinity");
        assert_eq!(int8("timestamptz", 1_500_000), "2000-01-01 00:00:01.5+00");
        assert_eq!(int8("time", DAY), "24:00:00");
        let date = |n: i32| text("date", Kind::Int(4), &n.to_be_bytes());
        assert_eq!(date(0), "2000-01-01");
        assert_eq!(date(-730_119), "0001-01-01");
        assert_eq!(date(-730_120), "0001-12-31 BC");
        let float = |n: f64| text("float8", Kind::Float(8), &n.to_be_bytes());
        for (n, shown) in [
            (-0.0, "-0"),
            (0.1, "0.1"),
            (1e300, "1e300"),
            (5e-324, "5e-324"),
            (1e15, "1e15"),
        ] {
            assert_eq!(float(n), shown);
        }
        let numeric = |words: &[u16]| {
            let data: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
            text("numeric", Kind::Numeric, &data)
        };
        assert_eq!(numeric(&[2, 0, 0, 2, 12, 3400]), "12.34");
        assert_eq!(numeric(&[1, 0xffff, 0x4000, 5, 10]), "-0.00100");
        assert_eq!(numeric(&[1, 2, 0, 0, 1]), "100000000");
        assert_eq!(numeric(&[0, 0, 0, 3]), "0.000");
        assert_eq!(numeric(&[0, 0, 0xC000, 0]), "NaN");
        assert_eq!(numeric(&[1, 0]), "-");
    }

    #[test]
    fn lists() {
        let mut data: Vec<u8> = [1i32, 1, 25, 5, 0]
            .iter()
            .flat_map(|n| n.to_be_bytes())
            .collect();
        for value in [
            Some(&b"a b"[..]),
            Some(b"null"),
            None,
            Some(b"x\"\\"),
            Some(b"y"),
        ] {
            crate::archive::values::field(&mut data, value);
        }
        assert_eq!(
            text("_text", Kind::Array(1), &data),
            r#"[0:4]={"a b","null",NULL,"x\"\\",y}"#
        );
        for cut in 0..data.len() {
            assert_eq!(text("_text", Kind::Array(1), &data[..cut]), "-");
        }
        let mut data: Vec<u8> = [2i32, 0, 23, 2, 1, 2, 1]
            .iter()
            .flat_map(|n| n.to_be_bytes())
            .collect();
        (1i32..5).for_each(|n| crate::archive::values::field(&mut data, Some(&n.to_be_bytes())));
        assert_eq!(text("_int4", Kind::Array(0), &data), "{{1,2},{3,4}}");
        let mut out = Vec::new();
        escape(&mut out, b"a\\\n\tb");
        assert_eq!(out, b"a\\\\\\n\\tb");
    }
}
