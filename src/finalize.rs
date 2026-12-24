//! Finalize a recording: drop the incomplete tail, append the root index, and add overview levels for plotting.

use crate::encode;
use crate::format::*;
use crate::reader::{Kind, Options, Reader};
use crate::source::{LocalFile, Source};
use crate::writer::DIR3_MAX;
use std::fs::OpenOptions;
use std::io::{self, Seek, Write};
use std::path::Path;

/// An overview level is stored when the channel's own pages and index entries take at least this many times its size:
/// otherwise it mostly repeats samples that are quick to read directly. It is also stored when it is at most this
/// fraction of the channel's equal share of the file. That adds next to nothing, and saves remote readers a request or
/// more per segment for a slow channel in a long recording.
const OVERVIEW_GAIN: u64 = 8;

/// What [`finalize`] did or, with `dry_run`, would do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finalized {
    /// Nothing needed to change.
    pub already: bool,
    /// Bytes of incomplete tail removed.
    pub dropped: u64,
    pub segments: u64,
    /// A compressed directory copy (DIR3) was added. It lets remote readers skip one request per segment.
    pub directory_copy: bool,
    /// Overview levels added: at most one per channel and bin count, none where it would save too little.
    pub overview_levels: u64,
    pub size: u64,
}

/// Settings for [`finalize_with`].
#[derive(Clone, Debug)]
pub struct FinalizeOptions {
    /// Report what would change without writing.
    pub dry_run: bool,
    /// Bin counts of the overview levels to add to files that have none: 1,024, 4,096 or 16,384 each. Empty for
    /// no overview. A level that would save a reader too little for its size is left out.
    pub overview: Vec<usize>,
    /// Drop the tail even when it holds intact commit blocks that the reader could not use (a damaged file).
    pub force: bool,
}

impl Default for FinalizeOptions {
    fn default() -> Self {
        Self {
            dry_run: false,
            overview: vec![1024],
            force: false,
        }
    }
}

/// [`finalize_with`] with a 1,024-bin overview.
pub fn finalize(path: impl AsRef<Path>, dry_run: bool) -> io::Result<Finalized> {
    finalize_with(
        path,
        &FinalizeOptions {
            dry_run,
            ..Default::default()
        },
    )
}

