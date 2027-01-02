//! `data.drn`: blocks, each with some values of one column, and an index at the end,
//! which tells what is where. It needs nothing of the text of the schema.

use super::pack::{self, Input, damaged};
use super::read::{ReadAt, Region};
use super::values::{self, DEEPEST, Kind, Type, Values, fields};
use crate::error::{Result, bail, err};
use crate::schema::Name;
use std::io::{Read, Write};
use std::sync::Arc;

/// Like that of PNG, it is broken by everything that takes a file for text.
const MAGIC: [u8; 8] = *b"\x89DRN\r\n\x1a\n";
const END: [u8; 4] = *b"DRNE";
/// Of the format. A reader refuses higher ones.
const VERSION: u32 = 1;
const HEADER: u64 = 12;
const FOOTER: u64 = 48;

/// Rows of a group, unless they are too large.
pub const ROWS: usize = 1 << 20;
/// Bytes of a group as fields. A single row may have more.
pub const BYTES: usize = 32 << 20;
/// The most that a single row can have: PostgreSQL itself stops at 1 GiB.
const LARGEST: u64 = (1 << 30) + (1 << 20);

/// The first 8 bytes of a SHA-256.
pub type Sum = [u8; 8];

pub fn sum(data: &[u8]) -> Sum {
    let hash = ring::digest::digest(&ring::digest::SHA256, data);
    let mut sum = [0; 8];
    sum.copy_from_slice(&hash.as_ref()[..8]);
    sum
}

/// Everything that the blocks do not say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Index {
    /// `drain 0.3.0`
    pub writer: String,
    /// The version of PostgreSQL that the rows are from.
    pub server: String,
    /// What the text in the blocks is written in, as PostgreSQL calls it.
    pub encoding: String,
    /// That of the schema.
    pub fingerprint: String,
    /// Of `schema.drn` as it is stored, so that nobody can exchange it.
    pub schema: Sum,
    pub types: Vec<Type>,
    pub tables: Vec<Table>,
    pub sequences: Vec<Sequence>,
    /// Materialized views that have been filled, in an order in which that works.
    pub filled: Vec<Name>,
    /// What the database has, and the archive has not.
    pub missing: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    #[default]
    Rows,
    /// A table of an extension, which makes it itself, with rows that are the user's.
    Extension,
    /// Pieces of large objects: their number, which piece, and its bytes.
    Objects,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Table {
    pub role: Role,
    pub name: Name,
    /// The table that the rows have to go through, if it is not this one: which hash
    /// partition a row is in may be different elsewhere.
    pub through: Option<Name>,
    pub columns: Vec<Column>,
    pub groups: Vec<Group>,
}

