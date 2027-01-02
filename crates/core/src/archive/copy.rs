//! PostgreSQL's binary `COPY`, from rows to columns and back.

use super::data::{BYTES, ROWS, Raw};
use super::values::{Values, field};
use crate::error::{Result, bail, err};
use std::io::{self, BufRead, Read};

const SIGNATURE: [u8; 11] = *b"PGCOPY\n\xff\r\n\0";

/// Takes the output of `COPY … TO STDOUT (FORMAT binary)` apart, and stops behind it.
pub struct Rows<'a> {
    input: &'a mut dyn BufRead,
    columns: usize,
    /// The row that did not fit into the last group.
    next: Vec<u8>,
    done: bool,
}

fn short(e: io::Error) -> crate::Error {
    match e.kind() {
        io::ErrorKind::UnexpectedEof => err!(Connection, "the rows have ended too early"),
        _ => e.into(),
    }
}

impl<'a> Rows<'a> {
    pub fn new(input: &'a mut dyn BufRead, columns: usize) -> Result<Self> {
        let mut head = [0; 19];
        input.read_exact(&mut head).map_err(short)?;
        // No flags, and nothing more in the header.
        if head[..11] != SIGNATURE || head[11..] != [0; 8] {
            bail!(Other, "PostgreSQL has sent something else than rows");
        }
        Ok(Self {
            input,
            columns,
            next: Vec::new(),
            done: false,
        })
    }

    /// Reads a row into `next`. There is none if this returns false.
    fn row(&mut self) -> Result<bool> {
        let mut number = [0; 2];
        self.input.read_exact(&mut number).map_err(short)?;
        self.next.clear();
        match i16::from_be_bytes(number) {
            -1 => {
                self.done = true;
                return Ok(false);
            }
            n if n as usize == self.columns => {}
            n => bail!(Other, "PostgreSQL has sent a row with {n} columns"),
        }
        for _ in 0..self.columns {
            let mut size = [0; 4];
            self.input.read_exact(&mut size).map_err(short)?;
            self.next.extend(size);
            let size = i32::from_be_bytes(size).max(0) as u64;
            let mut value = (&mut *self.input).take(size);
            if value.read_to_end(&mut self.next)? as u64 != size {
                bail!(Connection, "the rows have ended too early");
            }
        }
        Ok(true)
    }

    /// The next rows, as many as belong into a group.
    fn group(&mut self) -> Result<Option<Raw>> {
        let mut raw = Raw {
            rows: 0,
            columns: vec![Vec::new(); self.columns],
        };
        let mut size = 0;
        loop {
            if self.next.is_empty() && (self.done || !self.row()?) {
                break;
            }
            size += self.next.len();
            if raw.rows > 0 && size > BYTES || raw.rows as usize == ROWS {
                return Ok(Some(raw));
            }
            let mut rest = &self.next[..];
            for column in &mut raw.columns {
                let (head, _) = rest.split_first_chunk().unwrap_or((&[0; 4], &[]));
                let len = 4 + i32::from_be_bytes(*head).max(0) as usize;
                let (value, left) = rest.split_at(len);
                column.extend_from_slice(value);
                rest = left;
            }
            raw.rows += 1;
            self.next.clear();
            if self.columns == 0 {
                // It looks the same as no row.
                continue;
            }
        }
        Ok((raw.rows > 0).then_some(raw))
    }
}

impl Iterator for Rows<'_> {
    type Item = Result<Raw>;

    fn next(&mut self) -> Option<Self::Item> {
        self.group().transpose()
    }
}

/// The input for `COPY … FROM STDIN (FORMAT binary)`.
pub fn binary(columns: &[Values], rows: usize) -> Vec<u8> {
    let size: usize = columns.iter().map(Values::size).sum();
    let mut out = Vec::with_capacity(size + 2 * rows + 21);
    out.extend(SIGNATURE);
    out.extend([0; 8]);
    let mut columns: Vec<_> = columns.iter().map(Values::iter).collect();
    for _ in 0..rows {
        out.extend((columns.len() as i16).to_be_bytes());
        for column in &mut columns {
            field(&mut out, column.next().flatten());
        }
    }
    out.extend((-1i16).to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::values::{self, Kind, Type};

    #[test]
    fn rows_and_columns() {
        let types = [Type {
            oid: 17,
            schema: "pg_catalog".into(),
            name: "bytea".into(),
            kind: Kind::Bytes,
        }];
        let values = |list: &[Option<&[u8]>]| {
            let mut out = Vec::new();
            values::write(&mut out, &types, 0, list).unwrap();
            let reader = values::Reader {
                types: &types,
                oids: &[17],
                limit: 1000,
            };
            let mut input = crate::archive::pack::Input(&out);
            reader.read(&mut input, 0, list.len()).unwrap()
        };
        let columns = [
            values(&[Some(b"a"), None, Some(b"")]),
            values(&[Some(b"\xff\xff\xff\xff"), Some(b"x\r\n"), None]),
        ];
        let mut data = binary(&columns, 3);
        data.extend(b"more");
        let mut input = &data[..];
        let groups: Vec<Raw> = Rows::new(&mut input, 2)
            .unwrap()
            .collect::<Result<_>>()
            .unwrap();
        assert_eq!(input, b"more");
        let [raw] = &groups[..] else {
            panic!("{}", groups.len())
        };
        assert_eq!(raw.rows, 3);
        for (raw, values) in raw.columns.iter().zip(&columns) {
            let back = values::fields(raw, 3).unwrap();
            assert!(back.into_iter().eq(values.iter()));
        }
        for cut in 0..data.len() - 4 {
            let mut input = &data[..cut];
            let read = Rows::new(&mut input, 2).and_then(|rows| rows.collect::<Result<Vec<_>>>());
            assert!(read.is_err(), "{cut}");
        }
        // Rows of a table without columns.
        let data = binary(&[], 5);
        let mut input = &data[..];
        let rows = Rows::new(&mut input, 0).unwrap().next().unwrap().unwrap();
        assert_eq!(rows.rows, 5);
    }
}
