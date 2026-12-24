//! Write PLTX files: numeric and CAN channels, segments with commits, and a root index at the end.

use crate::encode::{self, PAGE};
use crate::format::*;
use crate::reader::{parse_catalog, tolerance_mark, CanFrame, Kind};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

/// Directory copies larger than this are not written (FORMAT.md limit).
pub(crate) const DIR3_MAX: usize = 65536;

/// Plain text placed between the catalog and the first block. Readers skip it; `head` and `strings` show it.
pub const HINT: &str = "\n\nThis is a PLTX recording (revision 3): signals and CAN frames on one time axis.\n\
Read it with pltx, the open-source reader and command-line tool: https://github.com/plotune/pltx\n\n";

/// Settings for [`Writer`].
#[derive(Clone, Debug)]
pub struct WriterOptions {
    /// File creation time in Unix seconds, stored as `created` on the first catalog entry.
    pub created: Option<f64>,
    /// A segment and its commit are written once this many samples are buffered. Larger segments mean fewer
    /// requests for remote readers; everything buffered is lost if the program stops before the next commit.
    pub segment_samples: usize,
    /// Write the plain-text [`HINT`] after the catalog.
    pub hint: bool,
    /// Round numeric values to make the file smaller: no value changes by more than this percentage of the usual range
    /// of its channel within a page. Must be above 0 and at most 1. Pages of whole numbers and text, `enum` and CAN
    /// channels stay exact. Stored as `tolerance_percent` on the first catalog entry. None keeps every value exact.
    pub tolerance_percent: Option<f64>,
}

impl Default for WriterOptions {
    fn default() -> Self {
        Self {
            created: None,
            segment_samples: 1 << 20,
            hint: true,
            tolerance_percent: None,
        }
    }
}

/// A catalog entry for a numeric channel.
pub fn numeric_channel(name: &str, unit: Option<&str>) -> Value {
    match unit {
        Some(u) if !u.is_empty() => json!({ "name": name, "unit": u }),
        _ => json!({ "name": name }),
    }
}

/// A catalog entry for a CAN or CAN FD channel.
pub fn can_channel(name: &str) -> Value {
    json!({ "name": name, "kind": "can" })
}

struct Buffer {
    width: usize,
    /// Percentage to round this channel's values by, if any.
    tolerance: Option<f64>,
    /// Latest time written to this channel, committed or not.
    last: f64,
    times: Vec<f64>,
    values: Vec<u8>,
}

/// Writes one PLTX file from start to end. Samples are buffered per channel and written in segments; each segment
/// ends with a commit, so a file cut short stays readable up to its last commit. Call [`Writer::finish`] to add the
/// root index; [`crate::finalize`] can add overview levels afterwards.
///
/// Times must not decrease within a channel, and after a commit no channel may go back before the latest committed
/// time (FORMAT.md: the next segment starts at or after the preceding maximum). Automatic commits only cover the
/// time that every channel has reached, so whole channels can be written one after another. A channel that is never
/// written stops automatic commits: a logger with channels that can stay silent should call [`Writer::commit`] at
/// regular intervals.
pub struct Writer<W: Write> {
    out: W,
    at: u64,
    bufs: Vec<Buffer>,
    buffered: usize,
    floor: f64,
    prev_commit: u64,
    root: Vec<(f64, f64, u64)>,
    dirs: Vec<u8>,
    segment_samples: usize,
    /// Set after an error while writing: the output may hold a partial segment, so nothing more is written.
    failed: bool,
}

impl Writer<BufWriter<File>> {
    /// Create (or replace) the file at `path`. The channels are checked before the file is touched.
    pub fn create(
        path: impl AsRef<Path>,
        channels: &[Value],
        opts: &WriterOptions,
    ) -> io::Result<Self> {
        let (head, bufs) = start(channels, opts)?;
        Writer::with_head(BufWriter::new(File::create(path)?), head, bufs, opts)
    }