impl Table {
    pub fn rows(&self) -> u64 {
        self.groups.iter().map(|g| u64::from(g.rows)).sum()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    /// Its place in [`Index::types`].
    pub ty: u32,
    /// As it was declared: `numeric(12,2)`.
    pub declared: String,
}

/// Some rows of a table. The blocks of its columns follow each other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub offset: u64,
    pub rows: u32,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    /// Bytes in the file.
    pub stored: u64,
    /// Before zstd. If it is the same, zstd was not used.
    pub packed: u64,
    /// As fields of PostgreSQL's binary `COPY`.
    pub raw: u64,
    pub sum: Sum,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sequence {
    pub name: Name,
    pub last: i64,
    pub called: bool,
}

impl Group {
    fn size(&self) -> u64 {
        self.blocks.iter().map(|b| b.stored).sum()
    }
}

// Writing.

/// How blocks are compressed.
#[derive(Clone, Copy, Debug)]
pub struct Level {
    /// That of zstd, or 0 for none.
    pub zstd: i32,
    pub long: bool,
}

fn squeeze(data: &[u8], level: Level) -> Result<Option<Vec<u8>>> {
    if level.zstd == 0 || data.is_empty() {
        return Ok(None);
    }
    let mut z = zstd::bulk::Compressor::new(level.zstd)?;
    z.include_checksum(false)?;
    if level.long && data.len() > 1 << 20 {
        z.long_distance_matching(true)?;
        z.window_log(27)?;
    }
    let out = z.compress(data)?;
    Ok((out.len() < data.len()).then_some(out))
}

/// Rows as they have come, by column: fields behind each other.
#[derive(Default)]
pub struct Raw {
    pub rows: u32,
    pub columns: Vec<Vec<u8>>,
}

/// A group that is ready to be written.
pub struct Packed {
    group: Group,
    data: Vec<u8>,
}

/// Makes the blocks of a group, and reads each of them again to be certain.
pub fn pack(types: &[Type], columns: &[Column], raw: &Raw, level: Level) -> Result<Packed> {
    let rows = raw.rows as usize;
    let oids: Vec<u32> = types.iter().map(|t| t.oid).collect();
    let (mut blocks, mut data, mut plain) = (Vec::new(), Vec::new(), Vec::new());
    for (column, raw) in columns.iter().zip(&raw.columns) {
        let odd = || {
            let name = &column.name;
            err!(
                Other,
                "internal error: the column {name} does not come back as it was"
            )
        };
        let values = fields(raw, rows).ok_or_else(odd)?;
        plain.clear();
        values::write(&mut plain, types, column.ty, &values)?;
        let squeezed = squeeze(&plain, level)?;
        let stored = squeezed.as_deref().unwrap_or(&plain);
        let block = Block {
            stored: stored.len() as u64,
            packed: plain.len() as u64,
            raw: raw.len() as u64,
            sum: sum(stored),
        };
        if !block.is_fine(rows as u64) {
            return Err(odd());
        }
        let back = unpack(stored, &block, types, &oids, column.ty, rows)?;
        if !back.iter().eq(values.iter().copied()) {
            return Err(odd());
        }
        data.extend_from_slice(stored);
        blocks.push(block);
    }
    let group = Group {
        offset: 0,
        rows: raw.rows,
        blocks,
    };
    Ok(Packed { group, data })
}

/// Writes `data.drn` from its beginning to its end.
pub struct Writer<W> {
    out: W,
    at: u64,
}

impl<W: Write> Writer<W> {
    pub fn new(mut out: W) -> Result<Self> {
        out.write_all(&MAGIC)?;
        out.write_all(&VERSION.to_le_bytes())?;
        Ok(Self { out, at: HEADER })
    }

    /// Returns where the group is, for the index.
    pub fn group(&mut self, packed: Packed) -> Result<Group> {
        self.out.write_all(&packed.data)?;
        let mut group = packed.group;
        group.offset = self.at;
        self.at += packed.data.len() as u64;
        Ok(group)
    }

