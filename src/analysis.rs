//! Statistics and overviews of numeric channels.

use crate::format::{ensure, floats};
use crate::reader::{Kind, Reader};
use crate::source::Source;
use std::io;

/// Statistics over raw samples. Non-finite values are counted but left out of the rest.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Stats {
    pub count: u64,
    pub non_finite: u64,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub mean: Option<f64>,
    /// Standard deviation of the samples (divided by their number, not by one less). Not finite when it overflows.
    pub std: Option<f64>,
    /// Time stored in the file of the first sample that has the minimum, and the maximum.
    pub min_at: Option<f64>,
    pub max_at: Option<f64>,
}

/// Count, sum and sum of squares of the samples in one stretch of time, as distances from the channel's first value.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Block {
    pub n: f64,
    pub sum: f64,
    pub squares: f64,
}

/// Blocks of equal length from the start of the window, and the value their sums count from.
#[derive(Clone, Debug, Default)]
pub(crate) struct Blocks {
    pub origin: f64,
    pub list: Vec<Block>,
}

pub fn stats<S: Source>(r: &Reader<S>, id: usize, a: f64, b: f64) -> io::Result<Stats> {
    Ok(stats_blocks(r, id, a, b, 0, 0.0)?.0)
}

/// `stats`, with sums over `blocks` stretches of `secs` seconds from `a` on. Samples after the last stretch are in the
/// statistics only.
pub(crate) fn stats_blocks<S: Source>(
    r: &Reader<S>,
    id: usize,
    a: f64,
    b: f64,
    blocks: usize,
    secs: f64,
) -> io::Result<(Stats, Blocks)> {
    ensure(
        r.channels().get(id).map(|c| c.kind) == Some(Kind::Numeric),
        "statistics need a numeric channel",
    )?;
    let (mut n, mut bad, mut sum, mut c, mut run) = (0u64, 0u64, 0f64, 0f64, 0f64);
    let (mut lo, mut hi) = ((f64::INFINITY, 0.0), (f64::NEG_INFINITY, 0.0));
    let mut squares = 0f64;
    let mut sums = Blocks {
        origin: 0.0,
        list: vec![Block::default(); blocks],
    };
    r.pages(id, a, b, |p| {
        for (&t, v) in p.times.iter().zip(floats(&p.values)) {
            if !v.is_finite() {
                bad += 1;
                continue;
            }
            if n == 0 {
                sums.origin = v;
            }
            n += 1;
            if v < lo.0 {
                lo = (v, t);
            }
            if v > hi.0 {
                hi = (v, t);
            }
            // Neumaier summation keeps the mean exact enough for long recordings; the running mean
            // takes over when the sum overflows (values near the f64 limit).
            let total = sum + v;
            c += if sum.abs() >= v.abs() {
                (sum - total) + v
            } else {
                (v - total) + sum
            };
            sum = total;
            let d = v - run;
            run += d / n as f64;
            squares += d * (v - run);
            if let Some(k) = sums.list.get_mut(((t - a) / secs) as usize) {
                let d = v - sums.origin;
                k.n += 1.0;
                k.sum += d;
                k.squares += d * d;
            }
        }
        Ok(true)
    })?;
    let some = |x: f64| (n > 0).then_some(x);
    let stats = Stats {
        count: n + bad,
        non_finite: bad,
        min: some(lo.0),
        max: some(hi.0),
        mean: some(if (sum + c).is_finite() {
            (sum + c) / n as f64
        } else {
            run
        }),
        std: some((squares / n as f64).sqrt()),
        min_at: some(lo.1),
        max_at: some(hi.1),
    };
    Ok((stats, sums))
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

/// Left edge of bin `k` when [lo, hi] is cut into `bins` equal bins. Writers and readers share this so the
/// stored overview and a scan put every sample in the same bin.
pub(crate) fn edge(lo: f64, hi: f64, bins: usize, k: usize) -> f64 {
    if k >= bins {
        return hi;
    }
    lo + (hi - lo) * k as f64 / bins as f64
}

/// The bin of time `t` in [lo, hi] cut into `bins` equal bins: left edge included, right edge excluded except at hi.
pub(crate) fn bin_of(t: f64, lo: f64, hi: f64, bins: usize) -> usize {
    if hi <= lo || bins <= 1 {
        return 0;
    }
    let mut k = ((((t - lo) / (hi - lo)) * bins as f64) as usize).min(bins - 1);
    while k > 0 && t < edge(lo, hi, bins, k) {
        k -= 1;
    }
    while k + 1 < bins && t >= edge(lo, hi, bins, k + 1) {
        k += 1;
    }
    k
}

/// Fold (time, value) points into `count` bins over [a, b]; `bin` gives each point's bin.
fn fold(
    points: impl Iterator<Item = (f64, f64)>,
    a: f64,
    b: f64,
    count: usize,
    bin: impl Fn(f64) -> usize,
    out: &mut [Option<Bin>],
) {
    for (t, v) in points {
        if !v.is_finite() || t < a || t > b {
            continue;
        }
        let k = bin(t);
        match &mut out[k] {
            Some(bin) => {
                bin.min = bin.min.min(v);
                bin.max = bin.max.max(v);
                bin.last = v;
            }
            slot => {
                *slot = Some(Bin {
                    start: edge(a, b, count, k),
                    end: edge(a, b, count, k + 1),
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
        // Group whole stored bins, so each point lands where the writer put it.
        let per = level.bins / count;
        let bins = level.bins;
        fold(
            t.into_iter().zip(v),
            a,
            b,
            count,
            |t| bin_of(t, lo, hi, bins) / per,
            &mut out,
        );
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
            |t| bin_of(t, a, b, count),
            &mut out,
        );
        Ok(true)
    })?;
    Ok(Some(Overview {
        source: OverviewSource::Scan,
        bins: out.into_iter().flatten().collect(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{numeric_channel, Bytes, Writer, WriterOptions};

    #[test]
    fn blocks_hold_the_sums_of_their_time() {
        let cat = [numeric_channel("v", None)];
        let mut w = Writer::new(vec![], &cat, &WriterOptions::default()).unwrap();
        // One value a second: 100, 101, ... 109.
        for i in 0..10 {
            w.push(0, i as f64, 100.0 + i as f64).unwrap();
        }
        let r = Reader::open(Bytes(w.finish().unwrap())).unwrap();
        // From second 1: three blocks of 2 s, then samples that belong to no block.
        let (s, blocks) = stats_blocks(&r, 0, 1.0, 9.0, 3, 2.0).unwrap();
        assert_eq!((s.count, s.min_at, s.max_at), (9, Some(1.0), Some(9.0)));
        assert_eq!(blocks.origin, 101.0);
        let sums: Vec<_> = blocks
            .list
            .iter()
            .map(|b| (b.n, b.sum, b.squares))
            .collect();
        assert_eq!(sums, [(2.0, 1.0, 1.0), (2.0, 5.0, 13.0), (2.0, 9.0, 41.0)]);
    }
}