    /// Like [`Writer::create`], but fails if `path` already exists.
    pub fn create_new(
        path: impl AsRef<Path>,
        channels: &[Value],
        opts: &WriterOptions,
    ) -> io::Result<Self> {
        let (head, bufs) = start(channels, opts)?;
        let f = File::options().write(true).create_new(true).open(path)?;
        Writer::with_head(BufWriter::new(f), head, bufs, opts)
    }
}

impl<W: Write> Writer<W> {
    /// Start a file on `out`: writes the header, the catalog and the hint. `channels` are catalog entries (JSON
    /// objects with at least a unique `name`; see [`numeric_channel`] and [`can_channel`]).
    pub fn new(out: W, channels: &[Value], opts: &WriterOptions) -> io::Result<Self> {
        let (head, bufs) = start(channels, opts)?;
        Writer::with_head(out, head, bufs, opts)
    }

    fn with_head(
        mut out: W,
        head: Vec<u8>,
        bufs: Vec<Buffer>,
        opts: &WriterOptions,
    ) -> io::Result<Self> {
        out.write_all(&head)?;
        Ok(Self {
            out,
            at: head.len() as u64,
            bufs,
            buffered: 0,
            floor: f64::NEG_INFINITY,
            prev_commit: 0,
            root: vec![],
            dirs: vec![],
            segment_samples: opts.segment_samples.max(1),
            failed: false,
        })
    }

    fn alive(&self) -> io::Result<()> {
        ensure(
            !self.failed,
            "the writer stopped after an earlier write error; the file is readable up to its last commit",
        )
    }

    fn check(&self, id: usize, width: usize, t: &[f64]) -> io::Result<()> {
        self.alive()?;
        let b = self
            .bufs
            .get(id)
            .ok_or_else(|| bad(format!("no channel {id}")))?;
        ensure(
            b.width == width,
            if width == 8 {
                "not a numeric channel"
            } else {
                "not a CAN channel"
            },
        )?;
        let mut prev = b.times.last().copied().unwrap_or(self.floor);
        for &x in t {
            ensure(x.is_finite(), "times must be finite")?;
            if x < self.floor {
                return Err(bad(format!(
                    "time {x} is before the last commit ({}); samples must be written in time order",
                    self.floor
                )));
            }
            if x < prev {
                return Err(bad(format!(
                    "time {x} is before the previous sample of this channel ({prev})"
                )));
            }
            prev = x;
        }
        Ok(())
    }

    /// Append numeric samples to channel `id`.
    pub fn push_many(&mut self, id: usize, t: &[f64], v: &[f64]) -> io::Result<()> {
        ensure(t.len() == v.len(), "times and values differ in length")?;
        self.check(id, 8, t)?;
        let b = &mut self.bufs[id];
        b.times.extend(t);
        b.last = b.last.max(*t.last().unwrap_or(&b.last));
        b.values.extend(v.iter().flat_map(|x| x.to_le_bytes()));
        self.added(t.len())
    }

    /// Append one numeric sample to channel `id`.
    pub fn push(&mut self, id: usize, t: f64, v: f64) -> io::Result<()> {
        self.push_many(id, &[t], &[v])
    }

    /// Append one CAN or CAN FD data frame to channel `id`.
    pub fn push_can(&mut self, id: usize, t: f64, f: &CanFrame) -> io::Result<()> {
        let mut r = vec![0u8; CAN_WIDTH];
        r[..4].copy_from_slice(&f.id.to_le_bytes());
        r[4..6].copy_from_slice(&f.bus.to_le_bytes());
        r[6] = f.flags;
        ensure(f.data.len() <= 64, "CAN payload longer than 64 bytes")?;
        r[7] = f.data.len() as u8;
        r[8..8 + f.data.len()].copy_from_slice(&f.data);
        self.push_can_records(id, &[t], &r)
    }