    pub fn finish(mut self, index: &Index) -> Result<W> {
        let plain = index.to_bytes();
        let level = Level {
            zstd: 9,
            long: false,
        };
        let squeezed = squeeze(&plain, level)?;
        let stored = squeezed.as_deref().unwrap_or(&plain);
        self.out.write_all(stored)?;
        let mut footer = Vec::new();
        for n in [self.at, stored.len() as u64, plain.len() as u64] {
            footer.extend(n.to_le_bytes());
        }
        footer.extend(sum(stored));
        footer.extend(sum(&footer));
        footer.extend(END);
        footer.extend(VERSION.to_le_bytes());
        self.out.write_all(&footer)?;
        Ok(self.out)
    }
}

fn name(out: &mut Vec<u8>, name: &Name) {
    pack::string(out, name.schema.as_bytes());
    pack::string(out, name.name.as_bytes());
}

impl Kind {
    fn write(&self, out: &mut Vec<u8>) {
        let with = |out: &mut Vec<u8>, tag: u8, of: u32| {
            out.push(tag);
            pack::var(out, of.into());
        };
        match self {
            Self::Bool => out.push(0),
            Self::Int(width) => out.extend([1, *width]),
            Self::Float(width) => out.extend([2, *width]),
            Self::Fixed(width) => out.extend([3, *width]),
            Self::Bytes => out.push(4),
            Self::Numeric => out.push(5),
            Self::Interval => out.push(6),
            Self::TimeTz => out.push(7),
            Self::Enum => out.push(8),
            Self::Text => out.push(9),
            Self::Array(of) => with(out, 10, *of),
            Self::Domain(of) => with(out, 11, *of),
            Self::Range(of) => with(out, 12, *of),
            Self::Multirange(of) => with(out, 13, *of),
            Self::Composite(parts) => {
                with(out, 14, parts.len() as u32);
                for (name, of) in parts {
                    pack::string(out, name.as_bytes());
                    pack::var(out, (*of).into());
                }
            }
        }
    }
}

impl Index {
    fn to_bytes(&self) -> Vec<u8> {
        let out = &mut Vec::new();
        for text in [
            &self.writer,
            &self.server,
            &self.encoding,
            &self.fingerprint,
        ] {
            pack::string(out, text.as_bytes());
        }
        out.extend(self.schema);
        pack::var(out, self.types.len() as u64);
        for ty in &self.types {
            pack::var(out, ty.oid.into());
            pack::string(out, ty.schema.as_bytes());
            pack::string(out, ty.name.as_bytes());
            ty.kind.write(out);
        }
        pack::var(out, self.tables.len() as u64);
        for table in &self.tables {
            out.push(match table.role {
                Role::Rows => 0,
                Role::Extension => 1,
                Role::Objects => 2,
            });
            name(out, &table.name);
            out.push(table.through.is_some().into());
            table.through.iter().for_each(|of| name(out, of));
            pack::var(out, table.columns.len() as u64);
            for column in &table.columns {
                pack::string(out, column.name.as_bytes());
                pack::var(out, column.ty.into());
                pack::string(out, column.declared.as_bytes());
            }
            pack::var(out, table.groups.len() as u64);
            for group in &table.groups {
                pack::var(out, group.offset);
                pack::var(out, group.rows.into());
                for block in &group.blocks {
                    for n in [block.stored, block.packed, block.raw] {
                        pack::var(out, n);
                    }
                    out.extend(block.sum);
                }
            }
        }
        pack::var(out, self.sequences.len() as u64);
        for s in &self.sequences {
            name(out, &s.name);
            pack::zigzag(out, s.last);
            out.push(s.called.into());
        }
        pack::var(out, self.filled.len() as u64);
        self.filled.iter().for_each(|view| name(out, view));
        pack::var(out, self.missing.len() as u64);
        for text in &self.missing {
            pack::string(out, text.as_bytes());
        }
        std::mem::take(out)
    }
}

// Reading.

fn is_known(version: u32) -> Result<()> {
    match version {
        VERSION => Ok(()),
        0 => Err(damaged("the format has no version")),
        newer => {
            let e = err!(
                Incompatible,
                "the archive has version {newer} of the format, and this drain knows only {VERSION}"
            );
            Err(e.with_hint("a newer drain can read it"))
        }
    }
}

fn text(input: &mut Input) -> Result<String> {
    let text = std::str::from_utf8(input.string()?);
    Ok(text.map_err(|_| damaged("a name is no text"))?.into())
}

fn name_from(input: &mut Input) -> Result<Name> {
    Ok(Name::new(text(input)?, text(input)?))
}

fn flag(input: &mut Input) -> Result<bool> {
    match input.byte()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(damaged("neither yes nor no")),
    }
}

fn many<T>(input: &mut Input, mut read: impl FnMut(&mut Input) -> Result<T>) -> Result<Vec<T>> {
    // Each takes a byte at least.
    let count = input.count(input.0.len())?;
    let mut all = Vec::new();
    for _ in 0..count {
        all.push(read(input)?);
    }
    Ok(all)
}

