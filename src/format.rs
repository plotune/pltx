//! Low-level parts of PLTX revision 3: checksummed blocks, Zstandard frames and page codecs.
//! See FORMAT.md for the contract these functions implement.

use std::io::{self, Read};

/// Largest single read the reader will make.
pub(crate) const MAX_READ: usize = 64 << 20;
/// Largest decoded catalog or group index.
pub(crate) const MAX_META: usize = 16 << 20;
/// Size of a footer or commit block, checksum included.
pub(crate) const FOOTER: u64 = 40;
/// Most samples in one page.
pub(crate) const MAX_PAGE: usize = 2048;
/// Size of one decoded CAN record.
pub const CAN_WIDTH: usize = 72;

pub(crate) fn bad(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

pub(crate) fn ensure(ok: bool, msg: &str) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(bad(msg))
    }
}

// The callers check lengths before these are used.
pub(crate) fn u16_at(b: &[u8], p: usize) -> u16 {
    u16::from_le_bytes([b[p], b[p + 1]])
}
pub(crate) fn u32_at(b: &[u8], p: usize) -> u32 {
    u32::from_le_bytes(b[p..p + 4].try_into().unwrap())
}
pub(crate) fn u64_at(b: &[u8], p: usize) -> u64 {
    u64::from_le_bytes(b[p..p + 8].try_into().unwrap())
}
pub(crate) fn f64_at(b: &[u8], p: usize) -> f64 {
    f64::from_bits(u64_at(b, p))
}

/// Check the CRC32 at the start of a block and return its content.
pub(crate) fn content<'a>(b: &'a [u8], what: &str) -> io::Result<&'a [u8]> {
    if b.len() < 4 || crc32fast::hash(&b[4..]) != u32_at(b, 0) {
        return Err(bad(format!("checksum mismatch in {what}")));
    }
    Ok(&b[4..])
}

/// Wrap content in a checksummed block.
pub(crate) fn make_block(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 4);
    out.extend(crc32fast::hash(data).to_le_bytes());
    out.extend(data);
    out
}

/// Decode one dictionary-free, single-segment Zstandard frame with a declared size of at most `limit` bytes.
pub(crate) fn unzip(b: &[u8], limit: usize) -> io::Result<Vec<u8>> {
    ensure(
        b.len() >= 6 && u32_at(b, 0) == 0xfd2f_b528 && b[4] & 0x23 == 0x20,
        "expected a single-segment Zstandard frame",
    )?;
    let size = match b[4] >> 6 {
        0 => b[5] as u64,
        1 if b.len() >= 7 => u16_at(b, 5) as u64 + 256,
        2 if b.len() >= 9 => u32_at(b, 5) as u64,
        3 if b.len() >= 13 => u64_at(b, 5),
        _ => return Err(bad("truncated Zstandard frame header")),
    };
    ensure(
        size <= limit as u64,
        "Zstandard frame is larger than allowed",
    )?;
    let mut out = Vec::with_capacity(size as usize);
    let mut rest = b;
    ruzstd::decoding::StreamingDecoder::new_with_max_window_size(&mut rest, MAX_META as u64)
        .map_err(|_| bad("invalid Zstandard frame"))?
        .take(size + 1)
        .read_to_end(&mut out)
        .map_err(|_| bad("invalid Zstandard data"))?;
    ensure(
        out.len() as u64 == size,
        "Zstandard frame size does not match its header",
    )?;
    ensure(rest.is_empty(), "bytes after the Zstandard frame")?;
    Ok(out)
}

/// Encode bytes as a Zstandard frame made of raw (stored) blocks. Valid for every decoder; used where size does not matter.
pub(crate) fn stored_frame(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x28, 0xb5, 0x2f, 0xfd];
    let n = data.len() as u64;
    if n < 256 {
        out.extend([0x20, n as u8]);
    } else if n < 65536 + 256 {
        out.push(0x60);
        out.extend(((n - 256) as u16).to_le_bytes());
    } else if n <= u32::MAX as u64 {
        out.push(0xa0);
        out.extend((n as u32).to_le_bytes());
    } else {
        out.push(0xe0);
        out.extend(n.to_le_bytes());
    }
    let mut chunks = data.chunks(128 << 10).peekable();
    if chunks.peek().is_none() {
        out.extend([1, 0, 0]);
    }
    while let Some(c) = chunks.next() {
        let last = chunks.peek().is_none() as u32;
        let h = last | ((c.len() as u32) << 3);
        out.extend(&h.to_le_bytes()[..3]);
        out.extend(c);
    }
    out
}

