//! The PLTX revision 3 reader.

use crate::format::*;
use crate::source::{read_many, Source, Traffic};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::{Arc, Mutex};

/// Bytes kept from the start and the end of the file. They hold the catalog, the root and the last commits of most files.
const EDGE: u64 = 64 << 10;
/// Segments whose pages are fetched together.
const BATCH: usize = 32;
/// Decoded group indexes kept in memory.
const INDEX_CACHE: usize = 4096;
/// Index entries kept in memory across all cached indexes (about 64 bytes each).
const INDEX_ENTRIES: usize = 1 << 20;
/// An unfinished file larger than this gets a warning before its commit chain is walked.
pub const LARGE_UNFINISHED: u64 = 64 << 20;

/// What kind of samples a channel holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Binary64 values.
    Numeric,
    /// CAN and CAN FD data frames, decoded to 72-byte records (see [`CanFrame`]).
    Can,
}

/// One catalog entry.
#[derive(Clone, Debug)]
pub struct Channel {
    pub name: String,
    pub unit: Option<String>,
    pub description: Option<String>,
    pub source: Option<String>,
    pub kind: Kind,
    /// Names for numeric codes, if any.
    pub labels: Vec<(f64, String)>,
    /// The raw catalog object, including fields this reader does not interpret.
    pub json: Value,
}

impl Channel {
    /// True when the catalog entry carries `"text": true`: a numeric channel whose samples are Unicode code points
    /// (see FORMAT.md, Text channels).
    pub fn is_text(&self) -> bool {
        self.json.get("text") == Some(&Value::Bool(true))
    }
}

/// One segment of the root index.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub(crate) dir: u64,
}

/// A decoded CAN or CAN FD data frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanFrame {
    pub id: u32,
    pub bus: u16,
    /// Bit 0 transmit, 1 FD, 2 extended identifier, 3 BRS, 4 ESI.
    pub flags: u8,
    pub data: Vec<u8>,
}

impl CanFrame {
    pub fn from_record(r: &[u8]) -> Self {
        let len = (r[7] as usize).min(64);
        Self {
            id: u32_at(r, 0),
            bus: u16_at(r, 4),
            flags: r[6],
            data: r[8..8 + len].to_vec(),
        }
    }
}

/// Page of decoded samples handed to [`Reader::pages`]. `values` holds 8 bytes per numeric sample or 72 per CAN frame.
pub struct Page {
    pub times: Vec<f64>,
    pub values: Vec<u8>,
}

/// One stored overview level of a channel.
#[derive(Clone, Copy, Debug)]
pub struct Level {
    pub channel: usize,
    pub bins: usize,
    off: u64,
    len: usize,
}

/// Options for [`Reader::open_with`].
pub struct Options<'a> {
    /// For an unfinished file, read only segments that end at or after this time.
    pub live_since: f64,
    /// Called with each warning, before the work it warns about.
    pub warn: &'a dyn Fn(&str),
}

impl Default for Options<'_> {
    fn default() -> Self {
        Self {
            live_since: f64::NEG_INFINITY,
            warn: &|_| {},
        }
    }
}

struct Entry {
    local: usize,
    count: usize,
    first: f64,
    last: f64,
    t: (u64, usize),
    v: (u64, usize),
}

/// An open PLTX file.
pub struct Reader<S> {
    src: S,
    /// Bytes after this offset are ignored (an incomplete tail).
    end: u64,
    head: Vec<u8>,
    tail_at: u64,
    tail: Vec<u8>,
    channels: Vec<Channel>,
    data_start: u64,
    segments: Vec<Segment>,
    floor: f64,
    finalized: bool,
    dirs: Option<Vec<u8>>,
    overview: Option<(u64, usize)>,
    indexes: Mutex<HashMap<u64, Arc<Vec<Entry>>>>,
}

fn revision_error(h: &[u8]) -> io::Error {
    if h[4] == 2 {
        return bad(
            "this is a PLTX revision 2 file, written by Plotune Desk 1.x. It shares the .pltx extension and the \
             PLTX magic bytes with revision 3 but has a different layout, and this reader supports revision 3 only",
        );
    }
    bad(format!(
        "unsupported PLTX revision {}; this reader supports revision 3",
        u32_at(h, 4)
    ))
}