impl Kind {
    /// `before` are the types that this one may refer to.
    fn read(input: &mut Input, before: &[Type]) -> Result<Self> {
        let other = |input: &mut Input| match u32::try_from(input.var()?) {
            Ok(n) if (n as usize) < before.len() => Ok(n),
            _ => Err(damaged("a type refers to one that is not before it")),
        };
        let width = |input: &mut Input, all: &[u8]| match input.byte()? {
            n if all.contains(&n) => Ok(n),
            _ => Err(damaged("a type has an unknown width")),
        };
        Ok(match input.byte()? {
            0 => Self::Bool,
            1 => Self::Int(width(input, &[1, 2, 4, 8])?),
            2 => Self::Float(width(input, &[4, 8])?),
            3 => match input.byte()? {
                0 => return Err(damaged("a type has an unknown width")),
                n => Self::Fixed(n),
            },
            4 => Self::Bytes,
            5 => Self::Numeric,
            6 => Self::Interval,
            7 => Self::TimeTz,
            8 => Self::Enum,
            9 => Self::Text,
            10 => Self::Array(other(input)?),
            11 => Self::Domain(other(input)?),
            12 => Self::Range(other(input)?),
            13 => match other(input)? {
                n if matches!(before[n as usize].kind, Self::Range(_)) => Self::Multirange(n),
                _ => return Err(damaged("a multirange of something else than ranges")),
            },
            14 => Self::Composite(many(input, |input| Ok((text(input)?, other(input)?)))?),
            _ => return Err(damaged("an unknown kind of type")),
        })
    }

    /// The types it refers to.
    pub fn inner(&self) -> Vec<u32> {
        match self {
            Self::Array(of) | Self::Domain(of) | Self::Range(of) | Self::Multirange(of) => {
                vec![*of]
            }
            Self::Composite(parts) => parts.iter().map(|(_, of)| *of).collect(),
            _ => Vec::new(),
        }
    }
}

impl Block {
    /// Whether the sizes can be true, as memory is taken for them.
    fn is_fine(&self, rows: u64) -> bool {
        let most = match rows {
            1 => LARGEST,
            _ => BYTES as u64,
        };
        // Each value has its length before it.
        (4 * rows..=most).contains(&self.raw)
            && self.stored <= self.packed
            && self.packed <= 2 * self.raw + 1024
    }
}

impl Index {
    fn from_bytes(data: &[u8]) -> Result<Self> {
        let input = &mut Input(data);
        let mut index = Self {
            writer: text(input)?,
            server: text(input)?,
            encoding: text(input)?,
            fingerprint: text(input)?,
            schema: input.array()?,
            ..Self::default()
        };
        let mut depths: Vec<usize> = Vec::new();
        for _ in 0..input.count(input.0.len())? {
            let ty = Type {
                oid: u32::try_from(input.var()?).map_err(|_| damaged("an odd type"))?,
                schema: text(input)?,
                name: text(input)?,
                kind: Kind::read(input, &index.types)?,
            };
            let inner = ty.kind.inner();
            let depth = inner.iter().map(|of| depths[*of as usize] + 1).max();
            if depth > Some(DEEPEST) {
                return Err(damaged("types are too deep inside of each other"));
            }
            depths.push(depth.unwrap_or(0));
            index.types.push(ty);
        }
        let types = index.types.len();
        index.tables = many(input, |input| {
            let role = match input.byte()? {
                0 => Role::Rows,
                1 => Role::Extension,
                2 => Role::Objects,
                _ => return Err(damaged("an unknown kind of table")),
            };
            let name = name_from(input)?;
            let through = match flag(input)? {
                true => Some(name_from(input)?),
                false => None,
            };
            let columns = many(input, |input| {
                let name = text(input)?;
                let ty = match u32::try_from(input.var()?) {
                    Ok(ty) if (ty as usize) < types => ty,
                    _ => return Err(damaged("a column has no type")),
                };
                let declared = text(input)?;
                Ok(Column { name, ty, declared })
            })?;
            let groups = many(input, |input| {
                let offset = input.var()?;
                let rows = input.count(ROWS)? as u32;
                let blocks = columns.iter().map(|_| {
                    let block = Block {
                        stored: input.var()?,
                        packed: input.var()?,
                        raw: input.var()?,
                        sum: input.array()?,
                    };
                    match rows > 0 && block.is_fine(rows.into()) {
                        true => Ok(block),
                        false => Err(damaged("a block has an impossible size")),
                    }
                });
                let blocks = blocks.collect::<Result<_>>()?;
                Ok(Group {
                    offset,
                    rows,
                    blocks,
                })
            })?;
            Ok(Table {
                role,
                name,
                through,
                columns,
                groups,
            })
        })?;
        index.sequences = many(input, |input| {
            Ok(Sequence {
                name: name_from(input)?,
                last: input.zigzag()?,
                called: flag(input)?,
            })
        })?;
        index.filled = many(input, name_from)?;
        index.missing = many(input, text)?;
        input.end()?;
        Ok(index)
    }

