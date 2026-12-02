// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! Postings list codec. Document ids are delta-coded with LEB128 varints and
//! split into blocks of [`BLOCK_SIZE`] documents. A skip table in front of the
//! blocks holds, per block, the block offset, the last document id and the
//! maximum BM25 score in that block. The skip table drives both `seek` and the
//! block-max WAND top-k pruning; a seek never decodes more than one block
//! (128 ids) linearly.
//!
//! Layout: `[varint skip_len][skip entries][block 0][block 1]...`
//! Skip entry: `varint offset (relative to block region), varint max_doc, f32 max_score`
//! Block: `doc deltas (n) | freqs (n) | position deltas (sum of freqs)`

use crate::codec::{put_f32, put_varint, read_f32, read_varint};
use crate::error::{Ctx, Result};

pub const BLOCK_SIZE: usize = 128;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Posting {
    pub doc: u32,
    pub positions: Vec<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkipEntry {
    pub offset: u32,
    pub max_doc: u32,
    pub max_score: f32,
}

/// Encodes postings that must be sorted by ascending document id. `scores[i]`
/// is the BM25 score of `postings[i]` before any query boost or coordination
/// factor; the maximum per block becomes the WAND upper bound.
pub fn encode_postings(postings: &[Posting], scores: &[f32]) -> Vec<u8> {
    let mut blocks = Vec::new();
    let mut skip = Vec::with_capacity(postings.len().div_ceil(BLOCK_SIZE));
    for (chunk, chunk_scores) in postings.chunks(BLOCK_SIZE).zip(scores.chunks(BLOCK_SIZE)) {
        skip.push(SkipEntry {
            offset: blocks.len() as u32,
            max_doc: chunk.last().map(|p| p.doc).unwrap_or(0),
            max_score: chunk_scores.iter().cloned().fold(0.0f32, f32::max),
        });
        let mut prev = 0u32;
        for p in chunk {
            put_varint(&mut blocks, u64::from(p.doc - prev));
            prev = p.doc;
        }
        for p in chunk {
            put_varint(&mut blocks, p.positions.len() as u64);
        }
        for p in chunk {
            let mut prev_pos = 0u32;
            for &pos in &p.positions {
                put_varint(&mut blocks, u64::from(pos - prev_pos));
                prev_pos = pos;
            }
        }
    }
    let mut skip_buf = Vec::new();
    for e in &skip {
        put_varint(&mut skip_buf, u64::from(e.offset));
        put_varint(&mut skip_buf, u64::from(e.max_doc));
        put_f32(&mut skip_buf, e.max_score);
    }
    let mut out = Vec::with_capacity(skip_buf.len() + blocks.len() + 8);
    put_varint(&mut out, postings.len() as u64);
    put_varint(&mut out, skip_buf.len() as u64);
    out.extend_from_slice(&skip_buf);
    out.extend_from_slice(&blocks);
    out
}

#[derive(Debug)]
pub struct PostingsCursor<'a> {
    bytes: &'a [u8],
    ctx: Ctx<'a>,
    skip: Vec<SkipEntry>,
    blocks_start: usize,
    doc_count: u32,
    block: usize,
    docs: Vec<u32>,
    freqs: Vec<u32>,
    pos_flat: Vec<u32>,
    pos_offsets: Vec<u32>,
    idx: Option<usize>,
    error: Option<crate::error::SeekError>,
}

impl<'a> PostingsCursor<'a> {
    pub fn new(bytes: &'a [u8], path: &'a str) -> Result<Self> {
        let ctx = Ctx { path };
        let mut pos = 0;
        let doc_count = read_varint(bytes, &mut pos, &ctx)? as u32;
        let skip_len = read_varint(bytes, &mut pos, &ctx)? as usize;
        let skip_end = pos + skip_len;
        if skip_end > bytes.len() {
            return Err(ctx.truncate());
        }
        let mut skip = Vec::new();
        while pos < skip_end {
            let offset = read_varint(bytes, &mut pos, &ctx)? as u32;
            let max_doc = read_varint(bytes, &mut pos, &ctx)? as u32;
            let max_score = read_f32(bytes, &mut pos, &ctx)?;
            skip.push(SkipEntry {
                offset,
                max_doc,
                max_score,
            });
        }
        let mut cursor = PostingsCursor {
            bytes,
            ctx,
            skip,
            blocks_start: skip_end,
            doc_count,
            block: 0,
            docs: Vec::new(),
            freqs: Vec::new(),
            pos_flat: Vec::new(),
            pos_offsets: Vec::new(),
            idx: None,
            error: None,
        };
        if cursor.skip.is_empty() {
            return Ok(cursor);
        }
        if cursor.skip.len() != doc_count.div_ceil(BLOCK_SIZE as u32) as usize {
            return Err(cursor
                .ctx
                .corrupt("skip table does not match document count"));
        }
        cursor.load_block(0)?;
        Ok(cursor)
    }

