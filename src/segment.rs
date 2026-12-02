// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! Segments. A [`SegmentData`] is a fully built, owned segment (produced by
//! the RAM buffer or by a merge); `encode` serializes it, and [`Segment`]
//! reads the encoded form from either owned bytes or a read-only memory map.
//! Postings reference documents by segment-local id; `doc_ids` maps local ids
//! to stable global document ids.
//!
//! File layout (all integers varint unless noted):
//! `magic | doc_count | doc id deltas | text fields | numeric fields |
//!  docstore blob (varint len + bytes) | f32 fnv checksum of everything above`
//! Text field: `name | f32 boost | f32 avg_len | lengths[doc_count] |
//!  dictionary blob | postings blob`
//! Numeric field: `name | n | f64 values[n] (sorted) | local doc ids[n]`

use crate::bm25::{Bm25, FieldStats};
use crate::codec::{
    fnv1a, put_bytes, put_f32, put_f64, put_str, put_varint, read_bytes, read_f32, read_f64,
    read_str, read_varint,
};
use crate::dictionary::{decode_dictionary, encode_dictionary, TermEntry};
use crate::docstore::{DocStore, DocStoreWriter};
use crate::error::{Ctx, Result, SeekError};
use crate::postings::{encode_postings, Posting, PostingsCursor};
use serde_json::Value;
use std::ops::{Deref, Range};
use std::path::Path;

const MAGIC: &[u8; 8] = b"SKDBSEG1";

/// Postings are raw while a segment is being built or merged and encoded
/// (with BM25 block maxima) once `SegmentData::finalize` has run.
#[derive(Clone, Debug, PartialEq)]
pub enum Postings {
    Raw(Vec<Posting>),
    Encoded(Vec<u8>),
}