    /// Every byte between the header and the index has to belong to one block.
    fn is_complete(&self, end: u64) -> bool {
        let groups = self.tables.iter().flat_map(|t| &t.groups);
        let mut all: Vec<&Group> = groups.filter(|g| g.size() > 0).collect();
        all.sort_by_key(|g| g.offset);
        let end_of = all.iter().try_fold(HEADER, |at, g| {
            (g.offset == at).then(|| at.checked_add(g.size()))?
        });
        end_of == Some(end)
    }
}

/// Undoes zstd. `packed` is only believed as far as there is data.
fn expand(stored: &[u8], packed: u64) -> Result<Vec<u8>> {
    let limit = usize::try_from(packed).map_err(|_| damaged("a block is too large"))?;
    let mut out = Vec::with_capacity(limit.min(stored.len().saturating_mul(4)));
    let bad = |e| damaged(&format!("zstd: {e}"));
    let decoder = zstd::stream::read::Decoder::with_buffer(stored).map_err(bad)?;
    let mut decoder = decoder.single_frame();
    let mut limited = decoder.by_ref().take(packed.saturating_add(1));
    limited.read_to_end(&mut out).map_err(bad)?;
    if out.len() != limit || !decoder.finish().is_empty() {
        return Err(damaged("a block has another size than it should"));
    }
    Ok(out)
}

/// Reads the values of a block, whose checksum is right.
fn unpack(
    stored: &[u8],
    block: &Block,
    types: &[Type],
    oids: &[u32],
    ty: u32,
    rows: usize,
) -> Result<Values> {
    let expanded;
    let plain = match block.stored == block.packed {
        true => stored,
        false => {
            expanded = expand(stored, block.packed)?;
            &expanded
        }
    };
    let limit = block.raw as usize;
    let reader = values::Reader { types, oids, limit };
    let mut input = Input(plain);
    let values = reader.read(&mut input, ty, rows)?;
    input.end()?;
    if values.size() != limit || values.len() != rows {
        return Err(damaged("a block does not have the values it should"));
    }
    Ok(values)
}

/// An open `data.drn`.
#[derive(Clone)]
pub struct Data {
    source: Region,
    pub index: Arc<Index>,
}

impl Data {
    /// `tail` is the end of the data, as much as was read of it already.
    pub fn open(source: Region, tail: &[u8]) -> Result<Self> {
        let size = source.size();
        let footer = match tail.len().checked_sub(FOOTER as usize) {
            Some(at) if size >= HEADER + FOOTER => &tail[at..],
            _ => return Err(damaged("the end is missing")),
        };
        let (footer, version) = footer.split_at(FOOTER as usize - 8);
        let mut input = Input(version);
        if input.array()? != END {
            return Err(damaged("the end is missing"));
        }
        is_known(u32::from_le_bytes(input.array()?))?;
        let mut input = Input(footer);
        let numbers: [u64; 3] = [
            u64::from_le_bytes(input.array()?),
            u64::from_le_bytes(input.array()?),
            u64::from_le_bytes(input.array()?),
        ];
        let [offset, stored, packed] = numbers;
        let (sum_of_index, sum_of_footer): (Sum, Sum) = (input.array()?, input.array()?);
        if sum(&footer[..32]) != sum_of_footer
            || offset.checked_add(stored) != Some(size - FOOTER)
            || stored > packed
        {
            return Err(damaged("the end is not what it should be"));
        }
        // Most are in what has been read.
        let fetched;
        let in_tail = (tail.len() as u64).checked_sub(stored + FOOTER);
        let bytes = match in_tail {
            Some(at) => &tail[at as usize..][..stored as usize],
            None => {
                fetched = source.read(offset, stored)?;
                &fetched
            }
        };
        if sum(bytes) != sum_of_index {
            return Err(damaged("the index does not match its checksum"));
        }
        let index = match stored == packed {
            true => Index::from_bytes(bytes)?,
            false => Index::from_bytes(&expand(bytes, packed)?)?,
        };
        if !index.is_complete(offset) {
            return Err(damaged("the blocks are not where they should be"));
        }
        Ok(Self {
            source,
            index: Arc::new(index),
        })
    }

