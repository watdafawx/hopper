//! Anvil `.mca` region file decomposition into 4×4 spatial chunk tiles for
//! high-ratio zstd compression and fine-grained deduplication.
//!
//! Minecraft `.mca` files hold up to 32×32 (1024) chunks, each zlib/gzip
//! compressed and padded to 4 KiB sectors (~30% dead padding alone). Unpacking
//! each chunk to raw NBT, grouping spatially into 4×4 tiles (16 chunks each),
//! and compressing tiles with zstd-6 shrinks region data to ~59% of raw `.mca`
//! size without needing a trained dictionary, while keeping incremental deltas
//! localized to touched 4×4 tiles.
//!
//! Any `.mca` that is smaller than 8 KiB, malformed, uses an unsupported chunk
//! compression type (e.g. custom/LZ4), or has non-zero timestamps on absent
//! chunks returns `None` from [`parse_to_tiles`] so the caller transparently
//! falls back to raw FastCDC chunking.

use anyhow::{Context as _, bail};
use flate2::Compression;
use flate2::read::{GzDecoder, ZlibDecoder};
use flate2::write::{GzEncoder, ZlibEncoder};
use sha2::{Digest as _, Sha256};
use std::io::{Read, Write};

/// Header magic for a serialized 4×4 tile blob.
pub const TILE_MAGIC: &[u8; 4] = b"HAT1";
const HEADER_LEN: usize = 8192;
const SECTOR: usize = 4096;
/// Safety cap on a single decompressed chunk NBT blob (64 MiB).
const MAX_CHUNK_NBT: u64 = 64 << 20;
/// Compression level when rebuilding `.mca` files on restore (100% bit-exact
/// NBT, fast level 1 so restoring tens of thousands of regions doesn't stall
/// on CPU; oversized chunks still retry at level 9 below).
const RESTORE_ZLIB_LEVEL: u32 = 1;

#[derive(Clone)]
struct ChunkEntry {
    idx: u16,
    timestamp: u32,
    comp_type: u8,
    /// Raw NBT bytes for comp_type 1/2/3, or raw external payload for >= 128.
    payload: Vec<u8>,
}

/// Parses an Anvil `.mca` file into canonical 4×4 spatial tiles (each a byte
/// buffer starting with [`TILE_MAGIC`]). Returns `None` if the file cannot be
/// cleanly decomposed, signalling the caller to fall back to raw chunking.
pub fn parse_to_tiles(mca: &[u8]) -> Option<Vec<Vec<u8>>> {
    if mca.len() < HEADER_LEN {
        return None;
    }
    let locations = &mca[..4096];
    let timestamps = &mca[4096..8192];

    let mut entries: Vec<Option<ChunkEntry>> = vec![None; 1024];
    for i in 0..1024 {
        let loc = u32::from_be_bytes(locations[i * 4..i * 4 + 4].try_into().ok()?);
        let ts = u32::from_be_bytes(timestamps[i * 4..i * 4 + 4].try_into().ok()?);
        let sector_offset = (loc >> 8) as usize;
        let sector_count = (loc & 0xFF) as usize;
        if sector_offset == 0 && sector_count == 0 {
            // Preserve unusual non-zero timestamps on absent chunks via raw fallback.
            if ts != 0 {
                return None;
            }
            continue;
        }
        if sector_offset < 2 || sector_count == 0 {
            return None;
        }
        let byte_offset = sector_offset.checked_mul(SECTOR)?;
        if byte_offset.checked_add(5)? > mca.len() {
            return None;
        }
        let length = u32::from_be_bytes(mca[byte_offset..byte_offset + 4].try_into().ok()?) as usize;
        if length == 0 || byte_offset.checked_add(4)?.checked_add(length)? > mca.len() {
            return None;
        }
        let comp_type = mca[byte_offset + 4];
        let raw_payload = &mca[byte_offset + 5..byte_offset + 4 + length];
        let payload = if comp_type >= 128 {
            // External `.mcc` chunk reference: keep raw payload bytes verbatim.
            raw_payload.to_vec()
        } else {
            match comp_type {
                1 => decompress_gzip(raw_payload)?,
                2 => decompress_zlib(raw_payload)?,
                3 => raw_payload.to_vec(),
                _ => return None,
            }
        };
        entries[i] = Some(ChunkEntry { idx: i as u16, timestamp: ts, comp_type, payload });
    }

    // Group into 4×4 spatial tiles (8×8 grid of tiles across the 32×32 region).
    let mut tiles = Vec::new();
    for tz in 0..8 {
        for tx in 0..8 {
            let mut present: Vec<&ChunkEntry> = Vec::with_capacity(16);
            for dz in 0..4 {
                for dx in 0..4 {
                    let idx = (tz * 4 + dz) * 32 + (tx * 4 + dx);
                    if let Some(ref e) = entries[idx] {
                        present.push(e);
                    }
                }
            }
            if present.is_empty() {
                continue;
            }
            let cap = 6 + present.iter().map(|e| 11 + e.payload.len()).sum::<usize>();
            let mut buf = Vec::with_capacity(cap);
            buf.extend_from_slice(TILE_MAGIC);
            buf.extend_from_slice(&(present.len() as u16).to_be_bytes());
            for e in present {
                buf.extend_from_slice(&e.idx.to_be_bytes());
                buf.extend_from_slice(&e.timestamp.to_be_bytes());
                buf.push(e.comp_type);
                buf.extend_from_slice(&(e.payload.len() as u32).to_be_bytes());
                buf.extend_from_slice(&e.payload);
            }
            tiles.push(buf);
        }
    }
    Some(tiles)
}