    /// Append CAN frames given as 72-byte records (u32 id, u16 bus, u8 flags, u8 length, 64 payload bytes).
    pub fn push_can_records(&mut self, id: usize, t: &[f64], records: &[u8]) -> io::Result<()> {
        ensure(
            records.len() == t.len() * CAN_WIDTH,
            "CAN records must be 72 bytes each, one per time",
        )?;
        for r in records.chunks_exact(CAN_WIDTH) {
            check_frame(r)?;
        }
        self.check(id, CAN_WIDTH, t)?;
        let b = &mut self.bufs[id];
        b.times.extend(t);
        b.last = b.last.max(*t.last().unwrap_or(&b.last));
        b.values.extend(records);
        self.added(t.len())
    }

    fn added(&mut self, n: usize) -> io::Result<()> {
        self.buffered += n;
        if self.buffered >= self.segment_samples {
            // Commit only up to the time every channel has reached, so no channel is cut off from data it has not
            // written yet. Until every channel has been written once, nothing is committed automatically, and a
            // segment is written only once enough samples lie within that time.
            let horizon = self
                .bufs
                .iter()
                .map(|b| b.last)
                .fold(f64::INFINITY, f64::min);
            let ready: usize = self
                .bufs
                .iter()
                .map(|b| b.times.partition_point(|&t| t <= horizon))
                .sum();
            if horizon > f64::NEG_INFINITY && ready >= self.segment_samples {
                self.write_segment(horizon)?;
            }
        }
        Ok(())
    }

    /// Write everything buffered as one segment followed by a commit.
    pub fn commit(&mut self) -> io::Result<()> {
        self.alive()?;
        self.write_segment(f64::INFINITY)
    }

    /// Bytes written so far.
    pub fn position(&self) -> u64 {
        self.at
    }

    fn emit(&mut self, b: &[u8]) -> io::Result<(u64, u32)> {
        let at = self.at;
        self.out.write_all(b)?;
        self.at += b.len() as u64;
        Ok((at, b.len() as u32))
    }

    /// Write the buffered samples with times up to `upto` as one segment. After an error the writer is stopped.
    fn write_segment(&mut self, upto: f64) -> io::Result<()> {
        let r = self.try_segment(upto);
        self.failed |= r.is_err();
        r
    }

    fn try_segment(&mut self, upto: f64) -> io::Result<()> {
        let cuts: Vec<usize> = self
            .bufs
            .iter()
            .map(|b| b.times.partition_point(|&t| t <= upto))
            .collect();
        if cuts.iter().all(|&c| c == 0) {
            return Ok(());
        }
        ensure(
            self.root.len() < 2_796_202,
            "too many commits for one file (2,796,202); use larger segments",
        )?;
        let groups = self.bufs.len().div_ceil(64);
        let mut entries: Vec<Vec<u8>> = vec![vec![]; groups];
        let mut shared: HashMap<Vec<u64>, (u64, u32)> = HashMap::new();
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for id in 0..self.bufs.len() {
            let n = cuts[id];
            let width = self.bufs[id].width;
            for start in (0..n).step_by(PAGE) {
                let end = (start + PAGE).min(n);
                let t = self.bufs[id].times[start..end].to_vec();
                let key: Vec<u64> = t.iter().map(|x| x.to_bits()).collect();
                let tp = match shared.get(&key) {
                    Some(&p) => p,
                    None => {
                        let p = self.emit(&make_block(&encode::times(&t)))?;
                        shared.insert(key, p);
                        p
                    }
                };
                let raw = &self.bufs[id].values[start * width..end * width];
                let enc = if width == 8 {
                    let mut v = floats(raw);
                    if let Some(p) = self.bufs[id].tolerance {
                        encode::round_page(&mut v, p);
                    }
                    encode::values(&v)
                } else {
                    encode::can(raw)
                };
                let vp = self.emit(&make_block(&enc))?;
                let e = &mut entries[id / 64];
                e.extend(((id % 64) as u16).to_le_bytes());
                e.extend(((end - start) as u16).to_le_bytes());
                e.extend(t[0].to_le_bytes());
                e.extend(t[t.len() - 1].to_le_bytes());
                e.extend(tp.0.to_le_bytes());
                e.extend(tp.1.to_le_bytes());
                e.extend(vp.0.to_le_bytes());
                e.extend(vp.1.to_le_bytes());
                lo = lo.min(t[0]);
                hi = hi.max(t[t.len() - 1]);
            }
        }
        let mut dir = Vec::with_capacity(12 * groups);
        for e in &entries {
            ensure(
                e.len() <= MAX_META,
                "a segment's page index is larger than 16 MiB; use smaller segments",
            )?;
            if e.is_empty() {
                dir.extend([0u8; 12]);
            } else {
                let (at, len) = self.emit(&make_block(&encode::zstd_frame(e)))?;
                dir.extend(at.to_le_bytes());
                dir.extend(len.to_le_bytes());
            }
        }
        let (dir_at, _) = self.emit(&dir)?;
        let mut c = b"CMT3".to_vec();
        c.extend(lo.to_le_bytes());
        c.extend(hi.to_le_bytes());
        c.extend(dir_at.to_le_bytes());
        c.extend(self.prev_commit.to_le_bytes());
        let (commit_at, _) = self.emit(&make_block(&c))?;
        self.out.flush()?;
        self.prev_commit = commit_at;
        self.root.push((lo, hi, dir_at));
        if self.dirs.len() <= DIR3_MAX {
            self.dirs.extend(&dir);
        }
        self.floor = hi;
        for (id, b) in self.bufs.iter_mut().enumerate() {
            let n = cuts[id];
            b.times.drain(..n);
            b.values.drain(..n * b.width);
        }
        self.buffered = self.bufs.iter().map(|b| b.times.len()).sum();
        Ok(())
    }