/// The `tolerance_percent` of a catalog entry. Anything but a positive number does not count.
pub(crate) fn tolerance_mark(entry: &Value) -> Option<f64> {
    entry
        .get("tolerance_percent")?
        .as_f64()
        .filter(|p| *p > 0.0 && p.is_finite())
}

/// Check the catalog rules of the format and turn it into channels.
pub fn parse_catalog(cat: &[Value]) -> io::Result<Vec<Channel>> {
    ensure(cat.len() <= 65535, "catalog has more than 65,535 channels")?;
    let mut names = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(cat.len());
    for (i, e) in cat.iter().enumerate() {
        let name = e["name"]
            .as_str()
            .ok_or_else(|| bad(format!("catalog entry {i} has no name")))?;
        ensure(
            names.insert(name),
            &format!("channel name {name:?} appears twice"),
        )?;
        let kind = match e.get("kind") {
            None => Kind::Numeric,
            Some(k) if k == "numeric" => Kind::Numeric,
            Some(k) if k == "can" => Kind::Can,
            Some(k) => return Err(bad(format!("channel {name:?} has unknown kind {k}"))),
        };
        let text = |k: &str| e.get(k).and_then(Value::as_str).map(str::to_owned);
        let labels = match e.get("enum") {
            None => vec![],
            Some(Value::Array(pairs)) => pairs
                .iter()
                .map(|p| match p.as_array().map(Vec::as_slice) {
                    Some([Value::Number(n), Value::String(s)]) => {
                        Ok((n.as_f64().unwrap_or(f64::NAN), s.clone()))
                    }
                    _ => Err(bad(format!("channel {name:?} has an invalid enum"))),
                })
                .collect::<io::Result<_>>()?,
            Some(_) => return Err(bad(format!("channel {name:?} has an invalid enum"))),
        };
        out.push(Channel {
            name: name.to_owned(),
            unit: text("unit"),
            description: text("description"),
            source: text("source"),
            kind,
            labels,
            json: e.clone(),
        });
    }
    Ok(out)
}

/// FORMAT.md's `enum` rule (numeric channels only, unique finite codes), as a problem description.
pub(crate) fn enum_problem(c: &Channel) -> Option<String> {
    if c.labels.is_empty() {
        return None;
    }
    if c.kind != Kind::Numeric {
        return Some(format!(
            "channel {:?}: enum is only allowed on numeric channels",
            c.name
        ));
    }
    let mut codes: Vec<f64> = c.labels.iter().map(|l| l.0).collect();
    if codes.iter().any(|x| !x.is_finite()) {
        return Some(format!(
            "channel {:?}: enum codes must be finite numbers",
            c.name
        ));
    }
    codes.sort_by(f64::total_cmp);
    if codes.windows(2).any(|w| w[0] == w[1]) {
        return Some(format!("channel {:?}: enum codes must be unique", c.name));
    }
    None
}

impl<S: Source> Reader<S> {
    pub fn open(src: S) -> io::Result<Self> {
        Self::open_with(src, &Options::default())
    }