/// Finalize the local file at `path`. Bytes after the last valid commit are removed, then overview levels (when the
/// file has none), a directory copy (when it fits), the root index and an END3 footer are appended. A file that is
/// already finalized but has no overview gets the levels and a new footer after its old one. Do not run this on a
/// file a recorder is still writing.
pub fn finalize_with(path: impl AsRef<Path>, opts: &FinalizeOptions) -> io::Result<Finalized> {
    let path = path.as_ref();
    for &b in &opts.overview {
        ensure(
            matches!(b, 1024 | 4096 | 16384),
            "overview bins must be 1024, 4096 or 16384",
        )?;
    }
    let r = Reader::open_with(LocalFile::open(path)?, &Options::default())?;
    let file_size = r.source().len();
    let done = r.is_finalized() && r.ignored_tail() == 0;
    let want_overview = !opts.overview.is_empty() && r.overview_ref().is_none();
    if done && !want_overview {
        return Ok(Finalized {
            already: true,
            dropped: 0,
            segments: r.segments().len() as u64,
            directory_copy: r.has_directory_copy(),
            overview_levels: 0,
            size: file_size,
        });
    }
    // A finished file keeps everything; an unfinished one is cut after its last commit.
    let end = if done { file_size } else { r.committed_len() };
    // A recording cut short ends with an incomplete segment. Intact commit or footer blocks in the tail mean the
    // file is damaged further back: cutting would throw away data that `pltx verify` can still point at.
    if !opts.force && end < file_size {
        let n = intact_blocks(&r, end, file_size)?;
        ensure(
            n == 0,
            &format!(
                "the {} bytes after the last usable commit hold {n} intact commit blocks, so this file is damaged, \
                 not just cut short; run `pltx verify`, keep a copy, and finalize with --force to drop them",
                file_size - end
            ),
        )?;
    }
    let mut tail = vec![];
    let mut levels = 0;
    let mut ovr = None;
    if want_overview {
        let (index, blocks) = overview_blocks(&r, &opts.overview, end)?;
        levels = (index.len() as u64 - 4) / 20;
        if levels > 0 {
            tail.extend(blocks);
            let at = end + tail.len() as u64;
            let b = make_block(&index);
            ovr = Some((at, b.len() as u32));
            tail.extend(b);
        }
    }
    let mut foot = Vec::with_capacity(36);
    let mut dir3 = r.has_directory_copy();
    if done {
        // Keep the root and directory-copy fields of the old footer.
        let raw = r.raw(file_size - 40, 40)?;
        foot.extend(&content(&raw, "footer")?[..24]);
    } else {
        let mut dirs = vec![];
        for j in 0..r.segments().len() {
            dirs.extend(r.directory(j)?);
        }
        dir3 = !dirs.is_empty() && dirs.len() <= DIR3_MAX;
        let mut dir_len = 0u32;
        if dir3 {
            let b = make_block(&encode::zstd_frame(&dirs));
            dir_len = b.len() as u32;
            tail.extend(b);
        }
        let mut root = Vec::with_capacity(24 * r.segments().len());
        for s in r.segments() {
            root.extend(s.start.to_le_bytes());
            root.extend(s.end.to_le_bytes());
            root.extend(s.dir.to_le_bytes());
        }
        let root = make_block(&root);
        let root_at = end + tail.len() as u64;
        let root_len = root.len() as u32;
        tail.extend(root);
        foot.extend(b"END3");
        foot.extend(root_at.to_le_bytes());
        foot.extend(root_len.to_le_bytes());
        if dir3 {
            foot.extend(b"DIR3");
            foot.extend(dir_len.to_le_bytes());
        } else {
            foot.extend([0; 8]);
        }
    }
    match ovr {
        Some((at, len)) => {
            foot.extend(at.to_le_bytes());
            foot.extend(len.to_le_bytes());
        }
        // A finalized file followed by stray bytes keeps the overview it already has.
        None => match r.overview_ref().filter(|&(at, len)| at + len as u64 <= end) {
            Some((at, len)) => {
                foot.extend(at.to_le_bytes());
                foot.extend((len as u32).to_le_bytes());
            }
            None => foot.extend([0; 12]),
        },
    }
    if done && ovr.is_none() {
        // Nothing to add after all (no channel gains enough from an overview).
        return Ok(Finalized {
            already: true,
            dropped: 0,
            segments: r.segments().len() as u64,
            directory_copy: dir3,
            overview_levels: 0,
            size: file_size,
        });
    }
    tail.extend(make_block(&foot));
    let out = Finalized {
        already: false,
        dropped: file_size - end,
        segments: r.segments().len() as u64,
        directory_copy: dir3,
        overview_levels: levels,
        size: end + tail.len() as u64,
    };
    if opts.dry_run {
        return Ok(out);
    }
    drop(r);
    let mut f = OpenOptions::new().write(true).open(path)?;
    ensure(
        f.metadata()?.len() == file_size,
        "the file changed while it was being finalized",
    )?;
    f.set_len(end)?;
    f.seek(io::SeekFrom::Start(end))?;
    f.write_all(&tail)?;
    f.sync_all()?;
    Ok(out)
}

/// Count CRC-valid CMT3 and END3 blocks in [a, b).
fn intact_blocks<S: Source>(r: &Reader<S>, a: u64, b: u64) -> io::Result<u64> {
    let mut n = 0;
    let mut at = a;
    while at + 40 <= b {
        let hi = (at + (1 << 20)).min(b);
        let buf = r.raw(at, (hi - at) as usize)?;
        for i in 0..buf.len().saturating_sub(39) {
            let x = &buf[i..i + 40];
            if matches!(&x[4..8], b"CMT3" | b"END3") && crc32fast::hash(&x[4..]) == u32_at(x, 0) {
                n += 1;
            }
        }
        if hi == b {
            break;
        }
        at = hi - 39;
    }
    Ok(n)
}

