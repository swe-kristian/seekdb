// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! Fixed-size bitset used for deletion tombstones (indexed by segment-local
//! document id) and for stored-column presence flags.

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BitSet {
    words: Vec<u64>,
    len: usize,
    set: usize,
}

impl BitSet {
    pub fn with_len(len: usize) -> Self {
        BitSet {
            words: vec![0; len.div_ceil(64)],
            len,
            set: 0,
        }
    }

    pub fn from_sorted(ids: &[u32], len: usize) -> Self {
        let mut bits = BitSet::with_len(len);
        for &id in ids {
            bits.set(id as usize);
        }
        bits
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn count(&self) -> usize {
        self.set
    }

    pub fn get(&self, i: usize) -> bool {
        if i >= self.len {
            return false;
        }
        self.words[i / 64] & (1u64 << (i % 64)) != 0
    }

    pub fn set(&mut self, i: usize) {
        if i >= self.len {
            self.len = i + 1;
            self.words.resize(self.len.div_ceil(64), 0);
        }
        let mask = 1u64 << (i % 64);
        if self.words[i / 64] & mask == 0 {
            self.set += 1;
            self.words[i / 64] |= mask;
        }
    }

    pub fn to_sorted_vec(&self) -> Vec<u32> {
        let mut out = Vec::with_capacity(self.set);
        for (wi, word) in self.words.iter().enumerate() {
            let mut w = *word;
            while w != 0 {
                let bit = w.trailing_zeros();
                out.push((wi * 64 + bit as usize) as u32);
                w &= w - 1;
            }
        }
        out
    }

    pub fn encode(&self, out: &mut Vec<u8>) {
        crate::codec::put_varint(out, self.len as u64);
        for word in &self.words {
            crate::codec::put_varint(out, *word);
        }
    }

    pub fn decode(
        bytes: &[u8],
        pos: &mut usize,
        ctx: &crate::error::Ctx<'_>,
    ) -> crate::error::Result<Self> {
        let len = crate::codec::read_varint(bytes, pos, ctx)? as usize;
        let word_count = len.div_ceil(64);
        let mut words = Vec::with_capacity(word_count);
        let mut set = 0;
        for _ in 0..word_count {
            let w = crate::codec::read_varint(bytes, pos, ctx)?;
            set += w.count_ones() as usize;
            words.push(w);
        }
        Ok(BitSet { words, len, set })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_get_count_and_sorted_round_trip() {
        let mut bits = BitSet::default();
        assert!(!bits.get(0));
        for i in [3u32, 700, 64, 65, 3] {
            bits.set(i as usize);
        }
        assert!(bits.get(64) && bits.get(700) && bits.get(3));
        assert!(!bits.get(4) && !bits.get(701));
        assert_eq!(bits.count(), 4);
        assert_eq!(bits.to_sorted_vec(), [3, 64, 65, 700]);
        let mut buf = Vec::new();
        bits.encode(&mut buf);
        let mut pos = 0;
        let ctx = crate::error::Ctx { path: "t" };
        assert_eq!(BitSet::decode(&buf, &mut pos, &ctx).unwrap(), bits);
        let from = BitSet::from_sorted(&[1, 2, 3], 5);
        assert_eq!(from.count(), 3);
        assert_eq!(from.len(), 5);
    }
}
