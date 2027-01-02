//! Numbers and strings in few bytes, before zstd makes them smaller still. Each stream
//! begins with a byte that tells its form, and the writer tries which one is the best.
//!
//! `docs/format.md` describes every form here. Both have to be changed together.

use crate::error::{Result, err};
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hash;

/// How deep forms may be inside of each other.
const DEEPEST: u32 = 4;
/// So many values of a stream decide which form it gets.
const SAMPLE: usize = 16 << 10;

pub fn damaged(what: &str) -> crate::Error {
    err!(Corrupt, "the archive is damaged: {what}")
}

/// An unsigned number, seven bits in each byte, the lowest first.
pub fn var(out: &mut Vec<u8>, mut n: u64) {
    while n >= 0x80 {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

/// A signed one: 0, -1, 1, -2, 2, …
pub fn zigzag(out: &mut Vec<u8>, n: i64) {
    var(out, ((n << 1) ^ (n >> 63)) as u64);
}

pub fn string(out: &mut Vec<u8>, text: &[u8]) {
    var(out, text.len() as u64);
    out.extend_from_slice(text);
}

/// What is left to read.
#[derive(Clone, Copy)]
pub struct Input<'a>(pub &'a [u8]);

impl<'a> Input<'a> {
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, rest) = self
            .0
            .split_at_checked(n)
            .ok_or_else(|| damaged("it ends too early"))?;
        self.0 = rest;
        Ok(head)
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?
            .try_into()
            .map_err(|_| damaged("it ends too early"))
    }

    pub fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    pub fn var(&mut self) -> Result<u64> {
        let mut n = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            if shift == 63 && b > 1 {
                break;
            }
            n |= u64::from(b & 0x7f) << shift;
            if b < 0x80 {
                return Ok(n);
            }
        }
        Err(damaged("a number is too long"))
    }

    pub fn zigzag(&mut self) -> Result<i64> {
        let n = self.var()?;
        Ok((n >> 1) as i64 ^ -((n & 1) as i64))
    }

    /// A number of things, of which there cannot be more than `most`.
    pub fn count(&mut self, most: usize) -> Result<usize> {
        match usize::try_from(self.var()?) {
            Ok(n) if n <= most => Ok(n),
            _ => Err(damaged("a number is too large")),
        }
    }

    pub fn string(&mut self) -> Result<&'a [u8]> {
        let n = self.count(self.0.len())?;
        self.take(n)
    }

    pub fn end(&self) -> Result<()> {
        match self.0.is_empty() {
            true => Ok(()),
            false => Err(damaged("something is left over")),
        }
    }
}

/// What `data` is likely to take in the end.
fn cost(data: &[u8]) -> usize {
    thread_local! {
        static TRY: RefCell<Option<zstd::bulk::Compressor<'static>>> = const { RefCell::new(None) };
    }
    TRY.with_borrow_mut(|compressor| {
        if compressor.is_none() {
            *compressor = zstd::bulk::Compressor::new(1).ok();
        }
        let packed = compressor.as_mut().and_then(|c| c.compress(data).ok());
        packed.map_or(data.len(), |p| p.len())
    })
}

/// The plan whose result for the sample is the smallest.
fn cheapest<P>(plans: Vec<P>, mut encode: impl FnMut(&P, &mut Vec<u8>)) -> Option<P> {
    let mut out = Vec::new();
    let mut best: Option<(usize, P)> = None;
    for plan in plans {
        out.clear();
        encode(&plan, &mut out);
        let cost = cost(&out);
        if best.as_ref().is_none_or(|(least, _)| cost < *least) {
            best = Some((cost, plan));
        }
    }
    best.map(|(_, plan)| plan)
}

/// Different values in the order in which they come, and which one each is.
fn distinct<T: Copy + Eq + Hash>(
    values: impl Iterator<Item = T>,
    most: usize,
) -> Option<(Vec<T>, Vec<i64>)> {
    let mut seen: HashMap<T, i64> = HashMap::new();
    let (mut all, mut which) = (Vec::new(), Vec::new());
    for value in values {
        let next = all.len() as i64;
        let n = *seen.entry(value).or_insert(next);
        if n == next {
            if all.len() == most {
                return None;
            }
            all.push(value);
        }
        which.push(n);
    }
    Some((all, which))
}