fn decompress_zlib(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len().saturating_mul(4));
    let mut dec = ZlibDecoder::new(data).take(MAX_CHUNK_NBT + 1);
    dec.read_to_end(&mut out).ok()?;
    (out.len() as u64 <= MAX_CHUNK_NBT).then_some(out)
}

fn decompress_gzip(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len().saturating_mul(4));
    let mut dec = GzDecoder::new(data).take(MAX_CHUNK_NBT + 1);
    dec.read_to_end(&mut out).ok()?;
    (out.len() as u64 <= MAX_CHUNK_NBT).then_some(out)
}

/// Validates a single tile's framing and chunk records (for backup verify).
pub fn validate_tile(tile: &[u8]) -> anyhow::Result<()> {
    let _ = parse_tile(tile)?;
    Ok(())
}

fn parse_tile(tile: &[u8]) -> anyhow::Result<Vec<ChunkEntry>> {
    if tile.len() < 6 || &tile[..4] != TILE_MAGIC {
        bail!("corrupt Anvil tile header");
    }
    let count = u16::from_be_bytes([tile[4], tile[5]]) as usize;
    if count == 0 || count > 16 {
        bail!("invalid Anvil tile chunk count ({count})");
    }
    let mut pos = 6;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if pos + 11 > tile.len() {
            bail!("truncated Anvil tile record");
        }
        let idx = u16::from_be_bytes([tile[pos], tile[pos + 1]]);
        if idx >= 1024 {
            bail!("Anvil chunk index out of range ({idx})");
        }
        let timestamp = u32::from_be_bytes(tile[pos + 2..pos + 6].try_into().unwrap());
        let comp_type = tile[pos + 6];
        let payload_len = u32::from_be_bytes(tile[pos + 7..pos + 11].try_into().unwrap()) as usize;
        pos += 11;
        if pos + payload_len > tile.len() {
            bail!("truncated Anvil tile payload");
        }
        let payload = tile[pos..pos + payload_len].to_vec();
        pos += payload_len;
        out.push(ChunkEntry { idx, timestamp, comp_type, payload });
    }
    if pos != tile.len() {
        bail!("trailing bytes in Anvil tile");
    }
    Ok(out)
}