fn decode_can(b: &[u8], n: usize) -> io::Result<Vec<u8>> {
    let m = n.div_ceil(8);
    let lens = 9 + n + 2 * m;
    ensure(b.len() >= lens, "CAN page is truncated")?;
    let base = u32_at(b, 1);
    let bus = u16_at(b, 5);
    let per_frame = b[8] == 255;
    let mut at = lens + if per_frame { n } else { 0 };
    ensure(at <= b.len(), "CAN page is truncated")?;
    let mut out = vec![0; n * CAN_WIDTH];
    for (i, row) in out.chunks_exact_mut(CAN_WIDTH).enumerate() {
        let k = if per_frame { b[lens + i] } else { b[8] } as usize;
        ensure(k <= 64 && at + k <= b.len(), "CAN payload is out of bounds")?;
        let bit = |start: usize| (b[start + i / 8] >> (i % 8)) & 1;
        let id = base
            .checked_add(b[9 + i] as u32)
            .ok_or_else(|| bad("CAN identifier overflow"))?;
        let ch = bus
            .checked_add(bit(9 + n) as u16)
            .ok_or_else(|| bad("CAN bus overflow"))?;
        let flags = b[7]
            .checked_add(bit(9 + n + m))
            .ok_or_else(|| bad("CAN flags overflow"))?;
        row[..4].copy_from_slice(&id.to_le_bytes());
        row[4..6].copy_from_slice(&ch.to_le_bytes());
        row[6] = flags;
        row[7] = k as u8;
        row[8..8 + k].copy_from_slice(&b[at..at + k]);
        at += k;
    }
    ensure(at == b.len(), "CAN page has trailing bytes")?;
    Ok(out)
}

/// CAN records stored as plain bytes must still have a payload length that fits the record.
fn can_lengths(records: &[u8], w: usize) -> io::Result<()> {
    if w != CAN_WIDTH {
        return Ok(());
    }
    ensure(
        records.chunks_exact(CAN_WIDTH).all(|r| r[7] <= 64),
        "CAN record has a payload length over 64",
    )
}

/// Decode one page of `n` samples of `w` bytes (8 for times and numbers, 72 for CAN).
pub(crate) fn decode(b: &[u8], n: usize, w: usize) -> io::Result<Vec<u8>> {
    ensure(
        !b.is_empty() && n >= 1 && n.saturating_mul(w) <= MAX_READ,
        "invalid page size",
    )?;
    match b[0] {
        b'C' => {
            ensure(b.len() == 1 + w, "C page has the wrong length")?;
            can_lengths(&b[1..], w)?;
            Ok(b[1..].repeat(n))
        }
        b'R' => {
            ensure(b.len() == 1 + n * w, "R page has the wrong length")?;
            can_lengths(&b[1..], w)?;
            Ok(b[1..].to_vec())
        }
        b'I' if w == 8 => {
            ensure(b.len() >= 6, "I page is truncated")?;
            let base = i32::from_le_bytes(b[1..5].try_into().unwrap());
            let bits = b[5] as usize;
            ensure(
                (1..=16).contains(&bits) && b.len() == 6 + (bits * n).div_ceil(8),
                "I page has the wrong length",
            )?;
            let mut out = Vec::with_capacity(n * 8);
            let (mut acc, mut used, mut at) = (0u32, 0usize, 6usize);
            for _ in 0..n {
                while used < bits {
                    acc |= (b[at] as u32) << used;
                    at += 1;
                    used += 8
                }
                let v = base
                    .checked_add((acc & ((1u32 << bits) - 1)) as i32)
                    .ok_or_else(|| bad("I page value overflow"))?;
                out.extend((v as f64).to_le_bytes());
                acc >>= bits;
                used -= bits;
            }
            ensure(acc == 0, "I page has nonzero padding bits")?;
            Ok(out)
        }
        b'F' if w == CAN_WIDTH => decode_can(b, n),
        b'Z' | b'D' if b[0] == b'Z' || w == 8 => {
            let raw = unzip(&b[1..], n * w)?;
            ensure(raw.len() == n * w, "page decodes to the wrong length")?;
            let mut out = vec![0; n * w];
            for i in 0..n {
                for j in 0..w {
                    out[i * w + j] = raw[j * n + i]
                }
            }
            can_lengths(&out, w)?;
            if b[0] == b'D' {
                let mut bits = 0u64;
                for x in out.chunks_exact_mut(8) {
                    bits = bits.wrapping_add(u64::from_le_bytes(x[..].try_into().unwrap()));
                    x.copy_from_slice(&bits.to_le_bytes());
                }
            }
            Ok(out)
        }
        t => Err(bad(format!("unknown page codec {:?}", t as char))),
    }
}

/// Bytes as little-endian binary64 values.
pub(crate) fn floats(b: &[u8]) -> Vec<f64> {
    b.chunks_exact(8)
        .map(|x| f64::from_le_bytes(x.try_into().unwrap()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_frames_round_trip() {
        for n in [0usize, 1, 255, 256, 1000, 65791, 65792, 300_000] {
            let data: Vec<u8> = (0..n).map(|i| (i * 7) as u8).collect();
            assert_eq!(unzip(&stored_frame(&data), n).unwrap(), data, "{n}");
        }
        let mut extra = stored_frame(b"abc");
        extra.push(0);
        assert!(unzip(&extra, 3).is_err());
        let z = crate::encode::zstd_frame(&[7u8; 5000]);
        assert_eq!(unzip(&z, 5000).unwrap(), vec![7u8; 5000]);
        let mut z2 = z.clone();
        z2.extend([1, 2]);
        assert!(unzip(&z2, 5000).is_err());
    }

    #[test]
    fn bit_packed_values() {
        // base 10, 3 bits: 0, 7, 5 -> 10, 17, 15
        let mut b = vec![b'I'];
        b.extend(10i32.to_le_bytes());
        b.push(3);
        let bits: u32 = (7 << 3) | (5 << 6);
        b.extend(&bits.to_le_bytes()[..2]);
        let v = floats(&decode(&b, 3, 8).unwrap());
        assert_eq!(v, [10.0, 17.0, 15.0]);
    }
}