/// Overview levels for the numeric channels that gain enough from one: the level blocks (to be written at `base`) and
/// the OVR3 index content.
fn overview_blocks<S: Source>(
    r: &Reader<S>,
    bins: &[usize],
    base: u64,
) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let mut index = b"OVR3".to_vec();
    let mut blocks = vec![];
    let Some((lo, hi)) = r.span() else {
        return Ok((index, blocks));
    };
    let share = base / r.channels().len().max(1) as u64;
    for (id, c) in r.channels().iter().enumerate() {
        if c.kind != Kind::Numeric {
            continue;
        }
        let mut acc: Vec<Binner> = bins.iter().map(|&n| Binner::new(lo, hi, n)).collect();
        r.pages(id, lo, hi, |p| {
            for (k, &t) in p.times.iter().enumerate() {
                let v = f64_at(&p.values, 8 * k);
                if v.is_finite() {
                    for b in &mut acc {
                        b.add(t, v);
                    }
                }
            }
            Ok(true)
        })?;
        let (bytes, pages) = r.stored_size(id, lo, hi)?;
        let stored = bytes + 44 * pages; // each page also has a 44-byte index entry
        for (b, &n) in acc.into_iter().zip(bins) {
            let (t, v) = b.finish();
            if t.is_empty() {
                continue;
            }
            let te = encode::times(&t);
            let mut c = Vec::with_capacity(8 + te.len());
            c.extend((t.len() as u32).to_le_bytes());
            c.extend((te.len() as u32).to_le_bytes());
            c.extend(te);
            c.extend(encode::values(&v));
            let block = make_block(&c);
            if block.len() as u64 * OVERVIEW_GAIN > stored.max(share) {
                continue;
            }
            index.extend((id as u32).to_le_bytes());
            index.extend((n as u32).to_le_bytes());
            index.extend((base + blocks.len() as u64).to_le_bytes());
            index.extend((block.len() as u32).to_le_bytes());
            blocks.extend(block);
        }
    }
    Ok((index, blocks))
}

/// Streaming first/min/max/last per bin, in source order (FORMAT.md, "Commits and optional indexes").
struct Binner {
    lo: f64,
    hi: f64,
    bins: usize,
    cur: Option<usize>,
    n: u64,
    // (index, time, value) of first, earliest minimum, earliest maximum, last
    pick: [(u64, f64, f64); 4],
    t: Vec<f64>,
    v: Vec<f64>,
}

impl Binner {
    fn new(lo: f64, hi: f64, bins: usize) -> Self {
        Self {
            lo,
            hi,
            bins,
            cur: None,
            n: 0,
            pick: [(0, 0.0, 0.0); 4],
            t: vec![],
            v: vec![],
        }
    }

    fn add(&mut self, t: f64, v: f64) {
        let k = crate::analysis::bin_of(t, self.lo, self.hi, self.bins);
        let s = (self.n, t, v);
        if self.cur != Some(k) {
            self.flush();
            self.cur = Some(k);
            self.pick = [s; 4];
        } else {
            if v < self.pick[1].2 {
                self.pick[1] = s;
            }
            if v > self.pick[2].2 {
                self.pick[2] = s;
            }
            self.pick[3] = s;
        }
        self.n += 1;
    }

    fn flush(&mut self) {
        if self.cur.is_none() {
            return;
        }
        let mut p = self.pick.to_vec();
        p.sort_by_key(|x| x.0);
        p.dedup_by_key(|x| x.0);
        for (_, t, v) in p {
            self.t.push(t);
            self.v.push(v);
        }
    }

    fn finish(mut self) -> (Vec<f64>, Vec<f64>) {
        self.flush();
        (self.t, self.v)
    }
}
