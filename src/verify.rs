//! Full structural check of a PLTX file: every checksum, every pointer and the time order of every channel.

use crate::format::*;
use crate::reader::{Kind, Options, Reader};
use crate::source::Source;
use std::cell::RefCell;

/// Result of [`verify`].
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// Problems that make data unreadable or wrong. Empty for a valid file.
    pub problems: Vec<String>,
    /// Things worth knowing that are valid under the format, such as an unfinished file.
    pub notes: Vec<String>,
    pub finalized: bool,
    pub segments: u64,
    pub pages: u64,
    pub samples: u64,
    pub overview_levels: u64,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.problems.is_empty()
    }
}

/// Check every block of the file. Never panics on damaged input; damage is reported as problems.
pub fn verify<S: Source>(src: S) -> Report {
    let notes = RefCell::new(vec![]);
    let warn = |m: &str| notes.borrow_mut().push(m.to_owned());
    let mut rep = Report::default();
    let r = match Reader::open_with(
        src,
        &Options {
            warn: &warn,
            ..Default::default()
        },
    ) {
        Ok(r) => r,
        Err(e) => {
            rep.problems.push(format!("cannot open: {e}"));
            rep.notes = notes.into_inner();
            return rep;
        }
    };
    rep.notes = notes.into_inner();
    rep.finalized = r.is_finalized();
    if r.ignored_tail() > 0 {
        rep.problems.push(format!(
            "{} bytes after the last commit are not part of any commit",
            r.ignored_tail()
        ));
    }
    if !r.is_finalized() {
        rep.notes
            .push("the file has no root index (not finalized)".into());
    }
    rep.problems
        .extend(r.channels().iter().filter_map(crate::reader::enum_problem));
    let mut p = |m: String| rep.problems.push(m);
    check(
        &r,
        &mut p,
        &mut rep.segments,
        &mut rep.pages,
        &mut rep.samples,
        &mut rep.overview_levels,
    );
    rep
}

