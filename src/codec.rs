// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! Byte-level primitives shared by every on-disk structure: LEB128 varints,
//! a 32-bit FNV-1a checksum, and a small LZ77 compressor used by the document
//! store and the term dictionary.

use crate::error::{Ctx, Result};

pub fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

pub fn varint_len(v: u64) -> usize {
    let mut n = 1;
    let mut v = v >> 7;
    while v > 0 {
        n += 1;
        v >>= 7;
    }
    n
}

pub fn read_varint(bytes: &[u8], pos: &mut usize, ctx: &Ctx<'_>) -> Result<u64> {
    let mut result: u64 = 0;
    let mut shift = 0;
    loop {
        let byte = *bytes.get(*pos).ok_or_else(|| ctx.truncate())?;
        *pos += 1;
        if shift >= 63 && byte > 1 {
            return Err(ctx.corrupt("varint exceeds 64 bits"));
        }
        result |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(result);
        }
        shift += 7;
    }
}

pub fn put_f32(out: &mut Vec<u8>, v: f32) {
    out.extend_from_slice(&v.to_le_bytes());
}

pub fn read_f32(bytes: &[u8], pos: &mut usize, ctx: &Ctx<'_>) -> Result<f32> {
    let end = pos.checked_add(4).ok_or_else(|| ctx.truncate())?;
    let slice = bytes.get(*pos..end).ok_or_else(|| ctx.truncate())?;
    *pos = end;
    let mut buf = [0u8; 4];
    buf.copy_from_slice(slice);
    Ok(f32::from_le_bytes(buf))
}

pub fn put_f64(out: &mut Vec<u8>, v: f64) {
    out.extend_from_slice(&v.to_le_bytes());
}

pub fn read_f64(bytes: &[u8], pos: &mut usize, ctx: &Ctx<'_>) -> Result<f64> {
    let end = pos.checked_add(8).ok_or_else(|| ctx.truncate())?;
    let slice = bytes.get(*pos..end).ok_or_else(|| ctx.truncate())?;
    *pos = end;
    let mut buf = [0u8; 8];
    buf.copy_from_slice(slice);
    Ok(f64::from_le_bytes(buf))
}