impl Postings {
    pub fn as_encoded(&self) -> &[u8] {
        match self {
            Postings::Encoded(b) => b,
            Postings::Raw(_) => &[],
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TermData {
    pub term: String,
    pub doc_freq: u32,
    pub max_score: f32,
    pub postings: Postings,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextFieldData {
    pub name: String,
    pub boost: f32,
    pub lengths: Vec<u32>,
    pub stats: FieldStats,
    pub terms: Vec<TermData>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NumericFieldData {
    pub name: String,
    pub entries: Vec<(f64, u32)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SegmentData {
    pub doc_ids: Vec<u32>,
    pub text: Vec<TextFieldData>,
    pub numeric: Vec<NumericFieldData>,
    pub store: DocStoreWriter,
}

impl SegmentData {
    pub fn empty(schema: &crate::schema::Schema) -> Self {
        SegmentData {
            doc_ids: Vec::new(),
            text: schema
                .text_fields
                .iter()
                .map(|f| TextFieldData {
                    name: f.name.clone(),
                    boost: f.boost,
                    lengths: Vec::new(),
                    stats: FieldStats::new(0, 0),
                    terms: Vec::new(),
                })
                .collect(),
            numeric: schema
                .numeric_fields
                .iter()
                .map(|n| NumericFieldData {
                    name: n.clone(),
                    entries: Vec::new(),
                })
                .collect(),
            store: DocStoreWriter::for_schema(schema),
        }
    }

    pub fn doc_count(&self) -> u32 {
        self.doc_ids.len() as u32
    }

    /// Sorts each term's postings by document id, computes BM25 block maxima,
    /// and encodes dictionaries and postings.
    pub fn finalize(mut self, bm25: &Bm25) -> Self {
        let doc_count = self.doc_count();
        for field in &mut self.text {
            field.terms.sort_by(|a, b| a.term.cmp(&b.term));
            let total: u64 = field.lengths.iter().map(|&l| u64::from(l)).sum();
            field.stats = FieldStats::new(doc_count, total);
            for term in &mut field.terms {
                let Postings::Raw(raw) = &term.postings else {
                    continue;
                };
                term.doc_freq = raw.len() as u32;
                let idf = field.stats.idf(bm25, term.doc_freq);
                let scores: Vec<f32> = raw
                    .iter()
                    .map(|p| {
                        let len = field.lengths[p.doc as usize];
                        bm25.score(p.positions.len() as u32, len, field.stats.avg_len, idf)
                    })
                    .collect();
                term.max_score = scores.iter().cloned().fold(0.0f32, f32::max);
                term.postings = Postings::Encoded(encode_postings(raw, &scores));
            }
        }
        for numeric in &mut self.numeric {
            numeric
                .entries
                .sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        }
        self
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        put_varint(&mut out, self.doc_count() as u64);
        let mut prev = 0u32;
        for &id in &self.doc_ids {
            put_varint(&mut out, u64::from(id - prev));
            prev = id;
        }
        put_varint(&mut out, self.text.len() as u64);
        for field in &self.text {
            put_str(&mut out, &field.name);
            put_f32(&mut out, field.boost);
            put_f32(&mut out, field.stats.avg_len);
            let mut lengths = Vec::new();
            for &l in &field.lengths {
                put_varint(&mut lengths, u64::from(l));
            }
            put_bytes(&mut out, &lengths);
            let entries: Vec<TermEntry> = field
                .terms
                .iter()
                .scan(0u64, |offset, t| {
                    let e = TermEntry {
                        term: t.term.clone(),
                        offset: *offset,
                        doc_freq: t.doc_freq,
                        max_score: t.max_score,
                    };
                    *offset += t.postings.as_encoded().len() as u64;
                    Some(e)
                })
                .collect();
            put_bytes(&mut out, &encode_dictionary(&entries));
            let mut postings = Vec::new();
            for t in &field.terms {
                postings.extend_from_slice(t.postings.as_encoded());
            }
            put_bytes(&mut out, &postings);
        }
        put_varint(&mut out, self.numeric.len() as u64);
        for numeric in &self.numeric {
            put_str(&mut out, &numeric.name);
            put_varint(&mut out, numeric.entries.len() as u64);
            for (value, _) in &numeric.entries {
                put_f64(&mut out, *value);
            }
            for (_, doc) in &numeric.entries {
                put_varint(&mut out, u64::from(*doc));
            }
        }
        put_bytes(&mut out, &self.store.encode());
        let checksum = fnv1a(&out);
        out.extend_from_slice(&checksum.to_le_bytes());
        out
    }
}

pub enum Bytes {
    Owned(Vec<u8>),
    Mapped(Mmap),
}

impl Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Bytes::Owned(v) => v,
            Bytes::Mapped(m) => m,
        }
    }
}

impl std::fmt::Debug for Bytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bytes").field("len", &self.len()).finish()
    }
}

/// Read-only memory map of a segment file. The mapping is private and the
/// kernel may share pages with the page cache, so opening a segment twice
/// costs no extra resident memory beyond the dictionary.
pub struct Mmap {
    ptr: *mut u8,
    len: usize,
}

unsafe impl Send for Mmap {}
unsafe impl Sync for Mmap {}

impl Mmap {
    pub fn open(path: &Path) -> Result<Mmap> {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let display = path.display().to_string();
        let c_path = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| SeekError::corrupt(display.clone(), "path contains a NUL byte"))?;
        // SAFETY: a NUL-terminated path is passed to open; the fd is closed on every path.
        let fd = unsafe { libc::open(c_path.as_ptr(), libc::O_RDONLY) };
        if fd < 0 {
            return Err(SeekError::io(display, std::io::Error::last_os_error()));
        }
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: fd is valid; stat points to a valid, zeroed struct.
        let rc = unsafe { libc::fstat(fd, &mut stat) };
        if rc != 0 {
            let e = std::io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(SeekError::io(display, e));
        }
        let len = stat.st_size as usize;
        if len == 0 {
            unsafe { libc::close(fd) };
            return Err(SeekError::corrupt(display, "segment file is empty"));
        }
        // SAFETY: PROT_READ with a valid fd and length; MAP_PRIVATE makes writes impossible.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                fd,
                0,
            )
        };
        unsafe { libc::close(fd) };
        if ptr == libc::MAP_FAILED {
            return Err(SeekError::Mmap {
                path: display,
                source: std::io::Error::last_os_error(),
            });
        }
        Ok(Mmap {
            ptr: ptr as *mut u8,
            len,
        })
    }
}