    pub fn open_with(src: S, opt: &Options) -> io::Result<Self> {
        ensure(!opt.live_since.is_nan(), "live_since is NaN")?;
        let size = src.len();
        ensure(size >= 12, "file is too small to be a PLTX file")?;
        let tail_at = size.saturating_sub(EDGE);
        let head_len = size.min(EDGE) as usize;
        let mut edges = read_many(&src, &[(0, head_len), (tail_at, (size - tail_at) as usize)])?;
        let tail = edges.pop().unwrap();
        let head = edges.pop().unwrap();
        ensure(&head[..4] == b"PLTX", "not a PLTX file (wrong magic bytes)")?;
        if u32_at(&head, 4) != 3 {
            return Err(revision_error(&head));
        }
        let cat_len = u32_at(&head, 8) as u64;
        let data_start = 12 + cat_len;
        ensure(data_start <= size, "catalog runs past the end of the file")?;
        let mut r = Reader {
            src,
            end: size,
            head,
            tail_at,
            tail,
            channels: vec![],
            data_start,
            segments: vec![],
            floor: f64::NEG_INFINITY,
            finalized: false,
            dirs: None,
            overview: None,
            indexes: Mutex::new(HashMap::new()),
        };
        let cat = r.fetch(12, cat_len as usize)?;
        let json = unzip(content(&cat, "catalog")?, MAX_META)?;
        let cat: Vec<Value> = serde_json::from_slice(&json)
            .map_err(|e| bad(format!("catalog is not valid JSON: {e}")))?;
        r.channels = parse_catalog(&cat)?;
        // A footer, then the newest commit, then the newest valid-looking commit further back.
        let mut broken = HashSet::new();
        let first = r.try_end(size, opt, &mut broken);
        if first.is_ok() {
            return Ok(r);
        }
        // A finished file whose footer is damaged is not a recording cut short: do not fall back to an older commit,
        // which would silently hide the newest data (and let `finalize` cut it off).
        if size >= data_start + FOOTER && &r.tail[r.tail.len() - 36..r.tail.len() - 32] == b"END3" {
            let e = first.unwrap_err();
            return Err(bad(format!(
                "the file's footer or root index is damaged ({e}); run `pltx verify`"
            )));
        }
        let mut hi = size;
        let mut first_error = None;
        let limit = if r.src.is_remote() { 4 << 20 } else { u64::MAX };
        while hi > data_start + FOOTER - 1 && size - hi < limit {
            let lo = hi.saturating_sub(1 << 20).max(data_start);
            let buf = r.fetch(lo, (hi - lo) as usize)?;
            for at in (0..buf.len().saturating_sub(39)).rev() {
                let b = &buf[at..at + 40];
                if !matches!(&b[4..8], b"CMT3" | b"END3")
                    || crc32fast::hash(&b[4..]) != u32_at(b, 0)
                {
                    continue;
                }
                match r.try_end(lo + at as u64 + 40, opt, &mut broken) {
                    Ok(()) => {
                        (opt.warn)(&format!(
                            "ignoring {} bytes after the last commit (a recording in progress or cut short)",
                            size - r.end
                        ));
                        return Ok(r);
                    }
                    Err(e) => {
                        first_error.get_or_insert(e);
                    }
                }
            }
            if lo == data_start {
                break;
            }
            hi = lo + 39;
        }
        if let Some(e) = first_error {
            return Err(e);
        }
        // The scan stopped at the limit, not at the start of the data.
        if hi > data_start + FOOTER - 1 && size - hi >= limit {
            return Err(bad(format!(
                "no commit found in the last {} MiB of this remote file (a recording cut short or still being \
                 written); download it and run `pltx finalize`",
                limit >> 20
            )));
        }
        (opt.warn)("no commit found: the file holds a catalog but no readable data yet");
        r.end = data_start;
        // The plain-text hint after the catalog belongs to the file, not to an incomplete tail.
        let hint = crate::writer::HINT.as_bytes();
        if size - data_start >= hint.len() as u64 && r.fetch(data_start, hint.len())? == hint {
            r.end += hint.len() as u64;
        }
        r.segments.clear();
        Ok(r)
    }

