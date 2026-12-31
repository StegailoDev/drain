//! The index of an incremental backup: which pieces make its dumps, and in which
//! pack each of them is.

use crate::catalog::StoredFile;
use crate::error::{Result, bail, err};
use std::collections::HashMap;

const MAGIC: &[u8] = b"drain index 1\n";

pub type Id = [u8; 32];

/// A piece in a pack. It is compressed if it takes less space than its size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Piece {
    /// BLAKE3 of its contents.
    pub id: Id,
    /// Position in [`Index::packs`].
    pub pack: u32,
    pub offset: u32,
    pub stored: u32,
    pub size: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Index {
    /// Who can read the packs, see [`audience`]. Nobody else may be left with a
    /// backup whose older pieces they cannot open.
    pub audience: String,
    pub packs: Vec<StoredFile>,
    /// The pieces of each dump in order.
    pub parts: Vec<Vec<Piece>>,
}

/// Names the public keys without telling them.
pub fn audience(encrypt_to: &[String], password: bool) -> String {
    if password {
        return "password".into();
    }
    if encrypt_to.is_empty() {
        return "everybody".into();
    }
    let mut keys: Vec<_> = encrypt_to.iter().map(String::as_str).collect();
    keys.sort_unstable();
    keys.dedup();
    format!("keys {}", blake3::hash(keys.join(" ").as_bytes()).to_hex())
}

impl Index {
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let count: usize = self.parts.iter().map(Vec::len).sum();
        let mut out = Vec::with_capacity(MAGIC.len() + 100 * self.packs.len() + 48 * count + 64);
        out.extend(MAGIC);
        text(&mut out, &self.audience);
        number(&mut out, self.packs.len());
        for pack in &self.packs {
            text(&mut out, &pack.path);
            text(&mut out, &pack.hash);
            out.extend(pack.size.to_le_bytes());
        }
        number(&mut out, self.parts.len());
        for pieces in &self.parts {
            number(&mut out, pieces.len());
            for p in pieces {
                out.extend(p.id);
                for n in [p.pack, p.offset, p.stored, p.size] {
                    out.extend(n.to_le_bytes());
                }
            }
        }
        Ok(zstd::bulk::compress(&out, 3)?)
    }

    pub fn parse(data: &[u8]) -> Result<Self> {
        let data = zstd::stream::decode_all(data).map_err(crate::codec::broken)?;
        let mut data = Input(&data);
        if data.take(MAGIC.len())? != MAGIC {
            bail!(
                Incompatible,
                "the index of the backup needs another version of drain"
            );
        }
        let audience = data.text()?;
        let mut index = Self {
            audience,
            ..Self::default()
        };
        for _ in 0..data.number()? {
            index.packs.push(StoredFile {
                path: data.text()?,
                hash: data.text()?,
                size: u64::from_le_bytes(data.array()?),
            });
        }
        for _ in 0..data.number()? {
            let count = data.number()? as usize;
            let mut pieces = Vec::with_capacity(count.min(data.0.len() / 48));
            for _ in 0..count {
                let piece = Piece {
                    id: data.array()?,
                    pack: data.number()?,
                    offset: data.number()?,
                    stored: data.number()?,
                    size: data.number()?,
                };
                if piece.pack as usize >= index.packs.len()
                    || piece.stored > piece.size
                    || piece.size > 8 << 20
                {
                    return Err(damaged());
                }
                pieces.push(piece);
            }
            index.parts.push(pieces);
        }
        Ok(index)
    }

    /// Pieces that the next backup need not store again. Packs of which less than half
    /// is still needed do not count, so that they are rewritten and can go.
    pub fn known(&self) -> HashMap<Id, Piece> {
        let mut known: HashMap<Id, Piece> = HashMap::new();
        let mut needed = vec![0u64; self.packs.len()];
        for piece in self.parts.iter().flatten() {
            if known.insert(piece.id, *piece).is_none() {
                needed[piece.pack as usize] += u64::from(piece.stored);
            }
        }
        known.retain(|_, p| {
            let pack = p.pack as usize;
            needed[pack] * 2 >= self.packs[pack].size
        });
        known
    }

    /// Forgets packs that no piece is in.
    pub fn compact(&mut self) {
        let mut used = vec![false; self.packs.len()];
        for piece in self.parts.iter().flatten() {
            used[piece.pack as usize] = true;
        }
        let mut next = 0;
        let new: Vec<u32> = used
            .iter()
            .map(|used| {
                next += u32::from(*used);
                next.saturating_sub(1)
            })
            .collect();
        for piece in self.parts.iter_mut().flatten() {
            piece.pack = new[piece.pack as usize];
        }
        let mut used = used.into_iter();
        self.packs.retain(|_| used.next().unwrap_or(true));
    }
}

fn number(out: &mut Vec<u8>, n: usize) {
    out.extend((n as u32).to_le_bytes());
}

fn text(out: &mut Vec<u8>, s: &str) {
    number(out, s.len());
    out.extend(s.as_bytes());
}

fn damaged() -> crate::Error {
    err!(Corrupt, "the index of the backup is damaged")
}

struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n).ok_or_else(damaged)?;
        self.0 = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?.try_into().map_err(|_| damaged())
    }

    fn number(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn text(&mut self) -> Result<String> {
        let len = self.number()? as usize;
        String::from_utf8(self.take(len)?.to_vec()).map_err(|_| damaged())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index() -> Index {
        let pack = |n: u32, size| StoredFile {
            path: format!("packs/a-20261231T030000Z/{n:05}"),
            size,
            hash: "00".repeat(32),
        };
        let piece = |n: u8, pack, stored| Piece {
            id: [n; 32],
            pack,
            offset: 0,
            stored,
            size: 100,
        };
        Index {
            audience: "everybody".into(),
            packs: vec![pack(1, 100), pack(2, 100), pack(3, 100)],
            parts: vec![
                vec![piece(1, 0, 60), piece(2, 2, 40), piece(1, 0, 60)],
                vec![],
            ],
        }
    }

    #[test]
    fn round_trip() {
        let mut index = index();
        let bytes = index.to_bytes().unwrap();
        assert_eq!(Index::parse(&bytes).unwrap(), index);
        let raw = zstd::stream::decode_all(&bytes[..]).unwrap();
        for cut in [0, 5, 20, raw.len() - 1] {
            let bytes = zstd::bulk::compress(&raw[..cut], 3).unwrap();
            assert!(Index::parse(&bytes).is_err(), "{cut}");
        }
        let known = index.known();
        assert!(known.contains_key(&[1; 32]) && !known.contains_key(&[2; 32]));
        index.compact();
        assert_eq!(index.packs.len(), 2);
        assert_eq!(index.parts[0][1].pack, 1);
        assert!(index.packs[1].path.ends_with("00003"));
    }

    #[test]
    fn audiences() {
        let keys = |keys: &[&str]| {
            audience(
                &keys.iter().map(|k| k.to_string()).collect::<Vec<_>>(),
                false,
            )
        };
        assert_eq!(keys(&["a", "b"]), keys(&["b", "a", "a"]));
        assert_ne!(keys(&["a"]), keys(&["a", "b"]));
        assert_ne!(keys(&[]), audience(&[], true));
    }
}