impl Deref for Mmap {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        // SAFETY: ptr and len describe a valid mapping that outlives self (see Drop).
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

impl Drop for Mmap {
    fn drop(&mut self) {
        // SAFETY: the mapping was created with mmap and is unmapped exactly once.
        unsafe {
            libc::munmap(self.ptr as *mut libc::c_void, self.len);
        }
    }
}

impl std::fmt::Debug for Mmap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mmap").field("len", &self.len).finish()
    }
}

#[derive(Clone, Debug)]
pub struct FieldSegment {
    pub name: String,
    pub boost: f32,
    pub stats: FieldStats,
    pub terms: Vec<TermEntry>,
    pub postings: Range<usize>,
    pub lengths: Vec<u32>,
}

#[derive(Clone, Debug)]
pub struct NumericSegment {
    pub name: String,
    pub values: Vec<f64>,
    pub docs: Vec<u32>,
}

#[derive(Debug)]
pub struct Segment {
    pub bytes: Bytes,
    pub name: String,
    pub doc_ids: Vec<u32>,
    pub text: Vec<FieldSegment>,
    pub numeric: Vec<NumericSegment>,
    pub store: DocStore,
}

impl Segment {
    pub fn open(bytes: Bytes, name: &str) -> Result<Segment> {
        let ctx = Ctx { path: name };
        let data: &[u8] = &bytes;
        if data.len() < MAGIC.len() + 4 {
            return Err(ctx.truncate());
        }
        if &data[..MAGIC.len()] != MAGIC {
            return Err(ctx.corrupt("bad segment magic"));
        }
        let body_end = data.len() - 4;
        let mut expected = [0u8; 4];
        expected.copy_from_slice(&data[body_end..]);
        if u32::from_le_bytes(expected) != fnv1a(&data[..body_end]) {
            return Err(ctx.corrupt("checksum mismatch"));
        }
        let mut pos = MAGIC.len();
        let doc_count = read_varint(data, &mut pos, &ctx)? as u32;
        let mut doc_ids = Vec::with_capacity(doc_count as usize);
        let mut prev = 0u32;
        for _ in 0..doc_count {
            prev += read_varint(data, &mut pos, &ctx)? as u32;
            doc_ids.push(prev);
        }
        let field_count = read_varint(data, &mut pos, &ctx)? as usize;
        let mut text = Vec::with_capacity(field_count);
        for _ in 0..field_count {
            let name = read_str(data, &mut pos, &ctx)?.to_string();
            let boost = read_f32(data, &mut pos, &ctx)?;
            let avg_len = read_f32(data, &mut pos, &ctx)?;
            let lengths_blob = read_bytes(data, &mut pos, &ctx)?;
            let mut lpos = 0;
            let mut lengths = Vec::with_capacity(doc_count as usize);
            for _ in 0..doc_count {
                lengths.push(read_varint(lengths_blob, &mut lpos, &ctx)? as u32);
            }
            let dict_blob = read_bytes(data, &mut pos, &ctx)?;
            let terms = decode_dictionary(dict_blob, &name)?;
            let postings = read_bytes(data, &mut pos, &ctx)?;
            let start = postings.as_ptr() as usize - data.as_ptr() as usize;
            text.push(FieldSegment {
                name,
                boost,
                stats: FieldStats { doc_count, avg_len },
                terms,
                postings: start..start + postings.len(),
                lengths,
            });
        }
        let numeric_count = read_varint(data, &mut pos, &ctx)? as usize;
        let mut numeric = Vec::with_capacity(numeric_count);
        for _ in 0..numeric_count {
            let name = read_str(data, &mut pos, &ctx)?.to_string();
            let n = read_varint(data, &mut pos, &ctx)? as usize;
            let mut values = Vec::with_capacity(n);
            for _ in 0..n {
                values.push(read_f64(data, &mut pos, &ctx)?);
            }
            let mut docs = Vec::with_capacity(n);
            for _ in 0..n {
                docs.push(read_varint(data, &mut pos, &ctx)? as u32);
            }
            numeric.push(NumericSegment { name, values, docs });
        }
        let store_blob = read_bytes(data, &mut pos, &ctx)?;
        let store_base = store_blob.as_ptr() as usize - data.as_ptr() as usize;
        let mut spos = 0;
        let store = DocStore::decode(store_blob, &mut spos, store_base, &ctx)?;
        if spos != store_blob.len() {
            return Err(ctx.corrupt("trailing bytes after docstore"));
        }
        if pos != body_end {
            return Err(ctx.corrupt("trailing bytes after segment body"));
        }
        Ok(Segment {
            bytes,
            name: name.to_string(),
            doc_ids,
            text,
            numeric,
            store,
        })
    }

