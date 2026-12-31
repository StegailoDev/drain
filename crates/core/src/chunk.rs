//! Cuts a stream into pieces at positions that depend on its contents (gear hash,
//! FastCDC-style normalized chunking), so that an insertion changes only the pieces
//! around it. The same code as in dsync.
//!
//! Nothing here may change: other positions would make all stored pieces useless.

const fn gear_table() -> [u64; 256] {
    let mut table = [0u64; 256];
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut i = 0;
    while i < 256 {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        table[i] = z ^ (z >> 31);
        i += 1;
    }
    table
}

static GEAR: [u64; 256] = gear_table();

pub struct Chunker {
    min: usize,
    avg: usize,
    max: usize,
    mask_s: u64,
    mask_l: u64,
    hash: u64,
    len: usize,
}

impl Chunker {
    /// Pieces of 2^`bits` bytes on average, at least a quarter and at most eight
    /// times of that.
    pub fn new(bits: u32) -> Self {
        let avg = 1usize << bits;
        Self {
            min: avg / 4,
            avg,
            max: avg * 8,
            mask_s: !0u64 << (64 - (bits + 1)),
            mask_l: !0u64 << (64 - (bits - 1)),
            hash: 0,
            len: 0,
        }
    }

    /// Scans `data` for the end of the current piece. Returns the number of
    /// bytes of `data` that complete it, or `None` when every byte belongs to
    /// the still-open piece.
    pub fn next_cut(&mut self, data: &[u8]) -> Option<usize> {
        let mut i = 0;
        // The gear hash only depends on the last 64 bytes, so the head of a
        // piece that cannot hold a boundary is skipped without hashing.
        let skip_to = self.min.saturating_sub(64);
        if self.len < skip_to {
            let n = (skip_to - self.len).min(data.len());
            self.len += n;
            i = n;
        }
        while i < data.len() {
            let (until, mask) = if self.len + 1 < self.min {
                (self.min - 1, None)
            } else if self.len + 1 < self.avg {
                (self.avg - 1, Some(self.mask_s))
            } else {
                (self.max, Some(self.mask_l))
            };
            let part = &data[i..data.len().min(i + until - self.len)];
            let mut hash = self.hash;
            let mut roll = |b: &u8| {
                hash = (hash << 1).wrapping_add(GEAR[*b as usize]);
                hash
            };
            let found = match mask {
                None => {
                    part.iter().for_each(|b| {
                        roll(b);
                    });
                    None
                }
                Some(mask) => part.iter().position(|b| roll(b) & mask == 0),
            };
            let n = found.map_or(part.len(), |at| at + 1);
            self.hash = hash;
            self.len += n;
            i += n;
            if found.is_some() || self.len >= self.max {
                self.reset();
                return Some(i);
            }
        }
        None
    }

    /// The next byte begins a new stream.
    pub fn reset(&mut self) {
        self.hash = 0;
        self.len = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn cuts(data: &[u8], step: usize) -> Vec<blake3::Hash> {
        let mut chunker = Chunker::new(13);
        let mut open = Vec::new();
        let mut out = Vec::new();
        for mut data in data.chunks(step) {
            while let Some(n) = chunker.next_cut(data) {
                open.extend(&data[..n]);
                out.push(blake3::hash(&open));
                open.clear();
                data = &data[n..];
            }
            open.extend(data);
        }
        out
    }

    #[test]
    fn insertions_change_little() {
        let mut s = 7u64;
        let mut data: Vec<u8> = Vec::new();
        for _ in 0..1 << 20 {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            data.push(s as u8);
        }
        let old = cuts(&data, 1 << 20);
        assert_eq!(old, cuts(&data, 777));
        // If this fails, backups that people have lose their pieces.
        assert_eq!(old.len(), 108);
        data.splice(300_000..300_000, *b"inserted");
        let known: HashSet<_> = old.iter().collect();
        let new = cuts(&data, 4096);
        assert!(new.iter().filter(|h| !known.contains(h)).count() <= 3);
    }
}