    /// Commit what is buffered, then write the directory copy (when it fits), the root index and the END3 footer.
    /// Returns the output, flushed.
    pub fn finish(mut self) -> io::Result<W> {
        self.commit()?;
        let r = self.finish_inner();
        self.failed |= r.is_err();
        r?;
        Ok(self.out)
    }

    fn finish_inner(&mut self) -> io::Result<()> {
        let mut foot = Vec::with_capacity(36);
        let dir3 = !self.dirs.is_empty() && self.dirs.len() <= DIR3_MAX;
        let mut dir_len = 0;
        if dir3 {
            let dirs = std::mem::take(&mut self.dirs);
            dir_len = self.emit(&make_block(&encode::zstd_frame(&dirs)))?.1;
        }
        let mut root = Vec::with_capacity(24 * self.root.len());
        for (lo, hi, dir) in &self.root {
            root.extend(lo.to_le_bytes());
            root.extend(hi.to_le_bytes());
            root.extend(dir.to_le_bytes());
        }
        let (root_at, root_len) = self.emit(&make_block(&root))?;
        foot.extend(b"END3");
        foot.extend(root_at.to_le_bytes());
        foot.extend(root_len.to_le_bytes());
        if dir3 {
            foot.extend(b"DIR3");
            foot.extend(dir_len.to_le_bytes());
        } else {
            foot.extend([0; 8]);
        }
        foot.extend([0; 12]);
        self.emit(&make_block(&foot))?;
        self.out.flush()
    }
}