    pub fn open_file(path: &Path) -> Result<Segment> {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string());
        Segment::open(Bytes::Mapped(Mmap::open(path)?), &name)
    }

    pub fn from_data(data: &SegmentData) -> Result<Segment> {
        Segment::open(Bytes::Owned(data.encode()), "ram-segment")
    }

    pub fn doc_count(&self) -> u32 {
        self.doc_ids.len() as u32
    }

    pub fn id(&self, local: u32) -> u32 {
        self.doc_ids[local as usize]
    }

    /// Global document id to segment-local id.
    pub fn local_of(&self, doc: u32) -> Option<usize> {
        match self.doc_ids.binary_search(&doc) {
            Ok(i) => Some(i),
            Err(_) => None,
        }
    }

    /// First local index whose global id is >= `doc`, for seeks by global id.
    pub fn lower_bound(&self, doc: u32) -> u32 {
        self.doc_ids.partition_point(|&d| d < doc) as u32
    }

    pub fn find_term(&self, field: usize, term: &str) -> Option<usize> {
        let field = self.text.get(field)?;
        field
            .terms
            .binary_search_by(|e| e.term.as_str().cmp(term))
            .ok()
    }

    pub fn postings_at(&self, field: usize, term: usize) -> Result<PostingsCursor<'_>> {
        let field = self
            .text
            .get(field)
            .ok_or_else(|| SeekError::corrupt(&self.name, "field index out of range"))?;
        let entry = field
            .terms
            .get(term)
            .ok_or_else(|| SeekError::corrupt(&self.name, "term index out of range"))?;
        let start = field.postings.start + entry.offset as usize;
        let end = field.postings.end.min(start + entry_len(field, term));
        PostingsCursor::new(&self.bytes[start..end], &self.name)
    }

    pub fn postings(&self, field: usize, term: &str) -> Option<PostingsCursor<'_>> {
        let index = self.find_term(field, term)?;
        self.postings_at(field, index).ok()
    }

    pub fn document(&self, local: u32) -> Result<Value> {
        let ctx = Ctx { path: &self.name };
        if local >= self.doc_count() {
            return Err(ctx.corrupt("document index out of range"));
        }
        self.store.document(&self.bytes, local, self.id(local))
    }

    pub fn text_column(&self, name: &str) -> Option<usize> {
        self.store.column_names().iter().position(|n| *n == name)
    }

    pub fn stored_text(&self, local: u32, column: usize) -> Result<Option<String>> {
        let ctx = Ctx { path: &self.name };
        match self.store.record(&self.bytes, column, local, &ctx)? {
            Some(bytes) => String::from_utf8(bytes)
                .map(Some)
                .map_err(|_| ctx.corrupt("stored text is not UTF-8")),
            None => Ok(None),
        }
    }
}

