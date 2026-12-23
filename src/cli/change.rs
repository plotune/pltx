//! How much a channel changed between two recordings, for `pltx compare`.

use crate::Stats;

/// Statistics of one side: the usual ones, the standard deviation, and the seconds they cover.
pub(super) struct Side {
    pub stats: Stats,
    pub std: f64,
    pub secs: f64,
}

/// `percent` is 0 when noise alone explains the difference, and infinite when only one side has values.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Change {
    pub percent: f64,
    /// What changed most.
    pub what: &'static str,
    /// Any difference at all, however small.
    pub any: bool,
}

/// Distance of two values, or 0 when they differ by no more than rounding to a 32-bit float explains.
fn distance(x: f64, y: f64) -> f64 {
    let d = (y - x).abs();
    let whole = x.fract() == 0.0 && y.fract() == 0.0;
    if !whole && d <= 6e-8 * x.abs().max(y.abs()) {
        0.0
    } else {
        d
    }
}

pub(super) fn change(a: &Side, b: &Side) -> Change {
    let finite = |s: &Side| (s.stats.count - s.stats.non_finite) as f64;
    let (na, nb) = (finite(a), finite(b));
    let values = |s: &Stats| Some((s.min?, s.max?, s.mean?));
    let (Some((a0, a1, am)), Some((b0, b1, bm))) = (values(&a.stats), values(&b.stats)) else {
        let any = na != nb || (a.stats.count == 0) != (b.stats.count == 0);
        return Change {
            percent: if any { f64::INFINITY } else { 0.0 },
            what: "no data",
            any,
        };
    };
    let std = a.std.max(b.std);
    let (min, max) = (distance(a0, b0), distance(a1, b1));
    // The mean of a very large constant is rounded, depending on the number of samples.
    let mean = if std == 0.0 && min.max(max) == 0.0 {
        0.0
    } else {
        distance(am, bm)
    };
    // Three standard errors of a difference between two means: what noise does, more so with few samples.
    let noise = 3.0 * (1.0 / na + 1.0 / nb).sqrt();
    let mut parts = vec![];
    if std == 0.0 || !(a.std + b.std).is_finite() {
        let level = am.abs().max(bm.abs());
        let whole = if na.min(nb) > 1.0 { 1.0 } else { mean / level };
        if min.max(max).max(mean) > 0.0 {
            parts.push(("value", whole));
        }
    } else {
        parts.push(("mean", mean / std - noise));
        // The extremes are single samples: even in a long recording, noise moves them by about one deviation.
        parts.push(("min", min / std - 2.0));
        parts.push(("max", max / std - 2.0));
        parts.push(("spread", (a.std - b.std).abs() / std - noise));
    }
    let mut lost = 0.0;
    if a.secs > 0.0 && b.secs > 0.0 {
        // Samples per second, so that a shorter recording is no change; nor is one sample more or less in a file.
        let ratio = b.secs / a.secs;
        let expected = na * ratio;
        lost = ((expected - nb).abs() - ratio.max(1.0)).max(0.0) / expected.max(nb);
        // Three standard errors of the difference of two counts, for channels written on events.
        let counting = 3.0 * (na * ratio * ratio + nb).sqrt() / expected.max(nb);
        parts.push(("samples", lost - counting));
    }
    if (a.stats.non_finite == 0) != (b.stats.non_finite == 0) {
        parts.push(("non-finite", 1.0));
    }
    let any = min + max + mean + lost > 0.0
        || (a.std - b.std).abs() > 1e-6 * std
        || a.stats.non_finite != b.stats.non_finite;
    let (what, part) = parts
        .into_iter()
        .fold(("", 0.0), |best, p| if p.1 > best.1 { p } else { best });
    Change {
        percent: 100.0 * part,
        what,
        any,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn side(v: &[f64], secs: f64) -> Side {
        let ok: Vec<f64> = v.iter().copied().filter(|x| x.is_finite()).collect();
        let n = ok.len() as f64;
        // Updated sample by sample, like the library does, so that constants have a deviation of exactly 0.
        let (mut mean, mut squares) = (0.0, 0.0);
        for (i, x) in ok.iter().enumerate() {
            let d = x - mean;
            mean += d / (i + 1) as f64;
            squares += d * (x - mean);
        }
        let some = |x: f64| (n > 0.0).then_some(x);
        Side {
            std: (squares / n).sqrt(),
            stats: Stats {
                count: v.len() as u64,
                non_finite: (v.len() - ok.len()) as u64,
                min: some(ok.iter().copied().fold(f64::INFINITY, f64::min)),
                max: some(ok.iter().copied().fold(f64::NEG_INFINITY, f64::max)),
                mean: some(mean),
            },
            secs,
        }
    }
    fn of(a: &[f64], b: &[f64]) -> Change {
        change(&side(a, 10.0), &side(b, 10.0))
    }
    /// Repeatable noise with a standard deviation of about 1.
    fn noise(seed: u64, n: usize) -> Vec<f64> {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as f64 / u64::MAX as f64
        };
        (0..n)
            .map(|_| (0..12).map(|_| next()).sum::<f64>() - 6.0)
            .collect()
    }

    #[test]
    fn noise_alone_is_no_change() {
        for n in [30, 1000, 10_000] {
            let hits = (1..=50)
                .filter(|&k| of(&noise(k, n), &noise(k + 100, n)).percent >= 10.0)
                .count();
            assert!(hits <= 3, "{hits} of 50 with {n} samples");
        }
    }

    #[test]
    fn each_part_is_found_and_named() {
        let base = noise(1, 5000);
        let with = |f: &dyn Fn(usize, f64) -> f64| -> Vec<f64> {
            base.iter().enumerate().map(|(i, &v)| f(i, v)).collect()
        };
        for (what, v) in [
            ("mean", with(&|_, v| v + 0.5)),
            ("mean", with(&|_, v| v - 0.5)),
            ("spread", with(&|_, v| v * 1.5)),
            ("spread", with(&|_, v| v / 1.5)),
            ("min", with(&|i, v| if i == 9 { -20.0 } else { v })),
            ("max", with(&|i, v| if i == 9 { 20.0 } else { v })),
            ("samples", base[..3000].to_vec()),
            ("non-finite", with(&|i, v| if i < 9 { f64::NAN } else { v })),
            ("no data", vec![f64::NAN; 5000]),
        ] {
            for c in [of(&base, &v), of(&v, &base)] {
                assert_eq!(c.what, what, "{c:?}");
                assert!(c.percent >= 10.0 && c.any, "{c:?}");
            }
        }
        assert!(!of(&base, &base).any);
        // Exact numbers: a shift counts against the larger deviation, less 3 standard errors or 2 deviations.
        let s = |mean, max, std| Side {
            stats: Stats {
                count: 1800,
                non_finite: 0,
                min: Some(-9.0),
                max: Some(max),
                mean: Some(mean),
            },
            std,
            secs: 10.0,
        };
        let near = |c: Change, p: f64| assert!((c.percent - p).abs() < 1e-9, "{c:?}");
        near(change(&s(0.0, 9.0, 1.0), &s(1.0, 9.0, 2.0)), 40.0);
        near(change(&s(0.0, 9.0, 2.0), &s(0.0, 19.0, 2.0)), 300.0);
    }

    #[test]
    fn lost_samples_are_found_even_when_few_are_left() {
        let v = noise(1, 6000);
        let samples = |a: usize, b: usize| of(&vec![1.0; a], &vec![1.0; b]);
        for c in [of(&v, &v[..9]), samples(60, 12), samples(12, 60)] {
            assert!(c.what == "samples" && c.percent > 30.0, "{c:?}");
        }
        // A channel written on events: a few more or less are no change, but they are a difference.
        let c = samples(40, 47);
        assert!(c.percent == 0.0 && c.any, "{c:?}");
    }

    #[test]
    fn a_spike_in_both_files_does_not_hide_a_new_level() {
        let run = |level: f64, seed| -> Vec<f64> {
            let mut v: Vec<f64> = noise(seed, 60_000)
                .iter()
                .enumerate()
                .map(|(i, n)| if i < 4000 { 0.0 } else { level } + 0.02 * n)
                .collect();
            v[4000..4010].fill(1000.0);
            v
        };
        assert_eq!(of(&run(10.0, 1), &run(12.0, 2)).what, "mean");
    }

    #[test]
    fn constants_rounding_and_single_samples() {
        let c = of(&[24.0; 9], &[25.0; 9]);
        assert_eq!((c.what, c.percent), ("value", 100.0));
        assert!(!of(&[3.3; 9], &[3.3f32 as f64; 9]).any);
        assert!(of(&[123_456_789.0; 9], &[123_456_790.0; 9]).any);
        assert_eq!(of(&[-1e308; 9], &[1e308; 9]).percent, 100.0);
        // One sample a side says little: compare it with the level.
        assert_eq!(of(&[4.0], &[5.0]).percent, 20.0);
        assert!(!of(&[], &[]).any);
        assert!(of(&[f64::NAN; 9], &[]).any);
        let id = 1_767_225_600_123_456_789_i64 as f64;
        let mut long = side(&[id; 9], 9.0);
        long.stats.mean = Some(id - 256.0);
        assert!(!change(&long, &side(&[id; 9], 9.0)).any);
        assert!(of(&[3.3; 9], &[3.300001; 9]).any);
    }

    #[test]
    fn length_alone_is_no_change() {
        let v = noise(1, 5000);
        let short = change(&side(&[1.0; 1000], 9.99), &side(&[1.0; 2000], 19.99));
        assert!(!short.any, "{short:?}");
        let c = change(&side(&v, 10.0), &side(&v[..2500], 5.0));
        assert_eq!(c.percent, 0.0, "{c:?}");
    }
}