const CONST: u8 = 0;
const FRAME: u8 = 1;
const FRAME_SPLIT: u8 = 2;
const DELTA: u8 = 3;
const DICT: u8 = 4;
const FRAME_BITS: u8 = 5;

#[derive(Clone, Copy, PartialEq)]
enum Ints {
    Frame,
    Split,
    /// Several in a byte, which zstd cannot do by itself.
    Bits,
    Delta,
    DeltaTwice,
    Dict,
}

/// Whole numbers, whose count is known to whoever reads them.
pub fn ints(out: &mut Vec<u8>, v: &[i64]) {
    let Some(first) = v.first() else { return };
    if v.iter().all(|x| x == first) {
        out.push(CONST);
        return zigzag(out, *first);
    }
    let sample = &v[..v.len().min(SAMPLE)];
    let mut plans = vec![
        Ints::Split,
        Ints::Bits,
        Ints::Frame,
        Ints::Delta,
        Ints::DeltaTwice,
    ];
    if distinct(sample.iter().copied(), sample.len() / 4 + 1).is_some() {
        plans.push(Ints::Dict);
    }
    let plan = cheapest(plans, |plan, out| ints_as(out, sample, *plan));
    ints_as(out, v, plan.unwrap_or(Ints::Split));
}

fn ints_as(out: &mut Vec<u8>, v: &[i64], plan: Ints) {
    let deltas =
        |v: &[i64]| -> Vec<i64> { v.windows(2).map(|w| w[1].wrapping_sub(w[0])).collect() };
    match plan {
        Ints::Frame => frame(out, v, FRAME),
        Ints::Split => frame(out, v, FRAME_SPLIT),
        Ints::Bits => frame(out, v, FRAME_BITS),
        Ints::Delta | Ints::DeltaTwice => {
            out.push(DELTA);
            zigzag(out, v[0]);
            let d = deltas(v);
            match d.first() {
                None => {}
                Some(first) if d.iter().all(|x| x == first) => {
                    out.push(CONST);
                    zigzag(out, *first);
                }
                Some(_) if plan == Ints::DeltaTwice => ints_as(out, &d, Ints::Delta),
                Some(_) => frame(out, &d, FRAME_SPLIT),
            }
        }
        Ints::Dict => match distinct(v.iter().copied(), v.len() / 2 + 1) {
            Some((mut all, which)) => {
                // In their order, which makes them small themselves.
                let mut order: Vec<usize> = (0..all.len()).collect();
                order.sort_by_key(|i| all[*i]);
                let mut rank = vec![0; all.len()];
                for (new, old) in order.iter().enumerate() {
                    rank[*old] = new as i64;
                }
                all.sort_unstable();
                let which: Vec<i64> = which.iter().map(|n| rank[*n as usize]).collect();
                out.push(DICT);
                var(out, all.len() as u64);
                match all.len() {
                    1 => frame(out, &all, FRAME_SPLIT),
                    _ => ints_as(out, &all, Ints::Delta),
                }
                let sample = &which[..which.len().min(SAMPLE)];
                let forms = vec![FRAME_SPLIT, FRAME_BITS];
                let form = cheapest(forms, |form, out| frame(out, sample, *form));
                frame(out, &which, form.unwrap_or(FRAME_SPLIT));
            }
            None => frame(out, v, FRAME_SPLIT),
        },
    }
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// How often a step has to be taken from the lowest number. Numbers that are too large to
/// share a byte are split.
fn frame(out: &mut Vec<u8>, v: &[i64], form: u8) {
    let (Some(low), Some(high)) = (v.iter().min(), v.iter().max()) else {
        return;
    };
    let above = |x: &i64| x.wrapping_sub(*low) as u64;
    let mut step = 0;
    for x in v {
        step = gcd(step, above(x));
        if step == 1 {
            break;
        }
    }
    let step = step.max(1);
    let most = above(high) / step;
    let bits = (64 - most.leading_zeros()).next_power_of_two();
    let form = match form {
        FRAME_BITS if bits > 4 => FRAME_SPLIT,
        form => form,
    };
    out.push(form);
    zigzag(out, *low);
    var(out, step);
    if form == FRAME_BITS {
        out.push(bits as u8);
        for together in v.chunks(8 / bits as usize) {
            let places = together.iter().zip((0..8).step_by(bits as usize));
            out.push(places.fold(0, |byte, (x, at)| byte | ((above(x) / step) as u8) << at));
        }
        return;
    }
    let width = (64 - most.leading_zeros()).div_ceil(8) as usize;
    out.push(width as u8);
    out.reserve(width * v.len());
    if form == FRAME_SPLIT {
        for byte in 0..width {
            out.extend(v.iter().map(|x| ((above(x) / step) >> (8 * byte)) as u8));
        }
    } else {
        for x in v {
            out.extend_from_slice(&(above(x) / step).to_le_bytes()[..width]);
        }
    }
}

/// `n` is trusted: whoever calls this has compared it with the limits of the block.
pub fn read_ints(input: &mut Input, n: usize) -> Result<Vec<i64>> {
    read_ints_at(input, n, DEEPEST)
}

fn read_ints_at(input: &mut Input, n: usize, deeper: u32) -> Result<Vec<i64>> {
    if n == 0 {
        return Ok(Vec::new());
    }
    let inside = || {
        deeper
            .checked_sub(1)
            .ok_or_else(|| damaged("forms are too deep"))
    };
    match input.byte()? {
        CONST => Ok(vec![input.zigzag()?; n]),
        form @ (FRAME | FRAME_SPLIT) => {
            let (low, step, width) = (input.zigzag()?, input.var()?, input.byte()? as usize);
            if width > 8 {
                return Err(damaged("a number is too wide"));
            }
            let size = width.checked_mul(n);
            let data = input.take(size.ok_or_else(|| damaged("too many numbers"))?)?;
            let value = |x: u64| low.wrapping_add(x.wrapping_mul(step) as i64);
            if width == 0 {
                return Ok(vec![low; n]);
            }
            if form == FRAME {
                return Ok(data
                    .chunks_exact(width)
                    .map(|bytes| {
                        let mut whole = [0; 8];
                        whole[..width].copy_from_slice(bytes);
                        value(u64::from_le_bytes(whole))
                    })
                    .collect());
            }
            let mut all = vec![0u64; n];
            for (byte, plane) in data.chunks_exact(n).enumerate() {
                for (x, b) in all.iter_mut().zip(plane) {
                    *x |= u64::from(*b) << (8 * byte);
                }
            }
            Ok(all.into_iter().map(value).collect())
        }
        FRAME_BITS => {
            let (low, step, bits) = (input.zigzag()?, input.var()?, input.byte()?);
            if !matches!(bits, 1 | 2 | 4) {
                return Err(damaged("an unknown width of numbers"));
            }
            let each = usize::from(8 / bits);
            let data = input.take(n.div_ceil(each))?;
            let used = (n - 1) % each + 1;
            if used < each && data[data.len() - 1] >> (used * usize::from(bits)) != 0 {
                return Err(damaged("something is left over"));
            }
            let mask = (1u8 << bits) - 1;
            Ok((0..n)
                .map(|i| {
                    let x = data[i / each] >> (i % each * usize::from(bits)) & mask;
                    low.wrapping_add(u64::from(x).wrapping_mul(step) as i64)
                })
                .collect())
        }
        DELTA => {
            let mut last = input.zigzag()?;
            let mut all = Vec::with_capacity(n);
            all.push(last);
            for d in read_ints_at(input, n - 1, inside()?)? {
                last = last.wrapping_add(d);
                all.push(last);
            }
            Ok(all)
        }
        DICT => {
            let count = input.count(n)?;
            let all = read_ints_at(input, count, inside()?)?;
            let which = read_ints_at(input, n, inside()?)?;
            which.into_iter().map(|i| pick(&all, i).copied()).collect()
        }
        _ => Err(damaged("an unknown form of numbers")),
    }
}

fn pick<T>(all: &[T], i: i64) -> Result<&T> {
    let found = usize::try_from(i).ok().and_then(|i| all.get(i));
    found.ok_or_else(|| damaged("a value that is not there"))
}

const RAW: u8 = 0;
const SPLIT: u8 = 1;
const WORDS: u8 = 2;
const DECIMAL: u8 = 3;

#[derive(Clone, Copy)]
enum Fixed {
    Raw,
    Split,
    Dict,
    Decimal(u8),
}

/// Values of `width` bytes each. If they are `floats`, they may be short decimal numbers.
pub fn fixed(out: &mut Vec<u8>, width: usize, data: &[u8], floats: bool) {
    if data.is_empty() {
        return;
    }
    let sample = &data[..data.len().min(SAMPLE * width)];
    let mut plans = vec![Fixed::Split, Fixed::Raw];
    if distinct(sample.chunks_exact(width), sample.len() / width / 4 + 1).is_some() {
        plans.push(Fixed::Dict);
    }
    if floats && let Some(digits) = decimals(sample, width) {
        plans.push(Fixed::Decimal(digits));
    }
    let plan = cheapest(plans, |plan, out| fixed_as(out, width, sample, *plan));
    fixed_as(out, width, data, plan.unwrap_or(Fixed::Split));
}

fn fixed_as(out: &mut Vec<u8>, width: usize, data: &[u8], plan: Fixed) {
    let split = |out: &mut Vec<u8>| {
        out.push(SPLIT);
        for byte in 0..width {
            out.extend(data.iter().skip(byte).step_by(width));
        }
    };
    match plan {
        Fixed::Raw => {
            out.push(RAW);
            out.extend_from_slice(data);
        }
        Fixed::Split => split(out),
        Fixed::Dict => {
            let values = data.chunks_exact(width);
            let most = values.len() / 2 + 1;
            match distinct(values, most) {
                Some((all, which)) => {
                    out.push(WORDS);
                    var(out, all.len() as u64);
                    out.extend(all.concat());
                    ints(out, &which);
                }
                None => split(out),
            }
        }
        Fixed::Decimal(digits) => {
            let all: Option<Vec<i64>> = data
                .chunks_exact(width)
                .map(|x| to_decimal(x, digits))
                .collect();
            match all {
                Some(all) => {
                    out.push(DECIMAL);
                    out.push(digits);
                    ints(out, &all);
                }
                // One further on has more digits than the sample.
                None => split(out),
            }
        }
    }
}

const TENS: [f64; 10] = [1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9];

/// The float that `n` with so many digits behind the point is, as PostgreSQL sends it.
fn from_decimal(out: &mut Vec<u8>, n: i64, digits: u8, width: usize) {
    let x = n as f64 / TENS[usize::from(digits)];
    match width {
        4 => out.extend((x as f32).to_be_bytes()),
        _ => out.extend(x.to_be_bytes()),
    }
}

/// `None` if it does not come back exactly.
fn to_decimal(x: &[u8], digits: u8) -> Option<i64> {
    let value = match x.len() {
        4 => f64::from(f32::from_be_bytes(x.try_into().ok()?)),
        _ => f64::from_be_bytes(x.try_into().ok()?),
    };
    let scaled = (value * TENS[usize::from(digits)]).round();
    // Above, not every whole number is a float.
    if !(-9e15..=9e15).contains(&scaled) {
        return None;
    }
    let mut back = Vec::with_capacity(8);
    from_decimal(&mut back, scaled as i64, digits, x.len());
    (back == x).then_some(scaled as i64)
}

/// The least number of digits behind the point that is enough for all.
fn decimals(data: &[u8], width: usize) -> Option<u8> {
    let mut digits = 0;
    for x in data.chunks_exact(width) {
        while to_decimal(x, digits).is_none() {
            digits += 1;
            if usize::from(digits) == TENS.len() {
                return None;
            }
        }
    }
    Some(digits)
}

pub fn read_fixed(input: &mut Input, width: usize, n: usize) -> Result<Vec<u8>> {
    if n == 0 {
        return Ok(Vec::new());
    }
    let size = |n: usize| {
        n.checked_mul(width)
            .ok_or_else(|| damaged("too many values"))
    };
    match input.byte()? {
        RAW => Ok(input.take(size(n)?)?.to_vec()),
        SPLIT => {
            let data = input.take(size(n)?)?;
            let mut all = vec![0; data.len()];
            for (byte, plane) in data.chunks_exact(n).enumerate() {
                for (x, b) in all.iter_mut().skip(byte).step_by(width).zip(plane) {
                    *x = *b;
                }
            }
            Ok(all)
        }
        WORDS => {
            let count = input.count(n)?;
            let words: Vec<&[u8]> = input.take(size(count)?)?.chunks_exact(width).collect();
            let mut all = Vec::with_capacity(size(n)?);
            for i in read_ints(input, n)? {
                all.extend_from_slice(pick(&words, i)?);
            }
            Ok(all)
        }
        DECIMAL if width == 4 || width == 8 => {
            let digits = input.byte()?;
            if usize::from(digits) >= TENS.len() {
                return Err(damaged("too many digits"));
            }
            let mut all = Vec::with_capacity(size(n)?);
            for x in read_ints(input, n)? {
                from_decimal(&mut all, x, digits, width);
            }
            Ok(all)
        }
        _ => Err(damaged("an unknown form of values")),
    }
}

/// Values of any length: all lengths, and then all bytes.
pub fn strings(out: &mut Vec<u8>, values: &[&[u8]]) {
    if values.is_empty() {
        return;
    }
    let plain = |out: &mut Vec<u8>, values: &[&[u8]]| {
        out.push(RAW);
        ints(
            out,
            &values.iter().map(|v| v.len() as i64).collect::<Vec<_>>(),
        );
        out.extend(values.concat());
    };
    let words = |out: &mut Vec<u8>, values: &[&[u8]]| {
        let Some((all, which)) = distinct(values.iter().copied(), values.len() / 2 + 1) else {
            return plain(out, values);
        };
        out.push(WORDS);
        var(out, all.len() as u64);
        plain(out, &all);
        ints(out, &which);
    };
    // Few values, if they are long ones.
    let mut size = 0;
    let fits = values.iter().take_while(|v| {
        size += v.len();
        size <= 256 << 10
    });
    let sample = &values[..fits.count().clamp(1, SAMPLE)];
    let repeats = distinct(sample.iter().copied(), sample.len() / 2 + 1).is_some();
    let plans = if repeats {
        vec![false, true]
    } else {
        vec![false]
    };
    let plan = cheapest(plans, |plan, out| match plan {
        true => words(out, sample),
        false => plain(out, sample),
    });
    match plan {
        Some(true) => words(out, values),
        _ => plain(out, values),
    }
}

pub fn read_strings<'a>(input: &mut Input<'a>, n: usize) -> Result<Vec<&'a [u8]>> {
    if n == 0 {
        return Ok(Vec::new());
    }
    match input.byte()? {
        RAW => read_plain(input, n),
        WORDS => {
            let count = input.count(n)?;
            if count == 0 || input.byte()? != RAW {
                return Err(damaged("an unknown form of texts"));
            }
            let words = read_plain(input, count)?;
            let which = read_ints(input, n)?;
            which
                .into_iter()
                .map(|i| pick(&words, i).copied())
                .collect()
        }
        _ => Err(damaged("an unknown form of texts")),
    }
}