    /// Read the footer or commit chain that ends at `end`.
    /// `bad` collects commit offsets whose chain is known to be broken, so a damaged file is opened in linear time.
    fn try_end(&mut self, end: u64, opt: &Options, broken: &mut HashSet<u64>) -> io::Result<()> {
        ensure(end >= self.data_start + FOOTER, "file is truncated")?;
        let pos = end - FOOTER;
        let raw = self.fetch(pos, FOOTER as usize)?;
        let tail = content(&raw, "footer")?.to_vec();
        let groups = self.channels.len().div_ceil(64) as u64;
        let mut segments = vec![];
        self.dirs = None;
        self.overview = None;
        self.floor = f64::NEG_INFINITY;
        // Commits walked below; all of them are marked broken when this chain turns out to be unusable.
        let mut visited = vec![];
        if &tail[..4] == b"END3" {
            let (root_at, root_len) = (u64_at(&tail, 4), u32_at(&tail, 12) as u64);
            let dir_len = if &tail[16..20] == b"DIR3" {
                u32_at(&tail, 20) as u64
            } else {
                0
            };
            ensure(
                root_at >= self.data_start + dir_len
                    && root_len >= 4
                    && root_len <= pos - root_at.min(pos),
                "root index is out of bounds",
            )?;
            ensure(root_len - 4 <= 24 * 2_796_202, "root index is too large")?;
            let both = self.fetch(root_at - dir_len, (dir_len + root_len) as usize)?;
            let (d, root) = both.split_at(dir_len as usize);
            let root = content(root, "root index")?;
            ensure(root.len() % 24 == 0, "root index has a partial entry")?;
            for e in root.chunks_exact(24) {
                segments.push(Segment {
                    start: f64_at(e, 0),
                    end: f64_at(e, 8),
                    dir: u64_at(e, 16),
                });
            }
            if dir_len > 0 {
                let dirs = unzip(content(d, "directory copy")?, 65536)?;
                ensure(
                    dirs.len() as u64 == 12 * groups * segments.len() as u64,
                    "directory copy does not match the root index",
                )?;
                self.dirs = Some(dirs);
            }
            let ov_len = u32_at(&tail, 32) as u64;
            if ov_len > 0 {
                let at = u64_at(&tail, 24);
                ensure(
                    at >= self.data_start && ov_len <= pos.saturating_sub(at),
                    "overview index is out of bounds",
                )?;
                self.overview = Some((at, ov_len as usize));
            }
            self.finalized = true;
        } else {
            ensure(
                &tail[..4] == b"CMT3",
                "file does not end with a footer or a commit",
            )?;
            if end > LARGE_UNFINISHED {
                (opt.warn)(
                    "this file has not been finalized, so its commits are read one by one; \
                     run `pltx finalize` on a local copy to add the root index",
                );
            }
            let mut tail = tail;
            let mut pos = pos;
            self.floor = opt.live_since;
            let walked = (|| -> io::Result<()> {
                loop {
                    visited.push(pos);
                    ensure(!broken.contains(&pos), "commit chain is broken")?;
                    ensure(segments.len() < 2_796_202, "too many commits")?;
                    ensure(&tail[..4] == b"CMT3", "commit chain is broken")?;
                    let seg = Segment {
                        start: f64_at(&tail, 4),
                        end: f64_at(&tail, 12),
                        dir: u64_at(&tail, 20),
                    };
                    if seg.end < self.floor {
                        break;
                    }
                    // The commit block directly follows its directory.
                    ensure(
                        seg.dir.checked_add(12 * groups) == Some(pos),
                        "commit does not follow its directory",
                    )?;
                    segments.push(seg);
                    let prev = u64_at(&tail, 28);
                    if prev == 0 {
                        break;
                    }
                    ensure(
                        prev < pos && prev >= self.data_start,
                        "commit chain is broken",
                    )?;
                    pos = prev;
                    tail = content(&self.fetch(pos, FOOTER as usize)?, "commit")?.to_vec();
                }
                Ok(())
            })();
            if let Err(e) = walked {
                broken.extend(visited);
                return Err(e);
            }
            segments.reverse();
            self.finalized = false;
        }
        let mut prev = f64::NEG_INFINITY;
        let checked = segments.iter().try_for_each(|s| {
            ensure(
                s.start.is_finite() && s.end.is_finite() && prev <= s.start && s.start <= s.end,
                "segment times are out of order",
            )?;
            ensure(
                s.dir >= self.data_start
                    && s.dir
                        .checked_add(12 * groups)
                        .is_some_and(|e| e <= end - FOOTER),
                "segment directory is out of bounds",
            )?;
            prev = s.end;
            Ok(())
        });
        if let Err(e) = checked {
            broken.extend(visited);
            return Err(e);
        }
        self.segments = segments;
        self.end = end;
        Ok(())
    }

    fn fetch(&self, at: u64, n: usize) -> io::Result<Vec<u8>> {
        Ok(self.fetch_many(&[(at, n)])?.pop().unwrap())
    }

    /// Read ranges, serving those inside the cached start and end of the file from memory.
    fn fetch_many(&self, wants: &[(u64, usize)]) -> io::Result<Vec<Vec<u8>>> {
        let mut out = vec![None; wants.len()];
        let mut miss = vec![];
        for (i, &(a, n)) in wants.iter().enumerate() {
            ensure(n <= MAX_READ, "read is larger than allowed")?;
            let b = a
                .checked_add(n as u64)
                .ok_or_else(|| bad("offset overflow"))?;
            ensure(b <= self.src.len(), "offset is past the end of the file")?;
            if b <= self.head.len() as u64 {
                out[i] = Some(self.head[a as usize..b as usize].to_vec());
            } else if a >= self.tail_at {
                out[i] = Some(
                    self.tail[(a - self.tail_at) as usize..(b - self.tail_at) as usize].to_vec(),
                );
            } else {
                miss.push(i);
            }
        }
        if !miss.is_empty() {
            let got = read_many(
                &self.src,
                &miss.iter().map(|&i| wants[i]).collect::<Vec<_>>(),
            )?;
            for (i, b) in miss.into_iter().zip(got) {
                out[i] = Some(b);
            }
        }
        Ok(out.into_iter().map(Option::unwrap).collect())
    }

