//! Page and frame encoders used by the writer and by `finalize`.

use crate::format::{stored_frame, CAN_WIDTH};

/// Largest page, in samples.
pub(crate) const PAGE: usize = 2048;

/// Write the Zstandard frame header of a single-segment frame with a declared size.
fn frame_header(out: &mut Vec<u8>, n: u64) {
    out.extend([0x28, 0xb5, 0x2f, 0xfd]);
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
}

/// A frame of run-length and stored blocks: cheap, and good for byte planes with long runs.
fn rle_frame(data: &[u8]) -> Vec<u8> {
    const MAX: usize = 128 << 10;
    let mut out = Vec::with_capacity(data.len() / 4 + 16);
    frame_header(&mut out, data.len() as u64);
    // (run-length?, start, len)
    let mut blocks: Vec<(bool, usize, usize)> = vec![];
    let mut i = 0;
    while i < data.len() {
        let mut j = i + 1;
        while j < data.len() && data[j] == data[i] && j - i < MAX {
            j += 1;
        }
        if j - i >= 8 {
            blocks.push((true, i, j - i));
        } else {
            match blocks.last_mut() {
                Some((false, _, len)) if *len + (j - i) <= MAX => *len += j - i,
                _ => blocks.push((false, i, j - i)),
            }
        }
        i = j;
    }
    if blocks.is_empty() {
        out.extend([1, 0, 0]);
    }
    let last = blocks.len().saturating_sub(1);
    for (k, (rle, at, len)) in blocks.into_iter().enumerate() {
        let h = ((k == last) as u32) | ((rle as u32) << 1) | ((len as u32) << 3);
        out.extend(&h.to_le_bytes()[..3]);
        if rle {
            out.push(data[at]);
        } else {
            out.extend(&data[at..at + len]);
        }
    }
    out
}

/// Compress with the pure-Rust Zstandard encoder and rewrite its header as the single-segment, declared-size header
/// that FORMAT.md requires. The blocks are unchanged: in a single-segment frame the window is the whole content, which
/// covers every match the encoder can make.
fn ruzstd_frame(data: &[u8]) -> Option<Vec<u8>> {
    let c = ruzstd::encoding::compress_to_vec(data, ruzstd::encoding::CompressionLevel::Fastest);
    if c.len() < 6 || c[..4] != [0x28, 0xb5, 0x2f, 0xfd] {
        return None;
    }
    let fhd = c[4];
    // Expect: no content size, not single segment, no checksum, no dictionary. Anything else: do not rewrite.
    if fhd != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(c.len() + 4);
    frame_header(&mut out, data.len() as u64);
    out.extend(&c[6..]);
    Some(out)
}

/// The smallest valid frame for `data` among compressed, run-length and stored.
pub(crate) fn zstd_frame(data: &[u8]) -> Vec<u8> {
    let mut best = rle_frame(data);
    if data.len() >= 64 {
        if let Some(z) = ruzstd_frame(data) {
            if z.len() < best.len() {
                best = z;
            }
        }
    }
    let stored = stored_frame(data);
    if stored.len() <= best.len() {
        stored
    } else {
        best
    }
}

fn transpose(raw: &[u8], w: usize) -> Vec<u8> {
    let n = raw.len() / w;
    let mut out = vec![0; raw.len()];
    for i in 0..n {
        for j in 0..w {
            out[j * n + i] = raw[i * w + j];
        }
    }
    out
}

fn tagged(tag: u8, body: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 1);
    out.push(tag);
    out.extend(body);
    out
}

fn smallest(cands: Vec<Vec<u8>>) -> Vec<u8> {
    cands.into_iter().min_by_key(Vec::len).unwrap()
}

/// Encode timestamps: C when all equal, otherwise the smaller of D and R.
pub(crate) fn times(t: &[f64]) -> Vec<u8> {
    let raw: Vec<u8> = t.iter().flat_map(|x| x.to_le_bytes()).collect();
    if t.iter().all(|x| x.to_bits() == t[0].to_bits()) {
        return tagged(b'C', raw[..8].to_vec());
    }
    let mut prev = 0u64;
    let mut d = Vec::with_capacity(raw.len());
    for x in t {
        let b = x.to_bits();
        d.extend(b.wrapping_sub(prev).to_le_bytes());
        prev = b;
    }
    smallest(vec![
        tagged(b'D', zstd_frame(&transpose(&d, 8))),
        tagged(b'R', raw),
    ])
}