    /// Compares the first bytes, which nothing else needs.
    pub fn check_start(&self) -> Result<()> {
        let start = self.source.read(0, HEADER)?;
        let mut input = Input(&start);
        if input.array()? != MAGIC {
            bail!(Corrupt, "this is no data of drain");
        }
        is_known(u32::from_le_bytes(input.array()?))
    }

    /// Some columns of a group as they are stored, in few requests. `columns` has to be
    /// in order.
    pub fn fetch(&self, group: &Group, columns: &[usize]) -> Result<Fetched> {
        /// Rather read so many bytes in vain than ask once more.
        const GAP: u64 = 64 << 10;
        let mut starts = vec![group.offset];
        for block in &group.blocks {
            starts.push(starts[starts.len() - 1] + block.stored);
        }
        // What is close together is fetched together.
        let mut runs: Vec<(u64, u64)> = Vec::new();
        for column in columns {
            let (start, end) = (starts[*column], starts[*column + 1]);
            match runs.last_mut() {
                Some((_, last)) if start <= *last + GAP => *last = end,
                _ => runs.push((start, end)),
            }
        }
        let fetched = runs.into_iter().map(|(start, end)| {
            let data = self.source.read(start, end - start)?;
            Ok((start, data))
        });
        let fetched = fetched.collect::<Result<Vec<_>>>()?;
        let blocks = columns.iter().map(|column| {
            let start = starts[*column];
            let run = fetched
                .iter()
                .rposition(|(at, _)| *at <= start)
                .unwrap_or(0);
            let at = (start - fetched[run].0) as usize;
            let block = group.blocks[*column].clone();
            (run, at..at + block.stored as usize, block)
        });
        Ok(Fetched {
            rows: group.rows as usize,
            blocks: blocks.collect(),
            data: fetched.into_iter().map(|(_, data)| data).collect(),
        })
    }

    /// The values of what [`fetch`](Self::fetch) has read of `table`, by column. `oids` are
    /// the numbers of the types where the values go.
    pub fn values(
        &self,
        table: &Table,
        columns: &[usize],
        fetched: &Fetched,
        oids: &[u32],
    ) -> Result<Vec<Values>> {
        let blocks = columns.iter().zip(&fetched.blocks);
        let read = blocks.map(|(column, (run, range, block))| {
            let stored = &fetched.data[*run][range.clone()];
            let column = &table.columns[*column];
            if sum(stored) != block.sum {
                let (table, column) = (&table.name, &column.name);
                let what = format!("a block of {table}.{column} does not match its checksum");
                return Err(damaged(&what));
            }
            let types = &self.index.types;
            unpack(stored, block, types, oids, column.ty, fetched.rows)
        });
        read.collect()
    }
}

pub struct Fetched {
    pub rows: usize,
    /// Which piece of data it is in, where, and what it has to be.
    blocks: Vec<(usize, std::ops::Range<usize>, Block)>,
    data: Vec<Vec<u8>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> (Index, Vec<Raw>) {
        let ty = |oid, name: &str, kind| Type {
            oid,
            schema: "pg_catalog".into(),
            name: name.into(),
            kind,
        };
        let pair = Kind::Composite(vec![("a".into(), 0), ("b".into(), 2)]);
        let types = vec![
            ty(23, "int4", Kind::Int(4)),
            ty(25, "text", Kind::Bytes),
            ty(1007, "_int4", Kind::Array(0)),
            ty(3904, "int4range", Kind::Range(0)),
            ty(4451, "int4multirange", Kind::Multirange(3)),
            ty(70_000, "pair", pair),
        ];
        let column = |name: &str, ty| Column {
            name: name.into(),
            ty,
            declared: "x(1)".into(),
        };
        let index = Index {
            writer: "drain 0".into(),
            server: "18.1".into(),
            encoding: "UTF8".into(),
            fingerprint: "1:abc".into(),
            schema: [7; 8],
            types,
            tables: vec![Table {
                name: Name::new("app", "items"),
                through: Some(Name::public("whole")),
                columns: vec![column("id", 0), column("name", 1)],
                ..Table::default()
            }],
            sequences: vec![Sequence {
                name: Name::public("s"),
                last: -5,
                called: true,
            }],
            filled: vec![Name::public("v")],
            missing: vec!["rights of items".into()],
        };
        let group = |from: i32, rows: i32| {
            let (mut ids, mut names) = (Vec::new(), Vec::new());
            for i in from..from + rows {
                values::field(&mut ids, Some(&i.to_be_bytes()));
                let name = format!("name {}", i * 77 % 1000);
                values::field(&mut names, (i % 5 > 0).then_some(name.as_bytes()));
            }
            Raw {
                rows: rows as u32,
                columns: vec![ids, names],
            }
        };
        (
            index,
            vec![group(0, 3000), group(3000, 1), group(3001, 500)],
        )
    }