    pub fn channels(&self) -> &[Channel] {
        &self.channels
    }
    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }
    /// True when the file ends with a root index (END3 footer).
    pub fn is_finalized(&self) -> bool {
        self.finalized
    }
    /// Bytes ignored at the end of the file.
    pub fn ignored_tail(&self) -> u64 {
        self.src.len() - self.end
    }
    /// Offset where the readable part of the file ends.
    pub fn committed_len(&self) -> u64 {
        self.end
    }
    pub fn has_directory_copy(&self) -> bool {
        self.dirs.is_some()
    }
    pub fn source(&self) -> &S {
        &self.src
    }
    pub fn traffic(&self) -> Option<Traffic> {
        self.src.traffic()
    }
    /// First and last time of the recording, or None when it holds no segments.
    pub fn span(&self) -> Option<(f64, f64)> {
        Some((self.segments.first()?.start, self.segments.last()?.end))
    }
    /// Earliest time an unfinished file opened with `live_since` can answer for.
    pub fn floor(&self) -> f64 {
        self.floor
    }
    /// Creation time in Unix seconds, if the recorder stored it.
    pub fn created(&self) -> Option<f64> {
        self.channels.first()?.json.get("created")?.as_f64()
    }
    /// The percentage the values were rounded with (FORMAT.md, `tolerance_percent`), or None for exact values.
    pub fn tolerance_percent(&self) -> Option<f64> {
        tolerance_mark(&self.channels.first()?.json)
    }
    /// The `meta` object of the first catalog entry: free-form information about the recording. Only string values
    /// are returned; others are ignored, as FORMAT.md asks.
    pub fn meta(&self) -> Vec<(String, String)> {
        let Some(Value::Object(m)) = self.channels.first().and_then(|c| c.json.get("meta")) else {
            return vec![];
        };
        m.iter()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
            .collect()
    }
    pub fn find(&self, name: &str) -> Option<usize> {
        self.channels.iter().position(|c| c.name == name)
    }

    fn check_query(&self, id: usize, a: f64, b: f64) -> io::Result<()> {
        ensure(id < self.channels.len(), "no such channel")?;
        ensure(!a.is_nan() && !b.is_nan() && a <= b, "invalid time range")?;
        ensure(
            self.floor <= a,
            "this snapshot only holds times after live_since",
        )
    }

    /// Earliest offset a block of segment `j` may start at: after the previous segment's commit.
    /// The first byte segment `j` may use: blocks of a segment lie after the previous segment's commit.
    pub(crate) fn lower(&self, j: usize) -> u64 {
        match j {
            0 => self.data_start,
            _ => self.segments[j - 1].dir + 12 * self.channels.len().div_ceil(64) as u64 + FOOTER,
        }
    }

    fn dir_pointers(
        &self,
        id: usize,
        segs: std::ops::Range<usize>,
    ) -> io::Result<Vec<(u64, usize)>> {
        let groups = self.channels.len().div_ceil(64);
        let g = id / 64;
        let raw: Vec<Vec<u8>> = match &self.dirs {
            Some(d) => segs
                .clone()
                .map(|j| d[(j * groups + g) * 12..][..12].to_vec())
                .collect(),
            None => self.fetch_many(
                &segs
                    .clone()
                    .map(|j| (self.segments[j].dir + 12 * g as u64, 12))
                    .collect::<Vec<_>>(),
            )?,
        };
        segs.zip(raw)
            .map(|(j, p)| {
                let (at, n) = (u64_at(&p, 0), u32_at(&p, 8) as usize);
                if n == 0 {
                    ensure(at == 0, "empty group pointer has an offset")?;
                } else {
                    ensure(
                        at >= self.lower(j)
                            && at
                                .checked_add(n as u64)
                                .is_some_and(|e| e <= self.segments[j].dir),
                        "group index is out of bounds",
                    )?;
                }
                Ok((at, n))
            })
            .collect()
    }

    fn group_indexes(&self, ptrs: &[(u64, usize)]) -> io::Result<Vec<Option<Arc<Vec<Entry>>>>> {
        let mut out: Vec<Option<Arc<Vec<Entry>>>> = vec![None; ptrs.len()];
        let mut miss = vec![];
        {
            let cache = self.indexes.lock().unwrap();
            for (i, &(at, n)) in ptrs.iter().enumerate() {
                if n == 0 {
                    continue;
                }
                match cache.get(&at) {
                    Some(e) => out[i] = Some(e.clone()),
                    None => miss.push(i),
                }
            }
        }
        if miss.is_empty() {
            return Ok(out);
        }
        let got = self.fetch_many(&miss.iter().map(|&i| ptrs[i]).collect::<Vec<_>>())?;
        let mut cache = self.indexes.lock().unwrap();
        if cache.len() + miss.len() > INDEX_CACHE {
            cache.clear();
        }
        for (i, raw) in miss.into_iter().zip(got) {
            let idx = unzip(content(&raw, "group index")?, MAX_META)?;
            ensure(idx.len() % 44 == 0, "group index has a partial entry")?;
            let (at, _) = ptrs[i];
            let mut entries = Vec::with_capacity(idx.len() / 44);
            for e in idx.chunks_exact(44) {
                let count = u16_at(e, 2) as usize;
                let t = (u64_at(e, 20), u32_at(e, 28) as usize);
                let v = (u64_at(e, 32), u32_at(e, 40) as usize);
                ensure(
                    (1..=MAX_PAGE).contains(&count),
                    "page has an invalid sample count",
                )?;
                ensure(
                    t.0 >= self.data_start
                        && (5..=5 + count * 8).contains(&t.1)
                        && t.0.checked_add(t.1 as u64).is_some_and(|e| e <= v.0)
                        && v.1 >= 5
                        && v.0.checked_add(v.1 as u64).is_some_and(|e| e <= at),
                    "page is out of bounds",
                )?;
                entries.push(Entry {
                    local: u16_at(e, 0) as usize,
                    count,
                    first: f64_at(e, 4),
                    last: f64_at(e, 12),
                    t,
                    v,
                });
            }
            let entries = Arc::new(entries);
            let held: usize = cache.values().map(|e| e.len()).sum();
            if held + entries.len() > INDEX_ENTRIES {
                cache.clear();
            }
            cache.insert(at, entries.clone());
            out[i] = Some(entries);
        }
        Ok(out)
    }

    /// Index entries of channel `id` overlapping [a, b], segment by segment, in batches.
    fn entries_in(
        &self,
        id: usize,
        a: f64,
        b: f64,
        only: Option<usize>,
        mut f: impl FnMut(Vec<(Arc<Vec<Entry>>, usize)>) -> io::Result<bool>,
    ) -> io::Result<()> {
        self.check_query(id, a, b)?;
        let first = self.segments.partition_point(|s| s.end < a);
        let last = self.segments.partition_point(|s| s.start <= b);
        let (first, last) = match only {
            Some(j) => (j.max(first), (j + 1).min(last)),
            None => (first, last),
        };
        let mut j = first;
        while j < last {
            let k = (j + BATCH).min(last);
            let ptrs = self.dir_pointers(id, j..k)?;
            let idx = self.group_indexes(&ptrs)?;
            let mut list = vec![];
            for (s, g) in (j..k).zip(idx) {
                let Some(g) = g else { continue };
                let seg = self.segments[s];
                ensure(
                    g.iter().all(|e| {
                        e.t.0 >= self.lower(s)
                            && e.local < 64
                            && e.first >= seg.start
                            && e.last <= seg.end
                            && e.first <= e.last
                    }),
                    "page index does not belong to its segment",
                )?;
                for (n, e) in g.iter().enumerate() {
                    if e.local == id % 64 && e.first <= b && e.last >= a {
                        list.push((g.clone(), n));
                    }
                }
            }
            if !f(list)? {
                return Ok(());
            }
            j = k;
        }
        Ok(())
    }

    /// Like [`Reader::pages`], limited to the pages stored in segment `j`. Segments may share a boundary time, so
    /// copying a file segment by segment is the way to keep every sample exactly once.
    pub fn segment_pages(
        &self,
        j: usize,
        id: usize,
        a: f64,
        b: f64,
        f: impl FnMut(Page) -> io::Result<bool>,
    ) -> io::Result<()> {
        ensure(j < self.segments.len(), "no such segment")?;
        self.pages_in(id, a, b, Some(j), f)
    }

    /// Call `f` with each page of channel `id` trimmed to [a, b], in time order. Return false from `f` to stop.
    pub fn pages(
        &self,
        id: usize,
        a: f64,
        b: f64,
        f: impl FnMut(Page) -> io::Result<bool>,
    ) -> io::Result<()> {
        self.pages_in(id, a, b, None, f)
    }

    fn pages_in(
        &self,
        id: usize,
        a: f64,
        b: f64,
        only: Option<usize>,
        mut f: impl FnMut(Page) -> io::Result<bool>,
    ) -> io::Result<()> {
        let width = if self.channels.get(id).map(|c| c.kind) == Some(Kind::Can) {
            CAN_WIDTH
        } else {
            8
        };
        let mut prev = f64::NEG_INFINITY;
        self.entries_in(id, a, b, only, |list| {
            let mut wants = Vec::with_capacity(list.len() * 2);
            for (g, n) in &list {
                ensure(
                    g[*n].v.1 <= 5 + g[*n].count * width,
                    "value page is larger than allowed",
                )?;
                wants.push(g[*n].t);
                wants.push(g[*n].v);
            }
            let raw = self.fetch_many(&wants)?;
            for (k, (g, n)) in list.iter().enumerate() {
                let e = &g[*n];
                let times = floats(&decode(
                    content(&raw[2 * k], "timestamp page")?,
                    e.count,
                    8,
                )?);
                let values = decode(content(&raw[2 * k + 1], "value page")?, e.count, width)?;
                ensure(
                    values.len() == e.count * width,
                    "value page has the wrong size",
                )?;
                ensure(
                    times.first() == Some(&e.first) && times.last() == Some(&e.last),
                    "page times do not match the index",
                )?;
                for &t in &times {
                    ensure(t >= prev, "timestamps go backwards")?;
                    prev = t;
                }
                let lo = times.partition_point(|&t| t < a);
                let hi = times.partition_point(|&t| t <= b);
                if hi > lo {
                    let page = Page {
                        times: times[lo..hi].to_vec(),
                        values: values[lo * width..hi * width].to_vec(),
                    };
                    if !f(page)? {
                        return Ok(false);
                    }
                }
            }
            Ok(true)
        })
    }

    /// Numeric samples of channel `id` in [a, b].
    pub fn read(&self, id: usize, a: f64, b: f64) -> io::Result<(Vec<f64>, Vec<f64>)> {
        ensure(
            self.channels.get(id).map(|c| c.kind) == Some(Kind::Numeric),
            "not a numeric channel",
        )?;
        let (mut t, mut v) = (vec![], vec![]);
        self.pages(id, a, b, |p| {
            t.extend(p.times);
            v.extend(floats(&p.values));
            Ok(true)
        })?;
        Ok((t, v))
    }

    /// CAN frames of channel `id` in [a, b].
    pub fn read_can(&self, id: usize, a: f64, b: f64) -> io::Result<Vec<(f64, CanFrame)>> {
        ensure(
            self.channels.get(id).map(|c| c.kind) == Some(Kind::Can),
            "not a CAN channel",
        )?;
        let mut out = vec![];
        self.pages(id, a, b, |p| {
            out.extend(
                p.times
                    .into_iter()
                    .zip(p.values.chunks_exact(CAN_WIDTH).map(CanFrame::from_record)),
            );
            Ok(true)
        })?;
        Ok(out)
    }

    /// Number of samples of channel `id` in [a, b]. Only pages cut by a limit are decoded.
    pub fn count(&self, id: usize, a: f64, b: f64) -> io::Result<u64> {
        let mut total = 0u64;
        self.entries_in(id, a, b, None, |list| {
            let mut partial = vec![];
            for (g, n) in &list {
                let e = &g[*n];
                if e.first >= a && e.last <= b {
                    total += e.count as u64;
                } else {
                    partial.push((e.t, e.count));
                }
            }
            let raw = self.fetch_many(&partial.iter().map(|p| p.0).collect::<Vec<_>>())?;
            for (r, (_, n)) in raw.iter().zip(&partial) {
                let t = floats(&decode(content(r, "timestamp page")?, *n, 8)?);
                total += t.iter().filter(|&&x| x >= a && x <= b).count() as u64;
            }
            Ok(true)
        })?;
        Ok(total)
    }

    /// Stored page bytes of channel `id` that a read of [a, b] would fetch.
    pub fn page_bytes(&self, id: usize, a: f64, b: f64) -> io::Result<u64> {
        Ok(self.stored_size(id, a, b)?.0)
    }

    /// Stored page bytes and number of pages of channel `id` that a read of [a, b] would fetch.
    pub(crate) fn stored_size(&self, id: usize, a: f64, b: f64) -> io::Result<(u64, u64)> {
        let (mut bytes, mut pages) = (0, 0);
        self.entries_in(id, a, b, None, |list| {
            for (g, n) in list {
                bytes += (g[n].t.1 + g[n].v.1) as u64;
                pages += 1;
            }
            Ok(true)
        })?;
        Ok((bytes, pages))
    }

    /// Stored overview levels (OVR3), if the file has an overview index.
    pub fn overview_levels(&self) -> io::Result<Vec<Level>> {
        let Some((at, n)) = self.overview else {
            return Ok(vec![]);
        };
        let raw = self.fetch(at, n)?;
        let idx = content(&raw, "overview index")?;
        ensure(
            idx.starts_with(b"OVR3") && (idx.len() - 4) % 20 == 0,
            "overview index is malformed",
        )?;
        idx[4..]
            .chunks_exact(20)
            .map(|e| {
                let l = Level {
                    channel: u32_at(e, 0) as usize,
                    bins: u32_at(e, 4) as usize,
                    off: u64_at(e, 8),
                    len: u32_at(e, 16) as usize,
                };
                ensure(
                    l.channel < self.channels.len() && matches!(l.bins, 1024 | 4096 | 16384),
                    "overview entry is invalid",
                )?;
                ensure(
                    (14..=14 + 64 * l.bins).contains(&l.len),
                    "overview level has an invalid size",
                )?;
                // Levels come after the data they summarise and before their index.
                ensure(
                    l.off >= self.lower(self.segments.len())
                        && l.off.checked_add(l.len as u64).is_some_and(|e| e <= at),
                    "overview level is out of bounds",
                )?;
                Ok(l)
            })
            .collect()
    }

    /// The stored points of one overview level: at most four per bin (first, minimum, maximum, last).
    pub fn overview_points(&self, level: &Level) -> io::Result<(Vec<f64>, Vec<f64>)> {
        let raw = self.fetch(level.off, level.len)?;
        let b = content(&raw, "overview level")?;
        ensure(b.len() >= 10, "overview level is truncated")?;
        let n = u32_at(b, 0) as usize;
        let k = u32_at(b, 4) as usize;
        ensure(
            n > 0 && n <= 4 * level.bins && k > 0 && 8 + k < b.len(),
            "overview level is malformed",
        )?;
        let t = floats(&decode(&b[8..8 + k], n, 8)?);
        let v = floats(&decode(&b[8 + k..], n, 8)?);
        let (lo, hi) = self.span().unwrap_or((f64::NAN, f64::NAN));
        ensure(
            t.iter().all(|x| (lo..=hi).contains(x)) && t.windows(2).all(|w| w[0] <= w[1]),
            "overview times are outside the recording or out of order",
        )?;
        Ok((t, v))
    }

    /// Read the whole directory table of segment `j`.
    pub(crate) fn directory(&self, j: usize) -> io::Result<Vec<u8>> {
        let n = 12 * self.channels.len().div_ceil(64);
        match &self.dirs {
            Some(d) => Ok(d[j * n..(j + 1) * n].to_vec()),
            None => self.fetch(self.segments[j].dir, n),
        }
    }

    pub(crate) fn raw(&self, at: u64, n: usize) -> io::Result<Vec<u8>> {
        self.fetch(at, n)
    }
    pub(crate) fn raw_many(&self, wants: &[(u64, usize)]) -> io::Result<Vec<Vec<u8>>> {
        self.fetch_many(wants)
    }
    pub(crate) fn overview_ref(&self) -> Option<(u64, usize)> {
        self.overview
    }
    pub(crate) fn dirs_copy(&self) -> Option<&[u8]> {
        self.dirs.as_deref()
    }
}