/// Round the values of a page so that none changes by more than `percent` of the page's usual range: the range without
/// the smallest and the largest 2% of the samples (at least one each), so a stray spike does not coarsen its
/// neighbours. The step is a power of two, which leaves the low mantissa bytes zero for the Z codec; a decimal step
/// would fill them. A page of whole numbers and values that are not finite stay as they are.
pub(crate) fn round_page(v: &mut [f64], percent: f64) {
    let mut s: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
    if s.iter().all(|x| x.fract() == 0.0) {
        return;
    }
    let n = s.len();
    if n < 3 {
        return;
    }
    let cut = n.div_ceil(50);
    let lo = *s.select_nth_unstable_by(cut, f64::total_cmp).1;
    let hi = *s.select_nth_unstable_by(n - 1 - cut, f64::total_cmp).1;
    // The largest power of two of at most twice the allowed change.
    let widest = (hi - lo) * (percent / 100.0) * 2.0;
    if !widest.is_normal() {
        return;
    }
    let step = f64::from_bits(widest.to_bits() & (0x7ff << 52));
    // Values from here on have no bits below the step.
    let whole = step * (1u64 << 52) as f64;
    for x in v.iter_mut().filter(|x| x.abs() < whole) {
        // Adding zero turns a negative zero into a plain one.
        let r = (*x / step).round_ties_even() * step + 0.0;
        if r.is_finite() {
            *x = r;
        }
    }
}

/// Bit-packed integers (I), when every value round-trips through i32 and the span fits 16 bits.
fn packed(v: &[f64]) -> Option<Vec<u8>> {
    let mut ints = Vec::with_capacity(v.len());
    for &x in v {
        if x.to_bits() == (-0.0f64).to_bits() || !(-2147483648.0..=2147483647.0).contains(&x) {
            return None;
        }
        let i = x as i32;
        if i as f64 != x {
            return None;
        }
        ints.push(i);
    }
    let lo = *ints.iter().min()?;
    let span = ints.iter().map(|&i| (i as i64 - lo as i64) as u64).max()?;
    let bits = (64 - span.leading_zeros()).max(1) as usize;
    if bits > 16 {
        return None;
    }
    let mut out = vec![b'I'];
    out.extend(lo.to_le_bytes());
    out.push(bits as u8);
    let (mut acc, mut used) = (0u64, 0usize);
    for &i in &ints {
        acc |= ((i as i64 - lo as i64) as u64) << used;
        used += bits;
        while used >= 8 {
            out.push(acc as u8);
            acc >>= 8;
            used -= 8;
        }
    }
    if used > 0 {
        out.push(acc as u8);
    }
    Some(out)
}

/// Encode numeric values: C when all bit patterns are equal, otherwise the smallest of I, Z and R.
pub(crate) fn values(v: &[f64]) -> Vec<u8> {
    let raw: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
    if v.iter().all(|x| x.to_bits() == v[0].to_bits()) {
        return tagged(b'C', raw[..8].to_vec());
    }
    let mut cands = vec![tagged(b'Z', zstd_frame(&transpose(&raw, 8)))];
    if let Some(p) = packed(v) {
        cands.push(p);
    }
    cands.push(tagged(b'R', raw));
    smallest(cands)
}

/// The F codec, when the frames fit its limits and carry zero padding.
fn can_f(raw: &[u8]) -> Option<Vec<u8>> {
    let recs: Vec<&[u8]> = raw.chunks_exact(CAN_WIDTH).collect();
    let id = |r: &[u8]| u32::from_le_bytes(r[..4].try_into().unwrap());
    let bus = |r: &[u8]| u16::from_le_bytes(r[4..6].try_into().unwrap());
    let len = |r: &[u8]| r[7] as usize;
    if recs
        .iter()
        .any(|r| len(r) > 64 || r[8 + len(r)..].iter().any(|&b| b != 0))
    {
        return None;
    }
    let id0 = recs.iter().map(|r| id(r)).min()?;
    let bus0 = recs.iter().map(|r| bus(r)).min()?;
    let fl0 = recs.iter().map(|r| r[6]).min()?;
    if !recs
        .iter()
        .all(|r| id(r) - id0 <= 255 && bus(r) - bus0 <= 1 && r[6] - fl0 <= 1)
    {
        return None;
    }
    let n = recs.len();
    let m = n.div_ceil(8);
    let same = recs.iter().all(|r| len(r) == len(recs[0]));
    let mut out = vec![b'F'];
    out.extend(id0.to_le_bytes());
    out.extend(bus0.to_le_bytes());
    out.push(fl0);
    out.push(if same { len(recs[0]) as u8 } else { 255 });
    out.extend(recs.iter().map(|r| (id(r) - id0) as u8));
    let mut b = vec![0u8; m];
    let mut f = vec![0u8; m];
    for (i, r) in recs.iter().enumerate() {
        b[i / 8] |= ((bus(r) - bus0) as u8) << (i % 8);
        f[i / 8] |= (r[6] - fl0) << (i % 8);
    }
    out.extend(b);
    out.extend(f);
    if !same {
        out.extend(recs.iter().map(|r| r[7]));
    }
    for r in &recs {
        out.extend(&r[8..8 + len(r)]);
    }
    Some(out)
}