    fn load_block(&mut self, block: usize) -> Result<()> {
        let entry = match self.skip.get(block) {
            Some(e) => *e,
            None => {
                self.idx = None;
                return Ok(());
            }
        };
        let mut pos = self.blocks_start + entry.offset as usize;
        let n = (self.doc_count as usize)
            .saturating_sub(block * BLOCK_SIZE)
            .min(BLOCK_SIZE);
        if n == 0 {
            return Err(self.ctx.corrupt("empty postings block"));
        }
        let mut docs = Vec::with_capacity(n);
        let mut prev = 0u32;
        for _ in 0..n {
            prev += read_varint(self.bytes, &mut pos, &self.ctx)? as u32;
            docs.push(prev);
        }
        let mut freqs = Vec::with_capacity(n);
        for _ in 0..n {
            freqs.push(read_varint(self.bytes, &mut pos, &self.ctx)? as u32);
        }
        let mut pos_flat = Vec::new();
        let mut pos_offsets = Vec::with_capacity(n + 1);
        pos_offsets.push(0);
        for &freq in &freqs {
            let mut prev_pos = 0u32;
            for _ in 0..freq {
                prev_pos += read_varint(self.bytes, &mut pos, &self.ctx)? as u32;
                pos_flat.push(prev_pos);
            }
            pos_offsets.push(pos_flat.len() as u32);
        }
        self.block = block;
        self.docs = docs;
        self.freqs = freqs;
        self.pos_flat = pos_flat;
        self.pos_offsets = pos_offsets;
        self.idx = Some(0);
        Ok(())
    }

    pub fn doc_count(&self) -> u32 {
        self.doc_count
    }

    pub fn block_count(&self) -> usize {
        self.skip.len()
    }

    /// Current document id (segment-local), or `None` when exhausted.
    pub fn doc(&self) -> Option<u32> {
        self.idx.map(|i| self.docs[i])
    }

    pub fn freq(&self) -> u32 {
        self.idx.map(|i| self.freqs[i]).unwrap_or(0)
    }

    pub fn positions(&self) -> &[u32] {
        match self.idx {
            Some(i) => {
                &self.pos_flat[self.pos_offsets[i] as usize..self.pos_offsets[i + 1] as usize]
            }
            None => &[],
        }
    }

    pub fn advance(&mut self) -> Option<u32> {
        let i = self.idx?;
        if i + 1 < self.docs.len() {
            self.idx = Some(i + 1);
        } else {
            let next_block = self.block + 1;
            if next_block >= self.skip.len() {
                self.idx = None;
            } else if let Err(e) = self.load_block(next_block) {
                self.idx = None;
                self.error = Some(e);
            }
        }
        self.doc()
    }

    /// Moves to the first document with id >= `target`. Returns `None` if no
    /// such document exists. Targets at or before the current doc are no-ops.
    pub fn seek(&mut self, target: u32) -> Option<u32> {
        if let Some(d) = self.doc() {
            if d >= target {
                return Some(d);
            }
        } else if self.skip.is_empty() {
            return None;
        }
        let mut block = self.block;
        while block < self.skip.len() && self.skip[block].max_doc < target {
            block += 1;
        }
        if block >= self.skip.len() {
            self.idx = None;
            return None;
        }
        if block != self.block && self.load_block(block).is_err() {
            self.idx = None;
            return None;
        }
        let start = self.idx.unwrap_or(0);
        let found = self.docs[start..].partition_point(|&d| d < target) + start;
        self.idx = if found < self.docs.len() {
            Some(found)
        } else {
            None
        };
        self.doc()
    }

    /// Largest document id in the current block; WAND advances past it to skip
    /// whole blocks whose maximum score cannot beat the threshold.
    pub fn block_last(&self) -> Option<u32> {
        if self.idx.is_some() {
            self.skip.get(self.block).map(|e| e.max_doc)
        } else {
            None
        }
    }

    /// Upper bound on the score of any document in the current block.
    pub fn block_max(&self) -> f32 {
        if self.idx.is_some() {
            self.skip
                .get(self.block)
                .map(|e| e.max_score)
                .unwrap_or(0.0)
        } else {
            0.0
        }
    }

    /// Decodes every posting; used by merges and tests.
    pub fn to_vec(&mut self) -> Result<Vec<Posting>> {
        let mut out = Vec::with_capacity(self.doc_count as usize);
        while let Some(doc) = self.doc() {
            let positions = self.positions().to_vec();
            out.push(Posting { doc, positions });
            self.advance();
        }
        match self.error.take() {
            Some(e) => Err(e),
            None => Ok(out),
        }
    }
}