fn check<S: Source>(
    r: &Reader<S>,
    p: &mut impl FnMut(String),
    segs: &mut u64,
    pages: &mut u64,
    samples: &mut u64,
    levels: &mut u64,
) {
    let groups = r.channels().len().div_ceil(64);
    let mut last_time = vec![f64::NEG_INFINITY; r.channels().len()];
    let mut prev_commit = 0u64;
    let mut dir_copy = vec![];
    for (j, seg) in r.segments().iter().enumerate() {
        *segs += 1;
        let dir = match r.directory(j) {
            Ok(d) => d,
            Err(e) => return p(format!("segment {j}: directory: {e}")),
        };
        if r.dirs_copy().is_some() {
            match r.raw(seg.dir, 12 * groups) {
                Ok(d) => dir_copy.extend(d),
                Err(e) => p(format!("segment {j}: directory: {e}")),
            }
        }
        // The commit block that follows the directory.
        let at = seg.dir + 12 * groups as u64;
        match r
            .raw(at, FOOTER as usize)
            .and_then(|b| content(&b, "commit").map(<[u8]>::to_vec))
        {
            Ok(c) => {
                if &c[..4] != b"CMT3"
                    || f64_at(&c, 4).to_bits() != seg.start.to_bits()
                    || f64_at(&c, 12).to_bits() != seg.end.to_bits()
                    || u64_at(&c, 20) != seg.dir
                    || u64_at(&c, 28) != prev_commit
                {
                    p(format!(
                        "segment {j}: commit block does not match the root index"
                    ));
                }
            }
            Err(e) => p(format!("segment {j}: {e}")),
        }
        prev_commit = at;
        let mut ptrs = vec![];
        for g in 0..groups {
            let (off, len) = (u64_at(&dir, 12 * g), u32_at(&dir, 12 * g + 8) as usize);
            if len == 0 {
                if off != 0 {
                    p(format!(
                        "segment {j} group {g}: empty pointer with an offset"
                    ));
                }
                continue;
            }
            if off < r.lower(j) || off.saturating_add(len as u64) > seg.dir || len > MAX_READ {
                p(format!(
                    "segment {j} group {g}: index pointer out of bounds"
                ));
                continue;
            }
            ptrs.push((g, off, len));
        }
        let raw_idx = match r.raw_many(&ptrs.iter().map(|&(_, o, l)| (o, l)).collect::<Vec<_>>()) {
            Ok(x) => x,
            Err(e) => return p(format!("segment {j}: {e}")),
        };
        // Page entries that passed the bounds checks: (channel, count, first, last, width, t, v).
        let mut list = vec![];
        for ((g, off, _), raw) in ptrs.iter().zip(&raw_idx) {
            let idx = match content(raw, "group index").and_then(|c| unzip(c, MAX_META)) {
                Ok(i) => i,
                Err(e) => {
                    p(format!("segment {j} group {g}: {e}"));
                    continue;
                }
            };
            if idx.len() % 44 != 0 {
                p(format!("segment {j} group {g}: index has a partial entry"));
                continue;
            }
            for e in idx.chunks_exact(44) {
                let local = u16_at(e, 0) as usize;
                if local >= 64 {
                    p(format!(
                        "segment {j} group {g}: local channel {local} is not below 64"
                    ));
                    continue;
                }
                let id = g * 64 + local;
                let n = u16_at(e, 2) as usize;
                let (tp, tk, vp, vk) = (
                    u64_at(e, 20),
                    u32_at(e, 28) as usize,
                    u64_at(e, 32),
                    u32_at(e, 40) as usize,
                );
                let w = match r.channels().get(id).map(|c| c.kind) {
                    Some(Kind::Can) => CAN_WIDTH,
                    Some(Kind::Numeric) => 8,
                    None => {
                        p(format!("segment {j}: page for unknown channel {id}"));
                        continue;
                    }
                };
                if !(1..=MAX_PAGE).contains(&n)
                    || tp < r.lower(j)
                    || !(5..=5 + n * 8).contains(&tk)
                    || !(5..=5 + n * w).contains(&vk)
                    || tp.checked_add(tk as u64).is_none_or(|e| e > vp)
                    || vp.saturating_add(vk as u64) > *off
                {
                    p(format!(
                        "segment {j} channel {:?}: page entry is out of bounds",
                        r.channels()[id].name
                    ));
                    continue;
                }
                list.push((id, n, f64_at(e, 4), f64_at(e, 12), w, (tp, tk), (vp, vk)));
            }
        }
        let mut wants = vec![];
        for x in &list {
            wants.push(x.5);
            wants.push(x.6);
        }
        let blocks = match r.raw_many(&wants) {
            Ok(b) => b,
            Err(e) => return p(format!("segment {j}: {e}")),
        };
        // Pages of one channel are checked in file order, which is time order.
        for (k, &(id, n, first, last, w, _, _)) in list.iter().enumerate() {
            let at = format!("segment {j} channel {:?}", r.channels()[id].name);
            *pages += 1;
            *samples += n as u64;
            let times =
                match content(&blocks[2 * k], "timestamp page").and_then(|b| decode(b, n, 8)) {
                    Ok(t) => floats(&t),
                    Err(e) => {
                        p(format!("{at}: {e}"));
                        continue;
                    }
                };
            if let Err(e) = content(&blocks[2 * k + 1], "value page").and_then(|b| decode(b, n, w))
            {
                p(format!("{at}: {e}"));
            }
            if times[0].to_bits() != first.to_bits() || times[n - 1].to_bits() != last.to_bits() {
                p(format!("{at}: page times do not match the index"));
            }
            if times.iter().any(|t| !t.is_finite()) {
                p(format!("{at}: non-finite timestamp"));
            }
            if times.windows(2).any(|x| x[1] < x[0]) || times[0] < last_time[id] {
                p(format!("{at}: timestamps go backwards"));
            }
            if times[0] < seg.start || times[n - 1] > seg.end {
                p(format!("{at}: page times fall outside the segment"));
            }
            last_time[id] = last_time[id].max(times[n - 1]);
        }
    }
    if let Some(copy) = r.dirs_copy() {
        if copy != dir_copy.as_slice() {
            p("directory copy (DIR3) differs from the directories".into());
        }
    }
    if r.overview_ref().is_some() {
        match r.overview_levels() {
            Ok(list) => {
                for l in list {
                    *levels += 1;
                    match r.overview_points(&l) {
                        Ok((t, _)) if t.windows(2).any(|x| x[1] < x[0]) => p(format!(
                            "overview of channel {} ({} bins): times go backwards",
                            l.channel, l.bins
                        )),
                        Ok(_) => {}
                        Err(e) => p(format!(
                            "overview of channel {} ({} bins): {e}",
                            l.channel, l.bins
                        )),
                    }
                }
            }
            Err(e) => p(format!("overview index: {e}")),
        }
    }
}