/// Encode 72-byte CAN records: the smallest of F, Z and R (C when all records are identical).
pub(crate) fn can(raw: &[u8]) -> Vec<u8> {
    let first = &raw[..CAN_WIDTH];
    if raw.chunks_exact(CAN_WIDTH).all(|r| r == first) {
        return tagged(b'C', first.to_vec());
    }
    let mut cands = vec![tagged(b'Z', zstd_frame(&transpose(raw, CAN_WIDTH)))];
    if let Some(f) = can_f(raw) {
        cands.push(f);
    }
    cands.push(tagged(b'R', raw.to_vec()));
    smallest(cands)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{decode, unzip};

    #[test]
    fn frames_decode_to_their_input() {
        let mut data = vec![];
        for i in 0..200_000u32 {
            data.extend(((i / 7) % 251).to_le_bytes());
        }
        for d in [
            &data[..0],
            &data[..10],
            &data[..300],
            &data[..70_000],
            &data[..],
        ] {
            let f = zstd_frame(d);
            assert_eq!(unzip(&f, 1 << 24).unwrap(), d);
        }
        assert!(zstd_frame(&data).len() < data.len() / 4);
    }

    #[test]
    fn rounding_keeps_its_promise() {
        let noise = |i: usize| ((i as u64 * 2654435761) % 10007) as f64 / 10007.0 - 0.5;
        let clean: Vec<f64> = (0..2048)
            .map(|i| 65.0 + (i as f64 / 300.0).sin() + 0.05 * noise(i))
            .collect();
        for (percent, limit) in [(0.1, 0.002), (1.0, 0.02)] {
            let mut v = clean.clone();
            round_page(&mut v, percent);
            let worst = v.iter().zip(&clean).map(|(a, b)| (a - b).abs());
            let worst = worst.fold(0.0, f64::max);
            assert!(worst > 0.0 && worst <= limit * 1.05, "{percent}: {worst}");
            assert!(values(&v).len() * 2 < values(&clean).len());
            // One stray spike must not coarsen the other values.
            let mut spiked = clean.clone();
            spiked[1000] = 6553.5;
            round_page(&mut spiked, percent);
            assert!((spiked[999] - clean[999]).abs() <= limit * 1.05);
        }
        // Whole numbers, constants, values that are not finite and extreme ranges.
        let same = |v: &[f64]| {
            let mut r = v.to_vec();
            round_page(&mut r, 1.0);
            assert!(r.iter().zip(v).all(|(a, b)| a.to_bits() == b.to_bits()));
        };
        same(&(0..2048).map(|i| 12345678.0 + i as f64).collect::<Vec<_>>());
        same(&[0.1; 100]);
        same(&[0.3]);
        same(&[]);
        same(&[f64::NAN, f64::INFINITY]);
        same(&[-1.7e308, 0.5, 1.7e308]);
        same(&[5e-324, 0.0, 1e-323]);
        same(&[0.3, 6553.5]);
        same(&[0.3, 0.3, 6553.5]);
        // A spike in a short page, as a logger that commits often writes them.
        let mut v = [1.003, 1.013, 1.023, 1.033, 1.043, 1.053, 1e6];
        let was = v;
        round_page(&mut v, 1.0);
        assert!(v.iter().zip(&was).all(|(a, b)| (a - b).abs() <= 0.0005));
        // Rounding up at the end of the number range must not give infinity.
        let mut v: Vec<f64> = (0..100).map(|i| i as f64 / 99.0 * f64::MAX).collect();
        v[1] = 0.5;
        round_page(&mut v, 1.0);
        assert!(v.iter().all(|x| x.is_finite()));
        let mut v = clean;
        v[7] = f64::NAN;
        v[8] = f64::NEG_INFINITY;
        v[9] = 1e300;
        let before = v[10];
        round_page(&mut v, 1.0);
        assert!(v[7].is_nan() && v[8] == f64::NEG_INFINITY && v[9] == 1e300);
        assert!(v[10] != before && (v[10] - before).abs() < 0.03);
    }

    #[test]
    fn pages_round_trip() {
        let t: Vec<f64> = (0..2048).map(|i| 1.7e9 + i as f64 / 1000.0).collect();
        let v: Vec<f64> = (0..2048)
            .map(|i| ((i as f64) * 0.01).sin() * 100.0)
            .collect();
        let k: Vec<f64> = (0..2048u64)
            .map(|i| ((i * 2654435761) % 1000) as f64 - 7.0)
            .collect();
        for (enc, want) in [(times(&t), &t), (values(&v), &v), (values(&k), &k)] {
            assert!(enc.len() <= 1 + 8 * 2048);
            let got = crate::format::floats(&decode(&enc, 2048, 8).unwrap());
            assert_eq!(
                got.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                want.iter().map(|x| x.to_bits()).collect::<Vec<_>>()
            );
        }
        let p = packed(&k).unwrap();
        assert_eq!(crate::format::floats(&decode(&p, 2048, 8).unwrap()), k);
        assert!(packed(&[0.5, 1.0]).is_none() && packed(&[-0.0, 1.0]).is_none());
        assert_eq!(times(&t)[0], b'D');
    }
}
