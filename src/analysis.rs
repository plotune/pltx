//! Statistics and overviews of numeric channels.

use crate::format::{ensure, floats};
use crate::reader::{Kind, Reader};
use crate::source::Source;
use std::io;

/// Statistics over raw samples. Non-finite values are counted but left out of min, max and mean.
#[derive(Clone, Debug, PartialEq)]
pub struct Stats {
    pub count: u64,
    pub non_finite: u64,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub mean: Option<f64>,
}

pub fn stats<S: Source>(r: &Reader<S>, id: usize, a: f64, b: f64) -> io::Result<Stats> {
    ensure(
        r.channels().get(id).map(|c| c.kind) == Some(Kind::Numeric),
        "statistics need a numeric channel",
    )?;
    let (mut n, mut bad, mut sum, mut c) = (0u64, 0u64, 0f64, 0f64);
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    r.pages(id, a, b, |p| {
        for v in floats(&p.values) {
            if !v.is_finite() {
                bad += 1;
                continue;
            }
            n += 1;
            lo = lo.min(v);
            hi = hi.max(v);
            // Kahan summation keeps the mean exact enough for long recordings.
            let y = v - c;
            let t = sum + y;
            c = (t - sum) - y;
            sum = t;
        }
        Ok(true)
    })?;
    let some = |x: f64| (n > 0).then_some(x);
    Ok(Stats {
        count: n + bad,
        non_finite: bad,
        min: some(lo),
        max: some(hi),
        mean: some(sum / n as f64),
    })
}

/// One bin of an overview: the first, smallest, largest and last finite value whose time falls in [start, end).
#[derive(Clone, Debug, PartialEq)]
pub struct Bin {
    pub start: f64,
    pub end: f64,
    pub first: f64,
    pub min: f64,
    pub max: f64,
    pub last: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverviewSource {
    /// Built from the stored overview index (OVR3).
    Index,
    /// Built by reading every raw sample.
    Scan,
}

#[derive(Clone, Debug)]
pub struct Overview {
    pub source: OverviewSource,
    /// Empty bins are left out.
    pub bins: Vec<Bin>,
}

/// Fold (time, value) points into `count` equal bins over [a, b]. The last bin includes b.
fn fold(
    points: impl Iterator<Item = (f64, f64)>,
    a: f64,
    b: f64,
    count: usize,
    out: &mut [Option<Bin>],
) {
    let width = (b - a) / count as f64;
    for (t, v) in points {
        if !v.is_finite() || t < a || t > b {
            continue;
        }
        let k = if width > 0.0 {
            (((t - a) / width) as usize).min(count - 1)
        } else {
            0
        };
        match &mut out[k] {
            Some(bin) => {
                bin.min = bin.min.min(v);
                bin.max = bin.max.max(v);
                bin.last = v;
            }
            slot => {
                let start = a + width * k as f64;
                let end = if k + 1 == count {
                    b
                } else {
                    a + width * (k + 1) as f64
                };
                *slot = Some(Bin {
                    start,
                    end,
                    first: v,
                    min: v,
                    max: v,
                    last: v,
                })
            }
        }
    }
}

/// An overview of channel `id` over [a, b] in `count` bins. The stored overview index is used when it covers the request
/// exactly (the whole recording, a bin count that divides a stored level); otherwise, if `scan` is true, raw samples
/// are read. Overviews are for display and search: compute means and other statistics from raw samples.
pub fn overview<S: Source>(
    r: &Reader<S>,
    id: usize,
    a: f64,
    b: f64,
    count: usize,
    scan: bool,
) -> io::Result<Option<Overview>> {
    ensure(
        r.channels().get(id).map(|c| c.kind) == Some(Kind::Numeric),
        "overviews need a numeric channel",
    )?;
    ensure(
        (1..=1 << 20).contains(&count),
        "bin count must be between 1 and 1,048,576",
    )?;
    let Some((lo, hi)) = r.span() else {
        return Ok(Some(Overview {
            source: OverviewSource::Scan,
            bins: vec![],
        }));
    };
    let (a, b) = (a.max(lo), b.min(hi));
    if a > b {
        return Ok(Some(Overview {
            source: OverviewSource::Scan,
            bins: vec![],
        }));
    }
    let mut out = vec![None; count];
    let whole = a == lo && b == hi;
    let level = r
        .overview_levels()?
        .into_iter()
        .filter(|l| l.channel == id && whole && l.bins % count == 0)
        .min_by_key(|l| l.bins);
    if let Some(level) = level {
        let (t, v) = r.overview_points(&level)?;
        fold(t.into_iter().zip(v), a, b, count, &mut out);
        return Ok(Some(Overview {
            source: OverviewSource::Index,
            bins: out.into_iter().flatten().collect(),
        }));
    }
    if !scan {
        return Ok(None);
    }
    r.pages(id, a, b, |p| {
        fold(
            p.times.iter().copied().zip(floats(&p.values)),
            a,
            b,
            count,
            &mut out,
        );
        Ok(true)
    })?;
    Ok(Some(Overview {
        source: OverviewSource::Scan,
        bins: out.into_iter().flatten().collect(),
    }))
}