pub fn put_str(out: &mut Vec<u8>, s: &str) {
    put_varint(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

pub fn read_str<'a>(bytes: &'a [u8], pos: &mut usize, ctx: &Ctx<'_>) -> Result<&'a str> {
    let len = read_varint(bytes, pos, ctx)? as usize;
    let end = pos.checked_add(len).ok_or_else(|| ctx.truncate())?;
    let slice = bytes.get(*pos..end).ok_or_else(|| ctx.truncate())?;
    *pos = end;
    std::str::from_utf8(slice).map_err(|_| ctx.corrupt("string is not valid UTF-8"))
}

pub fn put_bytes(out: &mut Vec<u8>, b: &[u8]) {
    put_varint(out, b.len() as u64);
    out.extend_from_slice(b);
}

pub fn read_bytes<'a>(bytes: &'a [u8], pos: &mut usize, ctx: &Ctx<'_>) -> Result<&'a [u8]> {
    let len = read_varint(bytes, pos, ctx)? as usize;
    let end = pos.checked_add(len).ok_or_else(|| ctx.truncate())?;
    let slice = bytes.get(*pos..end).ok_or_else(|| ctx.truncate())?;
    *pos = end;
    Ok(slice)
}

pub fn fnv1a(data: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for &b in data {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

const RAW: u8 = 0;
const LZ: u8 = 1;
const MIN_MATCH: usize = 4;
const MAX_MATCH: usize = 1 << 14;
const WINDOW: usize = 1 << 16;
const HASH_BITS: u32 = 16;

/// Greedy LZ77 with a 64 KiB window. Output starts with a format byte, then the
/// varint decompressed length, then either raw bytes or a token stream
/// (0x00 literal run, 0x01 match with varint length and distance). Falls back to
/// raw storage when compression does not shrink the input.
pub fn compress(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() / 2 + 8);
    put_varint(&mut out, src.len() as u64);
    let mut table = vec![usize::MAX; 1 << HASH_BITS];
    let mut literal_start = 0;
    let mut i = 0;
    while i + MIN_MATCH <= src.len() {
        let h = hash3(&src[i..]);
        let candidate = table[h];
        table[h] = i;
        let matches = candidate != usize::MAX
            && i - candidate <= WINDOW
            && src[candidate..candidate + 3] == src[i..i + 3];
        if !matches {
            i += 1;
            continue;
        }
        let mut len = 3;
        while i + len < src.len() && len < MAX_MATCH && src[candidate + len] == src[i + len] {
            len += 1;
        }
        if len < MIN_MATCH {
            i += 1;
            continue;
        }
        emit_literals(&mut out, &src[literal_start..i]);
        out.push(0x01);
        put_varint(&mut out, len as u64);
        put_varint(&mut out, (i - candidate) as u64);
        i += len;
        literal_start = i;
    }
    emit_literals(&mut out, &src[literal_start..]);
    if out.len() > src.len() {
        let mut raw = Vec::with_capacity(src.len() + 2);
        raw.push(RAW);
        raw.extend_from_slice(src);
        return raw;
    }
    let mut framed = Vec::with_capacity(out.len() + 1);
    framed.push(LZ);
    framed.extend_from_slice(&out);
    framed
}

fn emit_literals(out: &mut Vec<u8>, literals: &[u8]) {
    if literals.is_empty() {
        return;
    }
    out.push(0x00);
    put_varint(out, literals.len() as u64);
    out.extend_from_slice(literals);
}

pub fn decompress(bytes: &[u8]) -> Result<Vec<u8>> {
    let ctx = Ctx { path: "lz77 block" };
    let (&format, rest) = bytes.split_first().ok_or_else(|| ctx.truncate())?;
    match format {
        RAW => Ok(rest.to_vec()),
        LZ => {
            let mut pos = 0;
            let expected = read_varint(rest, &mut pos, &ctx)? as usize;
            let mut out = Vec::with_capacity(expected.min(1 << 24));
            while pos < rest.len() {
                match rest[pos] {
                    0x00 => {
                        pos += 1;
                        let len = read_varint(rest, &mut pos, &ctx)? as usize;
                        let end = pos.checked_add(len).ok_or_else(|| ctx.truncate())?;
                        let slice = rest.get(pos..end).ok_or_else(|| ctx.truncate())?;
                        out.extend_from_slice(slice);
                        pos = end;
                    }
                    0x01 => {
                        pos += 1;
                        let len = read_varint(rest, &mut pos, &ctx)? as usize;
                        let dist = read_varint(rest, &mut pos, &ctx)? as usize;
                        if dist == 0 || dist > out.len() {
                            return Err(ctx.corrupt("match distance outside window"));
                        }
                        let start = out.len() - dist;
                        for k in 0..len {
                            let b = out[start + k];
                            out.push(b);
                        }
                    }
                    _ => return Err(ctx.corrupt("unknown lz77 token")),
                }
            }
            if out.len() != expected {
                return Err(ctx.corrupt("decompressed length mismatch"));
            }
            Ok(out)
        }
        _ => Err(ctx.corrupt("unknown compression format byte")),
    }
}

fn hash3(b: &[u8]) -> usize {
    let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
    (n.wrapping_mul(0x9E37_79B1) >> (32 - HASH_BITS)) as usize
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

    #[test]
    fn varint_round_trip() {
        for v in [0u64, 1, 127, 128, 300, 1 << 20, u32::MAX as u64, u64::MAX] {
            let mut buf = Vec::new();
            put_varint(&mut buf, v);
            let mut pos = 0;
            let ctx = Ctx { path: "test" };
            assert_eq!(read_varint(&buf, &mut pos, &ctx).unwrap(), v);
            assert_eq!(pos, buf.len());
            assert_eq!(buf.len(), varint_len(v));
        }
    }

    #[test]
    fn varint_truncated_input_is_an_error() {
        let buf = [0x80u8];
        let mut pos = 0;
        let ctx = Ctx { path: "test" };
        assert!(read_varint(&buf, &mut pos, &ctx).is_err());
    }

    #[test]
    fn lz77_round_trip_on_random_and_repetitive_data() {
        let mut state = 42u64;
        let mut rng = lcg(&mut state);
        for _ in 0..20 {
            let len = (rng & 0xffff) as usize;
            let mut data = Vec::with_capacity(len);
            for _ in 0..len {
                rng = lcg(&mut state);
                let repetitive = rng & 0xf == 0;
                let b = if repetitive {
                    b"the quick brown fox "[(rng >> 8) as usize % 20]
                } else {
                    (rng >> 16) as u8
                };
                data.push(b);
            }
            let packed = compress(&data);
            let unpacked = decompress(&packed).unwrap();
            assert_eq!(unpacked, data);
        }
    }

    #[test]
    fn lz77_shrinks_repetitive_text() {
        let text = "the quick brown fox jumps over the lazy dog. ".repeat(200);
        let packed = compress(text.as_bytes());
        assert!(
            packed.len() < text.len() / 4,
            "{} vs {}",
            packed.len(),
            text.len()
        );
        assert_eq!(decompress(&packed).unwrap(), text.as_bytes());
    }

    #[test]
    fn lz77_falls_back_to_raw_for_incompressible_data() {
        let mut state = 7u64;
        let data: Vec<u8> = (0..4096)
            .map(|_| {
                state = lcg(&mut state);
                state as u8
            })
            .collect();
        let packed = compress(&data);
        assert_eq!(packed[0], RAW);
        assert_eq!(decompress(&packed).unwrap(), data);
    }
}