/// Rebuilds a valid Anvil `.mca` file from its stored 4×4 tiles.
/// Every chunk's NBT decodes bit-exact identical to the original.
pub fn rebuild_from_tiles(tiles: &[Vec<u8>]) -> anyhow::Result<Vec<u8>> {
    let mut slots: Vec<Option<ChunkEntry>> = vec![None; 1024];
    for t in tiles {
        for entry in parse_tile(t)? {
            let i = entry.idx as usize;
            if slots[i].is_some() {
                bail!("duplicate Anvil chunk index {i}");
            }
            slots[i] = Some(entry);
        }
    }

    let mut locations = [0u8; 4096];
    let mut timestamps = [0u8; 4096];
    let mut body = Vec::new();
    let mut next_sector: u32 = 2;

    for (i, slot) in slots.into_iter().enumerate() {
        let Some(entry) = slot else { continue };
        timestamps[i * 4..i * 4 + 4].copy_from_slice(&entry.timestamp.to_be_bytes());
        let mut compressed = if entry.comp_type >= 128 || entry.comp_type == 3 {
            entry.payload.clone()
        } else {
            compress_chunk(entry.comp_type, &entry.payload, RESTORE_ZLIB_LEVEL)
                .with_context(|| format!("compressing Anvil chunk {i}"))?
        };
        let mut total_len = 1 + compressed.len();
        let mut entry_bytes = 4 + total_len;
        let mut sectors = entry_bytes.div_ceil(SECTOR);
        // Rare edge case: a huge modded chunk barely under 1 MiB at original
        // level might spill to 256 sectors at level 4; retry at max level 9.
        if sectors > 255 && (entry.comp_type == 1 || entry.comp_type == 2) {
            compressed = compress_chunk(entry.comp_type, &entry.payload, 9)
                .with_context(|| format!("compressing oversized Anvil chunk {i} at level 9"))?;
            total_len = 1 + compressed.len();
            entry_bytes = 4 + total_len;
            sectors = entry_bytes.div_ceil(SECTOR);
        }
        if sectors > 255 {
            bail!("Anvil chunk {i} exceeds 255 sectors ({sectors})");
        }
        if next_sector >= (1 << 24) {
            bail!("Anvil region exceeds 24-bit sector limit");
        }
        let loc = (next_sector << 8) | (sectors as u32);
        locations[i * 4..i * 4 + 4].copy_from_slice(&loc.to_be_bytes());
        body.extend_from_slice(&(total_len as u32).to_be_bytes());
        body.push(entry.comp_type);
        body.extend_from_slice(&compressed);
        let pad = sectors * SECTOR - entry_bytes;
        if pad > 0 {
            body.resize(body.len() + pad, 0);
        }
        next_sector += sectors as u32;
    }

    let mut out = Vec::with_capacity(HEADER_LEN + body.len());
    out.extend_from_slice(&locations);
    out.extend_from_slice(&timestamps);
    out.extend_from_slice(&body);
    Ok(out)
}

fn compress_chunk(comp_type: u8, nbt: &[u8], level: u32) -> anyhow::Result<Vec<u8>> {
    match comp_type {
        1 => {
            let mut enc = GzEncoder::new(Vec::with_capacity(nbt.len() / 4), Compression::new(level));
            enc.write_all(nbt)?;
            Ok(enc.finish()?)
        }
        2 => {
            let mut enc = ZlibEncoder::new(Vec::with_capacity(nbt.len() / 4), Compression::new(level));
            enc.write_all(nbt)?;
            Ok(enc.finish()?)
        }
        _ => bail!("unsupported Anvil compression type {comp_type}"),
    }
}