fn entry_len(field: &FieldSegment, term: usize) -> usize {
    match field.terms.get(term + 1) {
        Some(next) => (next.offset - field.terms[term].offset) as usize,
        None => field.postings.end - (field.postings.start + field.terms[term].offset as usize),
    }
}

/// Decodes all postings of a term; used by merges and tests.
pub fn term_postings(segment: &Segment, field: usize, term: usize) -> Result<Vec<Posting>> {
    segment.postings_at(field, term)?.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::Schema;

    fn sample(schema: &Schema) -> SegmentData {
        let mut data = SegmentData::empty(schema);
        data.doc_ids = vec![10, 11, 12];
        for field in &mut data.text {
            field.lengths = vec![3, 0, 5];
        }
        data.text[0].terms = vec![TermData {
            term: "fox".into(),
            doc_freq: 2,
            max_score: 0.0,
            postings: Postings::Raw(Vec::new()),
        }];
        data.numeric[0].entries = vec![(1999.0, 1), (2005.0, 0), (2005.0, 2)];
        for i in 0..3 {
            data.store.columns[0].push_text(Some(&format!("text {i}")));
            data.store.columns[1].push_number(Some(2000.0 + i as f64));
            data.store.columns[2].push_json(&serde_json::json!({"k": i}));
            data.store.rows += 1;
        }
        data
    }

    #[test]
    fn encode_decode_round_trip_through_ram_and_file() {
        let schema = Schema::new(vec![("title".into(), 1.5)], vec!["year".into()], None).unwrap();
        let mut data = sample(&schema);
        data.text[0].terms[0].postings = Postings::Raw(vec![
            Posting {
                doc: 0,
                positions: vec![1],
            },
            Posting {
                doc: 2,
                positions: vec![0, 2],
            },
        ]);
        let _ = encode_postings(
            &[
                Posting {
                    doc: 0,
                    positions: vec![1],
                },
                Posting {
                    doc: 2,
                    positions: vec![0, 2],
                },
            ],
            &[1.0, 2.0],
        );
        let data = data.finalize(&Bm25::default());
        let segment = Segment::from_data(&data).unwrap();
        assert_eq!(segment.doc_ids, [10, 11, 12]);
        assert_eq!(segment.doc_count(), 3);
        assert_eq!(segment.local_of(11), Some(1));
        assert_eq!(segment.local_of(9), None);
        assert_eq!(segment.lower_bound(12), 2);
        assert_eq!(segment.lower_bound(13), 3);
        let cursor = segment.postings(0, "fox").unwrap();
        assert_eq!(cursor.doc_count(), 2);
        assert!(segment.find_term(0, "dog").is_none());
        let doc: Value = segment.document(2).unwrap();
        assert_eq!(doc["id"], 12);
        assert_eq!(doc["title"], "text 2");
        assert_eq!(doc["year"], 2002.0);
        assert_eq!(doc["k"], 2);
        assert_eq!(
            segment.stored_text(1, 0).unwrap().as_deref(),
            Some("text 1")
        );
        assert_eq!(segment.numeric[0].values, [1999.0, 2005.0, 2005.0]);
        assert_eq!(segment.numeric[0].docs, [1, 0, 2]);

        let dir = std::env::temp_dir().join(format!("seekdb-seg-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("seg_1.dat");
        std::fs::write(&path, data.encode()).unwrap();
        let mapped = Segment::open_file(&path).unwrap();
        assert_eq!(mapped.doc_ids, [10, 11, 12]);
        let mapped_doc = mapped.document(0).unwrap();
        assert_eq!(mapped_doc["title"], "text 0");
        let mut corrupted = data.encode();
        let n = corrupted.len();
        corrupted[n - 1] ^= 0xff;
        assert!(Segment::open(Bytes::Owned(corrupted), "x").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
