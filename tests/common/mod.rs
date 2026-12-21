//! A small test-only PLTX writer. It exists to make synthetic test and conformance files with every codec and layout
//! the format allows; it is not part of the library.
#![allow(dead_code)]

use serde_json::{json, Value};

pub fn crc_block(data: &[u8]) -> Vec<u8> {
    let mut out = crc32fast::hash(data).to_le_bytes().to_vec();
    out.extend(data);
    out
}

/// A Zstandard frame of stored blocks.
pub fn zframe(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x28, 0xb5, 0x2f, 0xfd];
    let n = data.len() as u64;
    if n < 256 {
        out.extend([0x20, n as u8]);
    } else if n < 65792 {
        out.push(0x60);
        out.extend(((n - 256) as u16).to_le_bytes());
    } else {
        out.push(0xa0);
        out.extend((n as u32).to_le_bytes());
    }
    let mut chunks = data.chunks(128 << 10).peekable();
    if chunks.peek().is_none() {
        out.extend([1, 0, 0]);
    }
    while let Some(c) = chunks.next() {
        let h = (chunks.peek().is_none() as u32) | ((c.len() as u32) << 3);
        out.extend(&h.to_le_bytes()[..3]);
        out.extend(c);
    }
    out
}

/// A Zstandard frame of run-length and stored blocks: real compression for data with long runs, such as the byte
/// planes of slowly changing samples.
pub fn zframe_rle(data: &[u8]) -> Vec<u8> {
    let mut out = zframe(&[])[..4].to_vec();
    let n = data.len() as u64;
    if n < 256 {
        out.extend([0x20, n as u8]);
    } else if n < 65792 {
        out.push(0x60);
        out.extend(((n - 256) as u16).to_le_bytes());
    } else {
        out.push(0xa0);
        out.extend((n as u32).to_le_bytes());
    }
    // (rle?, start, len)
    let mut blocks: Vec<(bool, usize, usize)> = vec![];
    let mut i = 0;
    while i < data.len() {
        let mut j = i + 1;
        while j < data.len() && data[j] == data[i] && j - i < 128 << 10 {
            j += 1;
        }
        if j - i >= 8 {
            blocks.push((true, i, j - i));
        } else {
            match blocks.last_mut() {
                Some((false, _, len)) if *len + (j - i) <= 128 << 10 => *len += j - i,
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

/// Fall back to R when a page would exceed the size limit of the format.
fn limit(enc: Vec<u8>, raw: &[u8]) -> Vec<u8> {
    if enc.len() > 1 + raw.len() {
        return [vec![b'R'], raw.to_vec()].concat();
    }
    enc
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Codec {
    R,
    Z,
    D,
    C,
    I,
    F,
}

pub fn encode_times(t: &[f64], c: Codec) -> Vec<u8> {
    let raw: Vec<u8> = t.iter().flat_map(|x| x.to_le_bytes()).collect();
    match c {
        Codec::C if t.iter().all(|x| x.to_bits() == t[0].to_bits()) => {
            [&b"C"[..], &raw[..8]].concat()
        }
        Codec::Z => limit([vec![b'Z'], zframe_rle(&transpose(&raw, 8))].concat(), &raw),
        Codec::D => {
            let mut prev = 0u64;
            let mut d = vec![];
            for x in t {
                let b = x.to_bits();
                d.extend(b.wrapping_sub(prev).to_le_bytes());
                prev = b;
            }
            limit([vec![b'D'], zframe_rle(&transpose(&d, 8))].concat(), &raw)
        }
        _ => [vec![b'R'], raw].concat(),
    }
}

pub fn encode_values(v: &[f64], c: Codec) -> Vec<u8> {
    let raw: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
    match c {
        Codec::C if v.iter().all(|x| x.to_bits() == v[0].to_bits()) => {
            [&b"C"[..], &raw[..8]].concat()
        }
        Codec::Z => limit([vec![b'Z'], zframe_rle(&transpose(&raw, 8))].concat(), &raw),
        Codec::I
            if v.iter()
                .all(|x| (*x as i32) as f64 == *x && x.to_bits() != (-0.0f64).to_bits()) =>
        {
            let lo = v.iter().map(|x| *x as i32).min().unwrap();
            let span = v.iter().map(|x| (*x as i32 - lo) as u32).max().unwrap();
            let bits = (32 - span.leading_zeros()).max(1) as usize;
            if bits > 16 {
                return [vec![b'R'], raw].concat();
            }
            let mut out = vec![b'I'];
            out.extend(lo.to_le_bytes());
            out.push(bits as u8);
            let (mut acc, mut used) = (0u64, 0usize);
            for x in v {
                acc |= ((*x as i32 - lo) as u64) << used;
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
            out
        }
        _ => [vec![b'R'], raw].concat(),
    }
}

/// A CAN frame for the test writer: id, bus, flags, payload.
pub type Frame = (u32, u16, u8, Vec<u8>);

pub fn can_record(f: &Frame) -> Vec<u8> {
    let mut r = vec![0; 72];
    r[..4].copy_from_slice(&f.0.to_le_bytes());
    r[4..6].copy_from_slice(&f.1.to_le_bytes());
    r[6] = f.2;
    r[7] = f.3.len() as u8;
    r[8..8 + f.3.len()].copy_from_slice(&f.3);
    r
}

pub fn encode_can(frames: &[Frame], c: Codec) -> Vec<u8> {
    let raw: Vec<u8> = frames.iter().flat_map(can_record).collect();
    if c == Codec::F {
        let id0 = frames.iter().map(|f| f.0).min().unwrap();
        let bus0 = frames.iter().map(|f| f.1).min().unwrap();
        let fl0 = frames.iter().map(|f| f.2).min().unwrap();
        let fits = frames
            .iter()
            .all(|f| f.0 - id0 <= 255 && f.1 - bus0 <= 1 && f.2 - fl0 <= 1);
        if fits {
            let n = frames.len();
            let m = n.div_ceil(8);
            let same = frames.iter().all(|f| f.3.len() == frames[0].3.len());
            let mut out = vec![b'F'];
            out.extend(id0.to_le_bytes());
            out.extend(bus0.to_le_bytes());
            out.push(fl0);
            out.push(if same { frames[0].3.len() as u8 } else { 255 });
            out.extend(frames.iter().map(|f| (f.0 - id0) as u8));
            let mut bus = vec![0u8; m];
            let mut fl = vec![0u8; m];
            for (i, f) in frames.iter().enumerate() {
                bus[i / 8] |= ((f.1 - bus0) as u8) << (i % 8);
                fl[i / 8] |= (f.2 - fl0) << (i % 8);
            }
            out.extend(bus);
            out.extend(fl);
            if !same {
                out.extend(frames.iter().map(|f| f.3.len() as u8));
            }
            for f in frames {
                out.extend(&f.3);
            }
            return out;
        }
    }
    if c == Codec::Z {
        return limit(
            [vec![b'Z'], zframe_rle(&transpose(&raw, 72))].concat(),
            &raw,
        );
    }
    [vec![b'R'], raw].concat()
}

pub enum Data {
    Num(Vec<f64>),
    Can(Vec<Frame>),
}

pub struct Series {
    pub channel: usize,
    pub times: Vec<f64>,
    pub data: Data,
    pub tcodec: Codec,
    pub vcodec: Codec,
}

pub struct Gen {
    pub out: Vec<u8>,
    channels: usize,
    root: Vec<(f64, f64, u64)>,
    prev_commit: u64,
    pub page: usize,
}

impl Gen {
    /// Header and catalog, then `gap` filler bytes that readers must ignore.
    pub fn new(catalog: &Value, gap: usize) -> Self {
        let json = serde_json::to_vec(catalog).unwrap();
        let cat = crc_block(&zframe(&json));
        let mut out = b"PLTX".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend((cat.len() as u32).to_le_bytes());
        out.extend(cat);
        out.extend(std::iter::repeat_n(0xAAu8, gap));
        let channels = catalog.as_array().unwrap().len();
        Self {
            out,
            channels,
            root: vec![],
            prev_commit: 0,
            page: 2048,
        }
    }

    /// Write one segment holding the given series and commit it.
    pub fn segment(&mut self, series: &[Series]) {
        let groups = self.channels.div_ceil(64);
        let mut entries: Vec<Vec<u8>> = vec![vec![]; groups];
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for s in series {
            let n = s.times.len();
            let mut i = 0;
            while i < n {
                let k = (i + self.page).min(n);
                let t = &s.times[i..k];
                lo = lo.min(t[0]);
                hi = hi.max(t[t.len() - 1]);
                let tb = crc_block(&encode_times(t, s.tcodec));
                let vb = crc_block(&match &s.data {
                    Data::Num(v) => encode_values(&v[i..k], s.vcodec),
                    Data::Can(f) => encode_can(&f[i..k], s.vcodec),
                });
                let tp = self.out.len() as u64;
                self.out.extend(&tb);
                let vp = self.out.len() as u64;
                self.out.extend(&vb);
                let e = &mut entries[s.channel / 64];
                e.extend(((s.channel % 64) as u16).to_le_bytes());
                e.extend(((k - i) as u16).to_le_bytes());
                e.extend(t[0].to_le_bytes());
                e.extend(t[t.len() - 1].to_le_bytes());
                e.extend(tp.to_le_bytes());
                e.extend((tb.len() as u32).to_le_bytes());
                e.extend(vp.to_le_bytes());
                e.extend((vb.len() as u32).to_le_bytes());
                i = k;
            }
        }
        let mut dir = vec![];
        for e in entries {
            if e.is_empty() {
                dir.extend([0; 12]);
                continue;
            }
            let b = crc_block(&zframe(&e));
            dir.extend((self.out.len() as u64).to_le_bytes());
            dir.extend((b.len() as u32).to_le_bytes());
            self.out.extend(b);
        }
        let dir_at = self.out.len() as u64;
        self.out.extend(dir);
        let commit_at = self.out.len() as u64;
        let mut c = b"CMT3".to_vec();
        c.extend(lo.to_le_bytes());
        c.extend(hi.to_le_bytes());
        c.extend(dir_at.to_le_bytes());
        c.extend(self.prev_commit.to_le_bytes());
        self.out.extend(crc_block(&c));
        self.prev_commit = commit_at;
        self.root.push((lo, hi, dir_at));
    }

    /// Append directory copy, overview levels, root and END3. `overview` holds (channel, bins, times, values).
    pub fn finish(
        mut self,
        dir3: bool,
        overview: &[(usize, usize, Vec<f64>, Vec<f64>)],
    ) -> Vec<u8> {
        let mut ovr = None;
        if !overview.is_empty() {
            let mut idx = b"OVR3".to_vec();
            for (ch, bins, t, v) in overview {
                let te = encode_times(t, Codec::R);
                let ve = encode_values(v, Codec::R);
                let mut lvl = (t.len() as u32).to_le_bytes().to_vec();
                lvl.extend((te.len() as u32).to_le_bytes());
                lvl.extend(te);
                lvl.extend(ve);
                let b = crc_block(&lvl);
                idx.extend((*ch as u32).to_le_bytes());
                idx.extend((*bins as u32).to_le_bytes());
                idx.extend((self.out.len() as u64).to_le_bytes());
                idx.extend((b.len() as u32).to_le_bytes());
                self.out.extend(b);
            }
            let b = crc_block(&idx);
            ovr = Some((self.out.len() as u64, b.len() as u32));
            self.out.extend(b);
        }
        let groups = self.channels.div_ceil(64);
        let mut dir_len = 0;
        if dir3 {
            let mut d = vec![];
            for (_, _, at) in &self.root {
                d.extend(&self.out[*at as usize..*at as usize + 12 * groups]);
            }
            let b = crc_block(&zframe(&d));
            dir_len = b.len() as u32;
            self.out.extend(b);
        }
        let root: Vec<u8> = self
            .root
            .iter()
            .flat_map(|(a, b, c)| [a.to_le_bytes(), b.to_le_bytes(), c.to_le_bytes()].concat())
            .collect();
        let rb = crc_block(&root);
        let root_at = self.out.len() as u64;
        self.out.extend(&rb);
        let mut e = b"END3".to_vec();
        e.extend(root_at.to_le_bytes());
        e.extend((rb.len() as u32).to_le_bytes());
        if dir3 {
            e.extend(b"DIR3");
            e.extend(dir_len.to_le_bytes());
        } else {
            e.extend([0; 8]);
        }
        match ovr {
            Some((at, len)) => {
                e.extend(at.to_le_bytes());
                e.extend(len.to_le_bytes());
            }
            None => e.extend([0; 12]),
        }
        self.out.extend(crc_block(&e));
        self.out
    }
}

/// Overview points (first, earliest min, earliest max, last per bin) of one numeric series, as FORMAT.md describes.
pub fn overview_points(
    t: &[f64],
    v: &[f64],
    lo: f64,
    hi: f64,
    bins: usize,
) -> (Vec<f64>, Vec<f64>) {
    let mut out_t = vec![];
    let mut out_v = vec![];
    let mut i = 0;
    for k in 0..bins {
        let a = lo + (hi - lo) * k as f64 / bins as f64;
        let b = if k + 1 == bins {
            f64::INFINITY
        } else {
            lo + (hi - lo) * (k + 1) as f64 / bins as f64
        };
        let start = i;
        while i < t.len() && t[i] >= a && (t[i] < b || (k + 1 == bins && t[i] <= hi)) {
            i += 1;
        }
        if i == start {
            continue;
        }
        let r = start..i;
        let mn = r
            .clone()
            .min_by(|&x, &y| v[x].partial_cmp(&v[y]).unwrap().then(x.cmp(&y)))
            .unwrap();
        let mx = r
            .clone()
            .max_by(|&x, &y| v[x].partial_cmp(&v[y]).unwrap().then(y.cmp(&x)))
            .unwrap();
        let mut pick = vec![start, mn, mx, i - 1];
        pick.sort();
        pick.dedup();
        for p in pick {
            out_t.push(t[p]);
            out_v.push(v[p]);
        }
    }
    (out_t, out_v)
}

/// A standard synthetic recording: a sine, an integer counter, a constant and a CAN bus, over `segments` segments of
/// `per` samples at `rate` Hz.
pub fn sample(segments: usize, per: usize, rate: f64, finish: bool) -> (Vec<u8>, Value) {
    let cat = json!([
        {"name": "sine", "unit": "V", "created": 1767225600.0},
        {"name": "counter", "enum": [[0, "Off"], [1, "On"]]},
        {"name": "constant", "unit": "bar", "description": "Always 2.5"},
        {"name": "can0", "kind": "can", "source": "bus 0"}
    ]);
    let mut g = Gen::new(&cat, 37);
    g.page = 500;
    let t0 = 1767225600.0;
    for s in 0..segments {
        let times: Vec<f64> = (0..per).map(|i| t0 + (s * per + i) as f64 / rate).collect();
        let sine: Vec<f64> = times.iter().map(|t| ((t - t0) * 0.5).sin() * 3.0).collect();
        let counter: Vec<f64> = (0..per).map(|i| ((s * per + i) % 1000) as f64).collect();
        let frames: Vec<Frame> = (0..per / 10)
            .map(|i| {
                (
                    0x100 + (i % 3) as u32,
                    (i % 2) as u16,
                    if i % 5 == 0 { 2 } else { 3 },
                    vec![i as u8; if i % 4 == 0 { 8 } else { 12 }],
                )
            })
            .collect();
        let can_t: Vec<f64> = (0..per / 10).map(|i| times[i * 10]).collect();
        let codecs = [Codec::R, Codec::Z, Codec::D];
        g.segment(&[
            Series {
                channel: 0,
                times: times.clone(),
                data: Data::Num(sine),
                tcodec: codecs[s % 3],
                vcodec: if s % 2 == 0 { Codec::Z } else { Codec::R },
            },
            Series {
                channel: 1,
                times: times.clone(),
                data: Data::Num(counter),
                tcodec: Codec::D,
                vcodec: Codec::I,
            },
            Series {
                channel: 2,
                times: times.clone(),
                data: Data::Num(vec![2.5; per]),
                tcodec: Codec::R,
                vcodec: Codec::C,
            },
            Series {
                channel: 3,
                times: can_t,
                data: Data::Can(frames),
                tcodec: Codec::Z,
                vcodec: if s % 2 == 0 { Codec::F } else { Codec::Z },
            },
        ]);
    }
    if !finish {
        return (g.out, cat);
    }
    (g.finish(true, &[]), cat)
}

/// Server behaviour for [`serve`].
#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    /// 206 with Content-Range and a strong ETag.
    Range,
    /// Ignores Range and answers 200 with the whole body.
    NoRange,
    /// Like Range, but the ETag changes after the first request.
    Changing,
}

/// A minimal HTTP/1.1 server for one file on 127.0.0.1. Returns the URL and a request counter. Requests with a query
/// string are accepted so presigned-style URLs can be tested.
pub fn serve(
    body: Vec<u8>,
    mode: Mode,
) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::{BufRead, BufReader, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let count = std::sync::Arc::new(AtomicUsize::new(0));
    let c2 = count.clone();
    let body = std::sync::Arc::new(body);
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { continue };
            let body = body.clone();
            let count = c2.clone();
            std::thread::spawn(move || loop {
                let mut reader = BufReader::new(conn.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let mut range = None;
                let mut if_match = None;
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 {
                        return;
                    }
                    let h = h.trim_end();
                    if h.is_empty() {
                        break;
                    }
                    let (k, v) = h.split_once(':').unwrap();
                    match k.to_ascii_lowercase().as_str() {
                        "range" => range = Some(v.trim().to_owned()),
                        "if-match" => if_match = Some(v.trim().to_owned()),
                        _ => {}
                    }
                }
                let n = count.fetch_add(1, Ordering::SeqCst);
                let etag = if mode == Mode::Changing && n > 0 {
                    "\"v2\""
                } else {
                    "\"v1\""
                };
                let head;
                let payload: &[u8];
                if if_match.is_some_and(|m| m != etag) {
                    head = "HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\n".to_string();
                    payload = &[];
                } else if let (Some(r), true) = (range, mode != Mode::NoRange) {
                    let (a, b) = r.strip_prefix("bytes=").unwrap().split_once('-').unwrap();
                    let a: usize = a.parse().unwrap();
                    let b: usize = b.parse::<usize>().unwrap().min(body.len() - 1);
                    head = format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {a}-{b}/{}\r\nETag: {etag}\r\nContent-Length: {}\r\n", body.len(), b + 1 - a);
                    payload = &body[a..=b];
                } else {
                    head = format!(
                        "HTTP/1.1 200 OK\r\nETag: {etag}\r\nContent-Length: {}\r\n",
                        body.len()
                    );
                    payload = &body[..];
                }
                if conn.write_all(format!("{head}\r\n").as_bytes()).is_err()
                    || conn.write_all(payload).is_err()
                {
                    return;
                }
            });
        }
    });
    (
        format!("http://127.0.0.1:{port}/data/file.pltx?X-Amz-Signature=secret123"),
        count,
    )
}