fn read_plain<'a>(input: &mut Input<'a>, n: usize) -> Result<Vec<&'a [u8]>> {
    let sizes = read_ints(input, n)?;
    let size = |n: i64| usize::try_from(n).map_err(|_| damaged("a length below zero"));
    sizes.into_iter().map(|n| input.take(size(n)?)).collect()
}

/// Yes and no, eight in a byte, the first one lowest.
pub fn bits(out: &mut Vec<u8>, values: impl Iterator<Item = bool>) {
    let (mut byte, mut n) = (0, 0);
    for value in values {
        byte |= u8::from(value) << n;
        n += 1;
        if n == 8 {
            out.push(byte);
            (byte, n) = (0, 0);
        }
    }
    if n > 0 {
        out.push(byte);
    }
}

pub fn read_bits(input: &mut Input, n: usize) -> Result<Vec<bool>> {
    let data = input.take(n.div_ceil(8))?;
    if n % 8 > 0 && data[n / 8] >> (n % 8) != 0 {
        return Err(damaged("something is left over"));
    }
    Ok((0..n).map(|i| data[i / 8] >> (i % 8) & 1 == 1).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers without a pattern that zstd could find.
    fn random(n: usize) -> impl Iterator<Item = u64> {
        let mut state = 7u64;
        (0..n).map(move |_| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            state >> 33
        })
    }

    /// Returns the size after zstd, which is what counts.
    fn back(v: &[i64]) -> usize {
        let mut out = Vec::new();
        ints(&mut out, v);
        let mut input = Input(&out);
        assert!(
            read_ints(&mut input, v.len()).unwrap() == v,
            "{:?}",
            &v[..v.len().min(9)]
        );
        input.end().unwrap();
        for plan in [
            Ints::Frame,
            Ints::Split,
            Ints::Bits,
            Ints::Delta,
            Ints::DeltaTwice,
            Ints::Dict,
        ] {
            if v.is_empty() {
                continue;
            }
            let mut out = Vec::new();
            ints_as(&mut out, v, plan);
            let mut input = Input(&out);
            assert!(read_ints(&mut input, v.len()).unwrap() == v);
            input.end().unwrap();
        }
        cost(&out)
    }

    #[test]
    fn numbers() {
        back(&[]);
        back(&[7]);
        back(&[i64::MIN, i64::MAX]);
        back(&[i64::MAX, i64::MIN, 0, -1, i64::MIN]);
        let n = 50_000;
        assert!(back(&vec![-5; n]) < 20);
        assert!(back(&(0..n as i64).collect::<Vec<_>>()) < 30);
        // Times of whole milliseconds, in microseconds: two bytes each, not eight.
        let times = random(n).map(|r| 1_798_686_000_000_000 + (r % 9973) as i64 * 1000);
        assert!(back(&times.collect::<Vec<_>>()) < 2 * n);
        // One of three large numbers is less than two bits of news.
        let few = random(n).map(|r| [9_000_000_000, -77, 12_345_678_901][r as usize % 3]);
        assert!(back(&few.collect::<Vec<_>>()) < n / 4);
    }

    #[test]
    fn values() {
        let round = |width: usize, data: &[u8], floats| {
            let mut out = Vec::new();
            fixed(&mut out, width, data, floats);
            let mut input = Input(&out);
            assert!(read_fixed(&mut input, width, data.len() / width).unwrap() == data);
            input.end().unwrap();
            cost(&out)
        };
        let doubles = |v: &[f64]| v.iter().flat_map(|x| x.to_be_bytes()).collect::<Vec<u8>>();
        let prices: Vec<f64> = random(20_000).map(|r| (r % 9999) as f64 / 100.0).collect();
        assert!(round(8, &doubles(&prices), true) < 2 * prices.len());
        // One that is no short number, behind the sample.
        let mut odd = prices.clone();
        odd.push(-0.0);
        odd.extend([
            f64::NAN,
            -f64::NAN,
            f64::INFINITY,
            f64::MIN_POSITIVE,
            1.0 / 3.0,
        ]);
        round(8, &doubles(&odd), true);
        let small: Vec<u8> = (0..5000)
            .flat_map(|i| (i as f32 / 10.0).to_be_bytes())
            .collect();
        round(4, &small, true);
        let ids = random(4000).flat_map(|r| *blake3::hash(&(r % 50).to_le_bytes()).as_bytes());
        assert!(round(32, &ids.collect::<Vec<u8>>(), false) < 50 * 32 + 4000);
    }

    #[test]
    fn texts() {
        let round = |values: &[&[u8]]| {
            let mut out = Vec::new();
            strings(&mut out, values);
            let mut input = Input(&out);
            assert!(read_strings(&mut input, values.len()).unwrap() == values);
            input.end().unwrap();
            cost(&out)
        };
        round(&[]);
        round(&[b""]);
        round(&[b"", b"a", b"\0\xff", b"a"]);
        let words: Vec<&[u8]> = random(10_000)
            .map(|r| [&b"free"[..], b"pro", b"team"][r as usize % 3])
            .collect();
        assert!(round(&words) < 2600);
        let long = vec![9; 3 << 20];
        round(&[&long, b"x", &long]);
    }

    #[test]
    fn yes_and_no() {
        for n in [0, 1, 7, 8, 9, 1000] {
            let values: Vec<bool> = (0..n).map(|i| i * i % 3 == 1).collect();
            let mut out = Vec::new();
            bits(&mut out, values.iter().copied());
            assert_eq!(read_bits(&mut Input(&out), n).unwrap(), values);
        }
        assert!(read_bits(&mut Input(&[0xff]), 3).is_err());
    }

    #[test]
    fn refuses_nonsense() {
        // Whatever is in it, there is an error or a value, and no panic.
        let mut state = 1u32;
        for _ in 0..20_000 {
            let data: Vec<u8> = (0..40)
                .map(|_| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    // Small bytes are forms and lengths.
                    ((state >> 24) as u8) >> (state >> 20 & 7)
                })
                .collect();
            let _ = read_ints(&mut Input(&data), 9);
            let _ = read_fixed(&mut Input(&data), 8, 5);
            let _ = read_strings(&mut Input(&data), 9);
        }
        let mut deep = vec![DELTA, 0].repeat(50);
        deep.extend([CONST, 0]);
        assert!(read_ints(&mut Input(&deep), 100).is_err());
    }
}
