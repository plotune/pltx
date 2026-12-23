//! How much a channel changed between two recordings, for `pltx compare`.

use crate::analysis::Blocks;
use crate::Stats;

/// Stretches of time that each side is cut into to estimate its noise. A power of two, at least 8.
pub(super) const BLOCKS: usize = 32;

/// Statistics of one side, sums over `BLOCKS` stretches as long as those of the other side, and the seconds covered.
#[derive(Default)]
pub(super) struct Side {
    pub stats: Stats,
    pub blocks: Blocks,
    pub secs: f64,
}

/// `percent` is 0 when noise alone explains the difference, and infinite when only one side has values.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Change {
    pub percent: f64,
    /// What changed most.
    pub what: &'static str,
    /// The same if every sample were independent: larger where only slow noise explains the difference. A fault in a
    /// part of the run looks like slow noise too.
    pub possible: (&'static str, f64),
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

/// Largest standard error of the mean of `v`, seen over stretches of one, two and four blocks. Samples that follow each
/// other closely, like those of a slow signal, are not independent; the means of long stretches nearly are.
fn standard_error(v: &[Option<f64>]) -> Option<f64> {
    let mut largest = None;
    for size in [1, 2, 4] {
        let means: Vec<f64> = v
            .chunks(size)
            .filter_map(|c| Some(c.iter().copied().sum::<Option<f64>>()? / size as f64))
            .collect();
        let n = means.len() as f64;
        if n < 4.0 {
            continue;
        }
        let mean = means.iter().sum::<f64>() / n;
        let squares: f64 = means.iter().map(|x| (x - mean).powi(2)).sum();
        let error = (squares / (n - 1.0) / n).sqrt();
        largest = Some(error.max(largest.unwrap_or(0.0)));
    }
    largest
}

/// Standard error of the difference between the means of two sides, given the value of each block; 0 when unknown.
///
/// Two estimates, of which the smaller counts: the difference block by block, in which a course that both runs follow
/// cancels out, and the steadier side on its own, so that a step in one run is not taken for noise.
fn difference_error(a: &[Option<f64>], b: &[Option<f64>]) -> f64 {
    let pairs: Vec<Option<f64>> = a.iter().zip(b).map(|(x, y)| Some((*y)? - (*x)?)).collect();
    let paired = standard_error(&pairs);
    let own = standard_error(a)
        .zip(standard_error(b))
        .map(|(x, y)| x.min(y) * 2f64.sqrt());
    match (paired, own) {
        (Some(x), Some(y)) => x.min(y),
        (x, y) => x.or(y).unwrap_or(0.0),
    }
}

/// Mean of each block, and mean square of the distance from the mean of the whole side.
fn block_values(s: &Side) -> [Vec<Option<f64>>; 2] {
    let origin = s.blocks.origin;
    let mean = s.stats.mean.unwrap_or(0.0) - origin;
    let values = |f: &dyn Fn(f64, f64) -> f64| -> Vec<Option<f64>> {
        let block = |k: &crate::analysis::Block| f(k.sum / k.n, k.squares / k.n);
        let list = s.blocks.list.iter();
        list.map(|k| (k.n > 0.0).then(|| block(k))).collect()
    };
    [
        values(&|sum, _| sum + origin),
        values(&|sum, squares| squares - 2.0 * mean * sum + mean * mean),
    ]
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
            possible: ("", 0.0),
            any,
        };
    };
    let (sa, sb) = (a.stats.std.unwrap_or(0.0), b.stats.std.unwrap_or(0.0));
    let std = sa.max(sb);
    let (min, max) = (distance(a0, b0), distance(a1, b1));
    // The mean of a very large constant is rounded, depending on the number of samples.
    let mean = if std == 0.0 && min.max(max) == 0.0 {
        0.0
    } else {
        distance(am, bm)
    };
    // What noise does to a mean or a deviation: three standard errors of the difference. At least those of independent
    // samples, more so with few of them.
    let independent = 3.0 * (1.0 / na + 1.0 / nb).sqrt();
    let [ma, va] = block_values(a);
    let [mb, vb] = block_values(b);
    let noise_mean = independent.max(3.0 * difference_error(&ma, &mb) / std);
    let noise_spread = independent.max(3.0 * difference_error(&va, &vb) / (sa + sb) / std);
    // Changes that no noise of a mean or deviation can explain.
    let mut parts = vec![];
    if std == 0.0 || !(sa + sb).is_finite() {
        let level = am.abs().max(bm.abs());
        let whole = if na.min(nb) > 1.0 { 1.0 } else { mean / level };
        if min.max(max).max(mean) > 0.0 {
            parts.push(("value", whole));
        }
    } else {
        // The extremes are single samples: even in a long recording, noise moves them by about one deviation.
        parts.push(("min", min / std - 2.0));
        parts.push(("max", max / std - 2.0));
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
        || (sa - sb).abs() > 1e-6 * std
        || a.stats.non_finite != b.stats.non_finite;
    let largest = |noise_mean: f64, noise_spread: f64| {
        let mut parts = parts.clone();
        if std > 0.0 && (sa + sb).is_finite() {
            parts.push(("mean", mean / std - noise_mean));
            parts.push(("spread", (sa - sb).abs() / std - noise_spread));
        }
        let (what, part) = parts
            .into_iter()
            .fold(("", 0.0), |best, p| if p.1 > best.1 { p } else { best });
        (what, 100.0 * part)
    };
    let (what, percent) = largest(noise_mean, noise_spread);
    Change {
        percent,
        what,
        possible: largest(independent, independent),
        any,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Samples spread evenly over `secs` seconds, with blocks as long as `BLOCKS` of them in `shorter` seconds.
    fn side_of(v: &[f64], secs: f64, shorter: f64) -> Side {
        use crate::{numeric_channel, Bytes, Reader, Writer, WriterOptions};
        let mut w = Writer::new(
            vec![],
            &[numeric_channel("v", None)],
            &WriterOptions::default(),
        )
        .unwrap();
        let t: Vec<f64> = (0..v.len())
            .map(|i| secs * i as f64 / v.len() as f64)
            .collect();
        w.push_many(0, &t, v).unwrap();
        let r = Reader::open(Bytes(w.finish().unwrap())).unwrap();
        let block = shorter / BLOCKS as f64;
        let (stats, blocks) =
            crate::analysis::stats_blocks(&r, 0, 0.0, secs, BLOCKS, block).unwrap();
        Side {
            stats,
            blocks,
            secs,
        }
    }
    fn side(v: &[f64], secs: f64) -> Side {
        side_of(v, secs, secs)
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
                std: Some(std),
                ..Default::default()
            },
            secs: 10.0,
            ..Default::default()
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

    /// Noise in which each sample follows the one before it for about `samples` samples.
    fn slow_noise(seed: u64, n: usize, samples: f64) -> Vec<f64> {
        let keep = (-1.0 / samples).exp();
        let mut x = 0.0;
        let noise = noise(seed, n + 1000).into_iter().map(|e| {
            x = keep * x + (1.0 - keep * keep).sqrt() * e;
            x
        });
        noise.skip(1000).collect()
    }

    #[test]
    fn slow_noise_is_no_change_but_faults_in_it_are() {
        let n = 6000;
        let pairs = |f: &dyn Fn(usize, f64) -> f64| -> usize {
            let changed = |k: &u64| {
                let b = slow_noise(k + 100, n, 100.0);
                let b: Vec<f64> = b.iter().enumerate().map(|(i, &v)| f(i, v)).collect();
                of(&slow_noise(*k, n, 100.0), &b).percent >= 10.0
            };
            (1..=20).filter(changed).count()
        };
        let hits = pairs(&|_, v| v);
        assert!(hits <= 2, "{hits} false hits of 20");
        let found = [pairs(&|_, v| v + 1.5), pairs(&|_, v| v * 2.0)];
        assert!(found[0] >= 19 && found[1] >= 19, "{found:?} of 20");
    }

    #[test]
    fn a_step_or_a_shift_of_a_common_course_is_no_noise() {
        let n = 6000;
        let with = |seed, f: &dyn Fn(f64) -> f64| -> Vec<f64> {
            let v = noise(seed, n);
            let at = |(i, v): (usize, &f64)| 0.2 * v + f(i as f64 / n as f64);
            v.iter().enumerate().map(at).collect()
        };
        // One run steps up for its last third, the other stays level.
        let step = |x: f64| if x > 0.68 { 3.0 } else { 0.0 };
        assert!(of(&with(1, &|_| 5.0), &with(2, &|x| 5.0 + step(x))).percent > 50.0);
        // Both runs warm up from 20 to 90; one is 5 warmer throughout, a quarter of the deviation.
        let warm = |x: f64| 20.0 + 70.0 * x;
        let c = of(&with(1, &warm), &with(2, &|x| warm(x) + 5.0));
        assert!(c.what == "mean" && c.percent > 15.0, "{c:?}");
    }

    /// What the noise estimate cannot tell from slow noise must still be named.
    #[test]
    fn faults_in_a_part_of_the_run_stay_possible() {
        let n = 6000;
        let course = |x: f64| 1500.0 + 1400.0 * (x * 20.0).sin();
        let run = |seed, f: &dyn Fn(f64) -> f64| -> Vec<f64> {
            let v = noise(seed, n);
            let at = |(i, v): (usize, &f64)| 5.0 * v + f(i as f64 / n as f64);
            v.iter().enumerate().map(at).collect()
        };
        let a = run(1, &course);
        for b in [
            run(2, &|x| course(x) * if x > 0.5 { 0.4 } else { 1.0 }),
            run(2, &|x| course(x) * 0.75),
            run(2, &|x| course(x) - if x > 0.65 { 600.0 } else { 0.0 }),
        ] {
            let c = of(&a, &b);
            assert!(c.possible.1 >= 10.0, "{c:?}");
        }
    }

    #[test]
    fn a_channel_in_a_part_of_the_run_has_a_noise_estimate() {
        // Values in 12 of 32 blocks: too few for the longest stretches, enough for the others.
        let part = |seed| -> Vec<Option<f64>> {
            let v = slow_noise(seed, 12, 0.1);
            (0..32).map(|i| (i >= 20).then(|| v[i - 20])).collect()
        };
        assert!(difference_error(&part(1), &part(2)) > 0.1);
    }

    #[test]
    fn slow_noise_needs_the_long_stretches() {
        // Eight values, each held for four blocks: the error is that of 8 samples, not of 32.
        let held = noise(7, 8);
        let v: Vec<Option<f64>> = (0..32).map(|i| Some(held[i / 4])).collect();
        let mean = held.iter().sum::<f64>() / 8.0;
        let squares: f64 = held.iter().map(|x| (x - mean).powi(2)).sum();
        let error = standard_error(&v).unwrap();
        assert!(
            (error - (squares / 7.0 / 8.0).sqrt()).abs() < 1e-9,
            "{error}"
        );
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
        let short = change(
            &side_of(&[1.0; 1000], 9.99, 9.99),
            &side_of(&[1.0; 2000], 19.99, 9.99),
        );
        assert!(!short.any, "{short:?}");
        let c = change(&side_of(&v, 10.0, 5.0), &side_of(&v[..2500], 5.0, 5.0));
        assert_eq!(c.percent, 0.0, "{c:?}");
    }
}