/// Loads all postings from `bytes` into memory, sorted by document id.
pub fn decode_all(bytes: &[u8], path: &str) -> Result<Vec<Posting>> {
    PostingsCursor::new(bytes, path)?.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lcg(state: &mut u64) -> u64 {
        *state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        *state >> 33
    }

    fn random_postings(seed: u64, count: usize, max_gap: u32, max_freq: u32) -> Vec<Posting> {
        let mut state = seed;
        let mut doc = 0u32;
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            doc += 1 + (lcg(&mut state) % u64::from(max_gap)) as u32;
            let freq = 1 + (lcg(&mut state) % u64::from(max_freq)) as u32;
            let mut pos = 0u32;
            let positions = (0..freq)
                .map(|_| {
                    pos += 1 + (lcg(&mut state) % 7) as u32;
                    pos
                })
                .collect();
            out.push(Posting { doc, positions });
        }
        out
    }

    fn round_trip(postings: &[Posting]) -> Vec<Posting> {
        let scores: Vec<f32> = (0..postings.len())
            .map(|i| 0.01 + (i % 17) as f32)
            .collect();
        let bytes = encode_postings(postings, &scores);
        decode_all(&bytes, "test").unwrap()
    }

    #[test]
    fn empty_postings() {
        let bytes = encode_postings(&[], &[]);
        assert!(decode_all(&bytes, "test").unwrap().is_empty());
        let mut cursor = PostingsCursor::new(&bytes, "test").unwrap();
        assert_eq!(cursor.doc(), None);
        assert_eq!(cursor.seek(5), None);
        assert_eq!(cursor.advance(), None);
        assert_eq!(cursor.block_max(), 0.0);
    }

    #[test]
    fn round_trip_single_block_and_multiple_blocks() {
        for count in [1usize, 2, 127, 128, 129, 500, 1000] {
            let postings = random_postings(count as u64, count, 5, 3);
            assert_eq!(round_trip(&postings), postings, "count {count}");
        }
    }

    #[test]
    fn fuzz_round_trip_and_seek() {
        for seed in 1..=40u64 {
            let count = 1 + (seed as usize * 37) % 1500;
            let postings = random_postings(
                seed * 7919,
                count,
                1 + (seed % 50) as u32,
                1 + (seed % 4) as u32,
            );
            let scores: Vec<f32> = (0..count)
                .map(|i| ((i * 31 + seed as usize) % 100) as f32 / 7.0)
                .collect();
            let bytes = encode_postings(&postings, &scores);
            let decoded = decode_all(&bytes, "test").unwrap();
            assert_eq!(decoded, postings, "seed {seed}");

            let mut cursor = PostingsCursor::new(&bytes, "test").unwrap();
            assert_eq!(cursor.doc_count() as usize, count);
            let mut expected_block_max = 0.0f32;
            let mut prev = None;
            for (i, p) in postings.iter().enumerate() {
                assert_eq!(cursor.doc(), Some(p.doc), "seed {seed} at {i}");
                assert_eq!(cursor.positions(), p.positions.as_slice());
                assert_eq!(cursor.freq() as usize, p.positions.len());
                expected_block_max = expected_block_max.max(scores[i]);
                if i / BLOCK_SIZE != (i + 1) / BLOCK_SIZE || i + 1 == postings.len() {
                    assert!((cursor.block_max() - expected_block_max).abs() < 1e-6);
                    assert_eq!(cursor.block_last(), Some(p.doc));
                    expected_block_max = 0.0;
                }
                if let Some(d) = prev {
                    assert!(p.doc > d);
                }
                prev = Some(p.doc);
                cursor.advance();
            }
            assert_eq!(cursor.doc(), None);

            for (i, target_doc) in postings.iter().map(|p| p.doc).step_by(7).enumerate() {
                let mut c = PostingsCursor::new(&bytes, "test").unwrap();
                let target = target_doc + if i % 2 == 0 { 0 } else { 1 };
                if i % 3 == 0 {
                    c.seek(postings[i].doc);
                }
                let got = c.seek(target);
                let expected = postings.iter().find(|p| p.doc >= target).map(|p| p.doc);
                assert_eq!(got, expected, "seed {seed} target {target_doc}");
            }
            let mut c = PostingsCursor::new(&bytes, "test").unwrap();
            assert_eq!(c.seek(postings.last().unwrap().doc + 1), None);
            assert_eq!(c.seek(u32::MAX), None);
        }
    }

    #[test]
    fn truncated_input_is_rejected() {
        let postings = random_postings(3, 300, 2, 2);
        let bytes = encode_postings(&postings, &vec![1.0; 300]);
        for cut in [0, 1, 3, bytes.len() / 2, bytes.len() - 1] {
            assert!(decode_all(&bytes[..cut], "test").is_err(), "cut {cut}");
        }
    }

    #[test]
    fn delta_encoding_compacts_dense_ids() {
        let postings: Vec<Posting> = (0..10_000u32)
            .map(|doc| Posting {
                doc,
                positions: vec![doc % 5 + doc / 5 * 5],
            })
            .collect();
        let bytes = encode_postings(&postings, &vec![1.0; 10_000]);
        assert!(bytes.len() < 10_000 * 5, "{}", bytes.len());
    }
}
