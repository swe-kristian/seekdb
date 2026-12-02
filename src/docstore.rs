// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! Columnar document store. Each schema field is a column; rows are grouped
//! into blocks of [`ROWS_PER_BLOCK`] records, and each block is compressed
//! with the LZ77 codec from [`crate::codec`]. A presence bitset per column
//! marks absent values so that partial documents cost one bit. Stored fields
//! are the original (un-analyzed) values, which is what highlighting needs.
//!
//! Layout: `varint rows | varint columns | per column: str name, u8 kind,
//!          presence bitset, varint block_count, per block: varint len + bytes`

use crate::bitset::BitSet;
use crate::codec::{compress, decompress, put_str, put_varint, read_str, read_varint};
use crate::error::{Ctx, Result};
use crate::schema::Schema;
use serde_json::Value;

pub const ROWS_PER_BLOCK: u32 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnKind {
    Text,
    Number,
    Json,
}

impl ColumnKind {
    fn tag(self) -> u8 {
        match self {
            ColumnKind::Text => 0,
            ColumnKind::Number => 1,
            ColumnKind::Json => 2,
        }
    }

    fn from_tag(tag: u8, ctx: &Ctx<'_>) -> Result<ColumnKind> {
        match tag {
            0 => Ok(ColumnKind::Text),
            1 => Ok(ColumnKind::Number),
            2 => Ok(ColumnKind::Json),
            _ => Err(ctx.corrupt("unknown column kind")),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ColumnWriter {
    pub name: String,
    pub kind: ColumnKind,
    pub records: Vec<Option<Vec<u8>>>,
}

impl ColumnWriter {
    pub fn new(name: &str, kind: ColumnKind) -> Self {
        ColumnWriter {
            name: name.to_string(),
            kind,
            records: Vec::new(),
        }
    }

    pub fn push_text(&mut self, value: Option<&str>) {
        self.records.push(value.map(|s| s.as_bytes().to_vec()));
    }

    pub fn push_number(&mut self, value: Option<f64>) {
        self.records.push(value.map(|v| v.to_le_bytes().to_vec()));
    }

    pub fn push_json(&mut self, value: &Value) {
        let text = value.to_string();
        self.records.push(if text == "{}" {
            None
        } else {
            Some(text.into_bytes())
        });
    }

    pub fn push_raw(&mut self, record: Option<Vec<u8>>) {
        self.records.push(record);
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DocStoreWriter {
    pub columns: Vec<ColumnWriter>,
    pub rows: u32,
}

impl DocStoreWriter {
    pub fn for_schema(schema: &Schema) -> Self {
        let mut columns: Vec<ColumnWriter> = schema
            .text_fields
            .iter()
            .map(|f| ColumnWriter::new(&f.name, ColumnKind::Text))
            .collect();
        columns.extend(
            schema
                .numeric_fields
                .iter()
                .map(|n| ColumnWriter::new(n, ColumnKind::Number)),
        );
        columns.push(ColumnWriter::new("$extra", ColumnKind::Json));
        DocStoreWriter { columns, rows: 0 }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_varint(&mut out, u64::from(self.rows));
        put_varint(&mut out, self.columns.len() as u64);
        for column in &self.columns {
            put_str(&mut out, &column.name);
            out.push(column.kind.tag());
            let mut present = BitSet::with_len(column.records.len());
            for (i, r) in column.records.iter().enumerate() {
                if r.is_some() {
                    present.set(i);
                }
            }
            present.encode(&mut out);
            let blocks: Vec<&[Option<Vec<u8>>]> =
                column.records.chunks(ROWS_PER_BLOCK as usize).collect();
            put_varint(&mut out, blocks.len() as u64);
            for block in blocks {
                let mut flat = Vec::new();
                for record in block.iter().flatten() {
                    put_varint(&mut flat, record.len() as u64);
                    flat.extend_from_slice(record);
                }
                let packed = compress(&flat);
                put_varint(&mut out, packed.len() as u64);
                out.extend_from_slice(&packed);
            }
        }
        out
    }
}

#[derive(Clone, Debug)]
struct BlockMeta {
    offset: usize,
    len: usize,
}

#[derive(Clone, Debug)]
pub struct ColumnMeta {
    pub name: String,
    pub kind: ColumnKind,
    present: BitSet,
    blocks: Vec<BlockMeta>,
}

#[derive(Clone, Debug)]
pub struct DocStore {
    pub rows: u32,
    /// Offset of the store blob inside the segment buffer; block offsets are relative to it.
    base: usize,
    columns: Vec<ColumnMeta>,
}

impl DocStore {
    pub fn decode(bytes: &[u8], pos: &mut usize, base: usize, ctx: &Ctx<'_>) -> Result<DocStore> {
        let rows = read_varint(bytes, pos, ctx)? as u32;
        let column_count = read_varint(bytes, pos, ctx)? as usize;
        let mut columns = Vec::with_capacity(column_count);
        for _ in 0..column_count {
            let name = read_str(bytes, pos, ctx)?.to_string();
            let tag = *bytes.get(*pos).ok_or_else(|| ctx.truncate())?;
            *pos += 1;
            let kind = ColumnKind::from_tag(tag, ctx)?;
            let present = BitSet::decode(bytes, pos, ctx)?;
            let block_count = read_varint(bytes, pos, ctx)? as usize;
            let mut blocks = Vec::with_capacity(block_count);
            for _ in 0..block_count {
                let len = read_varint(bytes, pos, ctx)? as usize;
                let end = pos.checked_add(len).ok_or_else(|| ctx.truncate())?;
                if end > bytes.len() {
                    return Err(ctx.truncate());
                }
                blocks.push(BlockMeta { offset: *pos, len });
                *pos = end;
            }
            columns.push(ColumnMeta {
                name,
                kind,
                present,
                blocks,
            });
        }
        Ok(DocStore {
            rows,
            base,
            columns,
        })
    }

    pub fn column_names(&self) -> Vec<&str> {
        self.columns.iter().map(|c| c.name.as_str()).collect()
    }

    /// Returns the raw record for `(column, row)`, decompressing the row's block.
    pub fn record(
        &self,
        bytes: &[u8],
        column: usize,
        row: u32,
        ctx: &Ctx<'_>,
    ) -> Result<Option<Vec<u8>>> {
        let meta = self
            .columns
            .get(column)
            .ok_or_else(|| ctx.corrupt("column index out of range"))?;
        if row >= self.rows || !meta.present.get(row as usize) {
            return Ok(None);
        }
        let block_index = row / ROWS_PER_BLOCK;
        let block = meta
            .blocks
            .get(block_index as usize)
            .ok_or_else(|| ctx.corrupt("missing docstore block"))?;
        let packed = bytes
            .get(self.base + block.offset..self.base + block.offset + block.len)
            .ok_or_else(|| ctx.truncate())?;
        let (flat, start, end) =
            decompress_record(packed, row - block_index * ROWS_PER_BLOCK, ctx)?;
        Ok(Some(flat[start..end].to_vec()))
    }

    /// Returns every record of a column as owned bytes, decoding each block once.
    pub fn column_records(
        &self,
        bytes: &[u8],
        column: usize,
        ctx: &Ctx<'_>,
    ) -> Result<Vec<Option<Vec<u8>>>> {
        let meta = self
            .columns
            .get(column)
            .ok_or_else(|| ctx.corrupt("column index out of range"))?;
        let mut out: Vec<Option<Vec<u8>>> = vec![None; self.rows as usize];
        for (bi, block) in meta.blocks.iter().enumerate() {
            let packed = bytes
                .get(self.base + block.offset..self.base + block.offset + block.len)
                .ok_or_else(|| ctx.truncate())?;
            let flat = decompress(packed).map_err(|e| match e {
                crate::error::SeekError::Corrupt { reason, .. } => ctx.corrupt(reason),
                other => other,
            })?;
            let first_row = (bi as u32) * ROWS_PER_BLOCK;
            let mut pos = 0;
            for row in first_row..(first_row + ROWS_PER_BLOCK).min(self.rows) {
                if !meta.present.get(row as usize) {
                    continue;
                }
                let len = read_varint(&flat, &mut pos, ctx)? as usize;
                let end = pos + len;
                let slice = flat.get(pos..end).ok_or_else(|| ctx.truncate())?;
                out[row as usize] = Some(slice.to_vec());
                pos = end;
            }
        }
        Ok(out)
    }

    /// Rebuilds the stored document as JSON (`id` plus every present column).
    pub fn document(&self, bytes: &[u8], row: u32, doc_id: u32) -> Result<Value> {
        let ctx = Ctx { path: "docstore" };
        let mut obj = serde_json::Map::new();
        obj.insert("id".to_string(), Value::from(doc_id));
        for (ci, meta) in self.columns.iter().enumerate() {
            let Some(record) = self.record(bytes, ci, row, &ctx)? else {
                continue;
            };
            let value = match meta.kind {
                ColumnKind::Text => Value::String(
                    String::from_utf8(record)
                        .map_err(|_| ctx.corrupt("stored text is not UTF-8"))?,
                ),
                ColumnKind::Number => {
                    let mut buf = [0u8; 8];
                    buf.copy_from_slice(&record);
                    serde_json::Number::from_f64(f64::from_le_bytes(buf))
                        .map(Value::Number)
                        .unwrap_or(Value::Null)
                }
                ColumnKind::Json => serde_json::from_slice(&record)
                    .map_err(|e| ctx.corrupt(format!("stored json is invalid: {e}")))?,
            };
            if meta.name == "$extra" {
                if let Value::Object(extra) = value {
                    for (k, v) in extra {
                        obj.insert(k, v);
                    }
                }
            } else {
                obj.insert(meta.name.clone(), value);
            }
        }
        Ok(Value::Object(obj))
    }
}

fn decompress_record(
    packed: &[u8],
    row_in_block: u32,
    ctx: &Ctx<'_>,
) -> Result<(Vec<u8>, usize, usize)> {
    let flat = decompress(packed).map_err(|e| match e {
        crate::error::SeekError::Corrupt { reason, .. } => ctx.corrupt(reason),
        other => other,
    })?;
    let mut pos = 0;
    for _ in 0..row_in_block {
        let len = read_varint(&flat, &mut pos, ctx)? as usize;
        pos += len;
    }
    let len = read_varint(&flat, &mut pos, ctx)? as usize;
    let end = pos + len;
    if end > flat.len() {
        return Err(ctx.corrupt("docstore record overruns block"));
    }
    Ok((flat, pos, end))
}