/// The header, catalog and hint of a new file, and one empty buffer per channel.
fn start(channels: &[Value], opts: &WriterOptions) -> io::Result<(Vec<u8>, Vec<Buffer>)> {
    let parsed = parse_catalog(channels)?;
    if let Some(e) = parsed.iter().find_map(crate::reader::enum_problem) {
        return Err(bad(e));
    }
    ensure(
        !channels.is_empty(),
        "a recording needs at least one channel",
    )?;
    ensure(
        channels.iter().all(Value::is_object),
        "catalog entries must be JSON objects",
    )?;
    check_meta_and_text(channels, &parsed)?;
    check_tolerance(channels, opts.tolerance_percent)?;
    let mut cat = channels.to_vec();
    for e in cat.iter_mut().skip(1) {
        e.as_object_mut().unwrap().remove("created");
    }
    if let Some(c) = opts.created {
        ensure(c.is_finite(), "created must be a finite Unix time")?;
        cat[0]["created"] = json!(c);
    }
    if let Some(p) = opts.tolerance_percent {
        cat[0]["tolerance_percent"] = json!(p);
    }
    let json = serde_json::to_vec(&cat)?;
    ensure(json.len() <= MAX_META, "the catalog is larger than 16 MiB")?;
    let catalog = make_block(&encode::zstd_frame(&json));
    let mut head = b"PLTX".to_vec();
    head.extend(3u32.to_le_bytes());
    head.extend((catalog.len() as u32).to_le_bytes());
    head.extend(catalog);
    if opts.hint {
        head.extend(HINT.as_bytes());
    }
    let bufs = parsed
        .iter()
        .map(|c| Buffer {
            width: if c.kind == Kind::Can { CAN_WIDTH } else { 8 },
            tolerance: opts
                .tolerance_percent
                .filter(|_| c.kind == Kind::Numeric && !c.is_text() && c.labels.is_empty()),
            last: f64::NEG_INFINITY,
            times: vec![],
            values: vec![],
        })
        .collect();
    Ok((head, bufs))
}

/// FORMAT.md's `meta` (first entry, string values) and text-channel (`"text": true` on a plain numeric channel) rules.
fn check_meta_and_text(channels: &[Value], parsed: &[crate::Channel]) -> io::Result<()> {
    for (i, (e, c)) in channels.iter().zip(parsed).enumerate() {
        if let Some(m) = e.get("meta") {
            ensure(i == 0, "meta belongs on the first catalog entry")?;
            let m = m
                .as_object()
                .ok_or_else(|| bad("meta must be a JSON object"))?;
            for (k, v) in m {
                ensure(!k.is_empty(), "meta keys must not be empty")?;
                ensure(v.is_string(), "meta values must be strings")?;
            }
        }
        if let Some(t) = e.get("text") {
            ensure(*t == Value::Bool(true), "text must be true when present")?;
            ensure(
                c.kind == Kind::Numeric && c.labels.is_empty(),
                "a text channel must be numeric and have no enum",
            )?;
        }
    }
    Ok(())
}

/// The rounding a file is written with, and the mark of an earlier rounding that a copied catalog may carry.
fn check_tolerance(channels: &[Value], percent: Option<f64>) -> io::Result<()> {
    if let Some(p) = percent {
        ensure(
            p > 0.0 && p <= 1.0,
            "tolerance_percent must be above 0 and at most 1; leave it out to keep every value exact",
        )?;
    }
    for (i, e) in channels.iter().enumerate() {
        let Some(mark) = e.get("tolerance_percent") else {
            continue;
        };
        ensure(
            i == 0,
            "tolerance_percent belongs on the first catalog entry",
        )?;
        ensure(
            tolerance_mark(e).is_some(),
            "tolerance_percent must be a positive number",
        )?;
        // A second rounding would add its error to the first, and the stored value would no longer be true.
        ensure(
            percent.is_none(),
            &format!("the values were already rounded with tolerance_percent {mark}; they cannot be rounded again"),
        )?;
    }
    Ok(())
}

/// FORMAT.md's CAN data-frame profile: 29-bit IDs, known flag bits, canonical lengths.
pub(crate) fn check_frame(r: &[u8]) -> io::Result<()> {
    let id = u32_at(r, 0);
    let flags = r[6];
    let len = r[7] as usize;
    let fd = flags & 2 != 0;
    ensure(id < 1 << 29, "CAN ID does not fit 29 bits")?;
    ensure(flags < 32, "CAN flags use reserved bits")?;
    ensure(
        fd || flags & 0x18 == 0,
        "BRS and ESI flags need an FD frame",
    )?;
    ensure(
        if fd {
            matches!(len, 0..=8 | 12 | 16 | 20 | 24 | 32 | 48 | 64)
        } else {
            len <= 8
        },
        "CAN payload length is not a valid DLC length",
    )?;
    ensure(
        r[8 + len..].iter().all(|&b| b == 0),
        "CAN record padding must be zero",
    )
}