    fn write(index: &mut Index, rows: &[Raw]) -> Vec<u8> {
        let mut writer = Writer::new(Vec::new()).unwrap();
        for raw in rows {
            let level = Level {
                zstd: 3,
                long: false,
            };
            let packed = pack(&index.types, &index.tables[0].columns, raw, level).unwrap();
            let group = writer.group(packed).unwrap();
            index.tables[0].groups.push(group);
        }
        writer.finish(index).unwrap()
    }

    /// Reads everything, and compares.
    fn read(data: &[u8], rows: &[Raw]) -> Result<Index> {
        let source = Region::all(Arc::new(data.to_vec()));
        let data = Data::open(source, &data[data.len().saturating_sub(100)..])?;
        data.check_start()?;
        let oids: Vec<u32> = data.index.types.iter().map(|t| t.oid).collect();
        for (at, table) in data.index.tables.iter().enumerate() {
            assert_eq!(at, 0);
            assert_eq!(table.groups.len(), rows.len());
            for (group, raw) in table.groups.iter().zip(rows) {
                for columns in [&[0usize, 1][..], &[1]] {
                    let fetched = data.fetch(group, columns)?;
                    let values = data.values(table, columns, &fetched, &oids)?;
                    for (column, values) in columns.iter().zip(values) {
                        let expected = fields(&raw.columns[*column], raw.rows as usize).unwrap();
                        assert!(values.iter().eq(expected));
                    }
                }
            }
        }
        Ok((*data.index).clone())
    }

    #[test]
    fn comes_back() {
        let (mut index, rows) = sample();
        let data = write(&mut index, &rows);
        assert_eq!(read(&data, &rows).unwrap(), index);
        assert!(data.len() < 12_000);
    }

    /// Whatever byte is wrong or missing, it is an error, and never other rows.
    #[test]
    fn finds_all_damage() {
        let (mut index, rows) = sample();
        let data = write(&mut index, &rows[1..]);
        let rows = &rows[1..];
        for at in 0..data.len() {
            let mut bad = data.clone();
            bad[at] ^= 1 << (at % 8);
            assert!(read(&bad, rows).is_err(), "byte {at} of {}", data.len());
            assert!(read(&data[..at], rows).is_err(), "cut at {at}");
            bad.remove(at);
            assert!(read(&bad, rows).is_err(), "without byte {at}");
        }
    }

    /// An index that is wrong, but has the right checksum, must not panic either.
    #[test]
    fn survives_evil() {
        let (mut index, rows) = sample();
        write(&mut index, &rows[1..]);
        let bytes = index.to_bytes();
        assert_eq!(Index::from_bytes(&bytes).unwrap(), index);
        for at in 0..bytes.len() {
            assert!(Index::from_bytes(&bytes[..at]).is_err());
            for value in [0, 1, 0x7f, 0x80, 0xff, bytes[at].wrapping_add(1)] {
                let mut bad = bytes.clone();
                bad[at] = value;
                let _ = Index::from_bytes(&bad).map(|i| i.is_complete(1000));
            }
        }
        // It says it is much larger than it is.
        assert!(expand(&zstd::bulk::compress(&[0; 99], 3).unwrap(), u64::MAX / 2).is_err());
        assert!(expand(&zstd::bulk::compress(&[0; 99], 3).unwrap(), 98).is_err());
    }
}