/// Computes the canonical tile SHA-256 hex hashes for an `.mca` file on disk
/// (used by `changes` diffing so a restored `.mca` matches its snapshot even
/// though re-zlibbing changes the raw compressed sector layout).
pub fn tile_hashes(mca: &[u8]) -> Option<Vec<String>> {
    let tiles = parse_to_tiles(mca)?;
    Some(tiles.iter().map(|t| super::chunkstore::hex(&Sha256::digest(t))).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_mca(chunks: &[(usize, u32, u8, &[u8])]) -> Vec<u8> {
        let mut locations = [0u8; 4096];
        let mut timestamps = [0u8; 4096];
        let mut body = Vec::new();
        let mut next_sector: u32 = 2;
        for &(idx, ts, ct, nbt) in chunks {
            timestamps[idx * 4..idx * 4 + 4].copy_from_slice(&ts.to_be_bytes());
            let payload = match ct {
                1 => compress_chunk(1, nbt, 6).unwrap(),
                2 => compress_chunk(2, nbt, 6).unwrap(),
                _ => nbt.to_vec(),
            };
            let total_len = 1 + payload.len();
            let entry_bytes = 4 + total_len;
            let sectors = entry_bytes.div_ceil(SECTOR);
            let loc = (next_sector << 8) | (sectors as u32);
            locations[idx * 4..idx * 4 + 4].copy_from_slice(&loc.to_be_bytes());
            body.extend_from_slice(&(total_len as u32).to_be_bytes());
            body.push(ct);
            body.extend_from_slice(&payload);
            body.resize(body.len() + (sectors * SECTOR - entry_bytes), 0);
            next_sector += sectors as u32;
        }
        let mut out = Vec::with_capacity(HEADER_LEN + body.len());
        out.extend_from_slice(&locations);
        out.extend_from_slice(&timestamps);
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn round_trip_preserves_nbt_timestamps_and_external() {
        let nbt_a = b"chunk-a-nbt-payload-".repeat(200);
        let nbt_b = b"chunk-b-gzip-payload-".repeat(150);
        let nbt_c = b"uncompressed-chunk";
        let ext = b"ext-marker";
        let mca = make_mca(&[
            (0, 1_700_000_001, 2, &nbt_a),
            (1, 1_700_000_002, 1, &nbt_b),
            (500, 1_700_000_003, 3, nbt_c),
            (1023, 1_700_000_004, 130, ext),
        ]);
        let tiles = parse_to_tiles(&mca).expect("valid mca");
        // Chunks 0 and 1 share tile (0,0); 500 and 1023 are in separate tiles.
        assert_eq!(tiles.len(), 3);
        for t in &tiles {
            validate_tile(t).unwrap();
        }
        let rebuilt = rebuild_from_tiles(&tiles).unwrap();
        // Re-parsing rebuilt must produce bit-exact identical tiles and hashes!
        let tiles2 = parse_to_tiles(&rebuilt).expect("valid rebuilt mca");
        assert_eq!(tiles, tiles2);
        assert_eq!(tile_hashes(&mca), tile_hashes(&rebuilt));
    }

    #[test]
    fn empty_and_malformed_mca_handling() {
        // 8 KiB empty region decomposes cleanly to 0 tiles and rebuilds to 8 KiB zeros.
        let empty = vec![0u8; HEADER_LEN];
        let tiles = parse_to_tiles(&empty).unwrap();
        assert!(tiles.is_empty());
        assert_eq!(rebuild_from_tiles(&tiles).unwrap(), empty);
        // Smaller than 8 KiB falls back to raw.
        assert!(parse_to_tiles(&vec![0u8; 100]).is_none());
        // Out-of-bounds sector offset falls back to raw.
        let mut bad = vec![0u8; HEADER_LEN];
        bad[0..4].copy_from_slice(&((50u32 << 8) | 1).to_be_bytes());
        assert!(parse_to_tiles(&bad).is_none());
        // Unknown compression type (e.g. 4 = LZ4) falls back cleanly to raw.
        let lz4 = make_mca(&[(0, 10, 4, b"lz4-bytes")]);
        assert!(parse_to_tiles(&lz4).is_none());
    }
}
