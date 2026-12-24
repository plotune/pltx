mod common;

use common::overview_points;
use pltx::{
    can_channel, finalize, numeric_channel, verify, Bytes, CanFrame, Reader, Writer, WriterOptions,
    HINT,
};

const T0: f64 = 1767225600.0;

fn frame(i: u32) -> CanFrame {
    let fd = i % 5 == 0;
    CanFrame {
        id: 0x100 + i % 40,
        bus: (i % 2) as u16,
        flags: if fd { 2 } else { 0 },
        data: (0..if fd { 12 } else { (i % 9) as usize })
            .map(|k| (i as usize + k) as u8)
            .collect(),
    }
}

/// Three channels at different rates plus CAN, written with small segments so auto-commit happens often.
fn sample(segment_samples: usize) -> (Vec<u8>, Vec<(Vec<f64>, Vec<f64>)>) {
    let channels = [
        numeric_channel("speed", Some("km/h")),
        numeric_channel("gear", None),
        numeric_channel("temp", Some("degC")),
        can_channel("can0"),
    ];
    let opts = WriterOptions {
        created: Some(T0),
        segment_samples,
        hint: true,
        ..Default::default()
    };
    let mut w = Writer::new(vec![], &channels, &opts).unwrap();
    let mut want = vec![(vec![], vec![]); 3];
    let mut push = |w: &mut Writer<Vec<u8>>, id: usize, t: f64, v: f64| {
        w.push(id, t, v).unwrap();
        want[id].0.push(t);
        want[id].1.push(v);
    };
    for i in 0..20_000u32 {
        let t = T0 + i as f64 / 100.0;
        push(&mut w, 0, t, (i as f64 * 0.01).sin() * 80.0 + 80.0);
        if i % 10 == 0 {
            push(&mut w, 1, t, ((i / 2000) % 6) as f64);
        }
        if i % 100 == 0 {
            push(
                &mut w,
                2,
                t,
                if i == 500 {
                    f64::NAN
                } else {
                    20.0 + i as f64 / 1000.0
                },
            );
        }
        if i % 3 == 0 {
            w.push_can(3, t, &frame(i)).unwrap();
        }
    }
    (w.finish().unwrap(), want)
}

#[test]
fn written_files_read_back_exactly() {
    for seg in [1000, 1 << 20] {
        let (file, want) = sample(seg);
        assert!(verify(Bytes(file.clone())).ok());
        let r = Reader::open(Bytes(file.clone())).unwrap();
        assert!(r.is_finalized() && r.has_directory_copy());
        assert_eq!(r.created(), Some(T0));
        assert_eq!(r.channels()[0].unit.as_deref(), Some("km/h"));
        if seg == 1000 {
            assert!(r.segments().len() > 20);
        } else {
            assert_eq!(r.segments().len(), 1);
        }
        for (id, (t, v)) in want.iter().enumerate() {
            let (gt, gv) = r.read(id, f64::NEG_INFINITY, f64::INFINITY).unwrap();
            assert_eq!(&gt, t);
            let bits = |x: &[f64]| x.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
            assert_eq!(bits(&gv), bits(v), "channel {id}");
        }
        let can = r.read_can(3, f64::NEG_INFINITY, f64::INFINITY).unwrap();
        assert_eq!(can.len(), 6667);
        for (k, (t, f)) in can.iter().enumerate() {
            let i = 3 * k as u32;
            assert_eq!(*t, T0 + i as f64 / 100.0);
            assert_eq!(f, &frame(i));
        }
        let hint = String::from_utf8_lossy(&file[..2000]).into_owned();
        assert!(hint.contains(HINT.trim()));
    }
}

#[test]
fn cut_files_read_as_a_prefix() {
    let (file, want) = sample(1000);
    let full = Reader::open(Bytes(file.clone())).unwrap();
    let total = full.segments().len();
    let mut last = 0;
    for cut in (0..file.len()).step_by(file.len() / 300) {
        let Ok(r) = Reader::open(Bytes(file[..cut].to_vec())) else {
            continue;
        };
        let (t, _) = r.read(0, f64::NEG_INFINITY, f64::INFINITY).unwrap();
        assert_eq!(t, want[0].0[..t.len()]);
        assert!(r.segments().len() >= last && r.segments().len() <= total);
        last = r.segments().len();
    }
}

#[test]
fn finalize_adds_an_overview() {
    let (file, want) = sample(1000);
    let path = std::env::temp_dir().join(format!("pltx-write-{}.pltx", std::process::id()));
    std::fs::write(&path, &file).unwrap();
    let f = finalize(&path, false).unwrap();
    assert!(!f.already);
    assert_eq!(f.overview_levels, 3);
    assert!(finalize(&path, false).unwrap().already);
    let done = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(done[..file.len()], file[..]);
    assert!(verify(Bytes(done.clone())).ok());
    let r = Reader::open(Bytes(done)).unwrap();
    let (lo, hi) = r.span().unwrap();
    let levels = r.overview_levels().unwrap();
    assert_eq!(levels.len(), 3);
    for l in &levels {
        assert_eq!(l.bins, 1024);
        let (t, v) = &want[l.channel];
        let (ft, fv): (Vec<f64>, Vec<f64>) = t
            .iter()
            .zip(v)
            .filter(|(_, v)| v.is_finite())
            .map(|(t, v)| (*t, *v))
            .unzip();
        let expect = overview_points(&ft, &fv, lo, hi, 1024);
        assert_eq!(r.overview_points(l).unwrap(), expect);
    }
}

/// One fast channel (1 kHz, 100 s) and `slow` channels with one sample every `step` ms, finalized with `bins`. Returns
/// the reader and the (channel, bins) of the stored levels.
fn with_slow_channels(
    slow: usize,
    step: usize,
    segment_samples: usize,
    bins: &[usize],
) -> (Reader<Bytes>, Vec<(usize, usize)>) {
    let channels: Vec<_> = (0..=slow)
        .map(|i| numeric_channel(&format!("c{i}"), None))
        .collect();
    let opts = WriterOptions {
        segment_samples,
        ..Default::default()
    };
    let mut w = Writer::new(vec![], &channels, &opts).unwrap();
    for i in 0..100_000usize {
        let t = T0 + i as f64 / 1000.0;
        w.push(0, t, (i as f64 * 0.7).sin()).unwrap();
        if i % step == 0 {
            for c in 1..=slow {
                w.push(c, t, (i as f64 * 0.3 + c as f64).cos()).unwrap();
            }
        }
    }
    let path = std::env::temp_dir().join(format!(
        "pltx-gain-{}-{slow}-{step}-{segment_samples}-{}.pltx",
        std::process::id(),
        bins.len()
    ));
    std::fs::write(&path, w.finish().unwrap()).unwrap();
    let opts = pltx::FinalizeOptions {
        overview: bins.to_vec(),
        ..Default::default()
    };
    pltx::finalize_with(&path, &opts).unwrap();
    let done = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(verify(Bytes(done.clone())).ok());
    let r = Reader::open(Bytes(done)).unwrap();
    let levels = r.overview_levels().unwrap();
    let ids = levels.iter().map(|l| (l.channel, l.bins)).collect();
    (r, ids)
}

#[test]
fn an_overview_is_stored_only_where_it_saves_enough() {
    // 30 channels of 2,000 samples in one segment: their levels would repeat nearly every sample.
    let (r, ids) = with_slow_channels(30, 50, 1 << 20, &[1024]);
    assert_eq!(ids, [(0, 1024)]);
    let (lo, hi) = r.span().unwrap();
    assert!(pltx::overview(&r, 1, lo, hi, 256, false).unwrap().is_none());
    let scan = pltx::overview(&r, 1, lo, hi, 256, true).unwrap().unwrap();
    assert_eq!(scan.source, pltx::OverviewSource::Scan);
    assert_eq!(scan.bins.len(), 256);
    // At 20,000 samples a level is between a quarter and an eighth of its channel, so it is left out as well.
    let (_, ids) = with_slow_channels(5, 5, 1 << 20, &[1024]);
    assert_eq!(ids, [(0, 1024)]);
    // Each bin count is judged on its own.
    let (_, ids) = with_slow_channels(5, 5, 1 << 20, &[1024, 16384]);
    assert_eq!(ids, [(0, 1024)]);
    // A slow channel spread over many segments costs a remote reader requests for each one. Its level is negligible
    // next to the fast channel, so it is kept.
    let (r, ids) = with_slow_channels(1, 100, 10_000, &[1024]);
    assert!(r.segments().len() >= 10);
    assert_eq!(ids, [(0, 1024), (1, 1024)]);
}

#[test]
fn writer_refuses_bad_input() {
    let ch = [numeric_channel("a", None), can_channel("c")];
    let mut w = Writer::new(vec![], &ch, &WriterOptions::default()).unwrap();
    w.push(0, 10.0, 1.0).unwrap();
    assert!(w.push(0, 9.0, 1.0).is_err());
    assert!(w.push(0, f64::NAN, 1.0).is_err());
    assert!(w.push(1, 11.0, 1.0).is_err());
    w.commit().unwrap();
    assert!(w.push(1, 9.5, 0.0).is_err());
    let long = CanFrame {
        id: 1,
        bus: 0,
        flags: 0,
        data: vec![0; 9],
    };
    assert!(w.push_can(1, 12.0, &long).is_err());
    let big = CanFrame {
        id: 1 << 29,
        bus: 0,
        flags: 0,
        data: vec![],
    };
    assert!(w.push_can(1, 12.0, &big).is_err());
    assert!(Writer::new(
        vec![],
        &[numeric_channel("a", None), numeric_channel("a", None)],
        &WriterOptions::default()
    )
    .is_err());
}

/// Fails every write once `left` bytes have been written.
struct Breaks {
    left: usize,
}

impl std::io::Write for Breaks {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        if b.len() > self.left {
            return Err(std::io::Error::other("disk full"));
        }
        self.left -= b.len();
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn writer_stops_after_a_write_error() {
    let ch = [numeric_channel("a", None)];
    let opts = WriterOptions {
        segment_samples: 10,
        ..Default::default()
    };
    let mut w = Writer::new(Breaks { left: 400 }, &ch, &opts).unwrap();
    let mut failed = false;
    for i in 0..1000 {
        if w.push(0, i as f64, i as f64).is_err() {
            failed = true;
            break;
        }
    }
    assert!(failed);
    let e = w.push(0, 2000.0, 0.0).unwrap_err().to_string();
    assert!(e.contains("earlier write error"), "{e}");
    assert!(w.commit().is_err());
    assert!(w.finish().is_err());
}

#[test]
fn auto_commit_waits_for_enough_samples_below_the_horizon() {
    let ch = [numeric_channel("fast", None), numeric_channel("slow", None)];
    let opts = WriterOptions {
        segment_samples: 1000,
        ..Default::default()
    };
    let mut w = Writer::new(vec![], &ch, &opts).unwrap();
    // The slow channel lags far behind: every push of the fast one is over the threshold, but only a few samples
    // lie within the time both channels reached, so no tiny segments may be written.
    w.push(1, 0.0, 0.0).unwrap();
    for i in 0..5000 {
        w.push(0, i as f64 / 1000.0, 0.0).unwrap();
    }
    for i in 1..=5 {
        w.push(1, i as f64, 0.0).unwrap();
    }
    let r = Reader::open(Bytes(w.finish().unwrap())).unwrap();
    assert!(r.segments().len() <= 6, "{} segments", r.segments().len());
}

#[test]
fn a_catalog_with_its_hint_and_no_commit_verifies() {
    let ch = [numeric_channel("a", None)];
    let w = Writer::new(vec![], &ch, &WriterOptions::default()).unwrap();
    let file = w.finish().unwrap();
    let at = file
        .windows(HINT.len())
        .position(|x| x == HINT.as_bytes())
        .unwrap();
    let head = file[..at + HINT.len()].to_vec();
    let r = Reader::open(Bytes(head.clone())).unwrap();
    assert_eq!(r.ignored_tail(), 0);
    assert!(verify(Bytes(head)).ok());
}

#[test]
fn a_damaged_footer_is_an_error_not_an_older_commit() {
    let (mut file, _) = sample(1000);
    // The root block sits just before the 40-byte footer; break a byte inside it.
    let n = file.len();
    file[n - 50] ^= 0xff;
    let e = Reader::open(Bytes(file)).err().unwrap().to_string();
    assert!(e.contains("damaged"), "{e}");
}

#[test]
fn stats_mean_survives_huge_values() {
    let ch = [numeric_channel("a", None)];
    let mut w = Writer::new(vec![], &ch, &WriterOptions::default()).unwrap();
    for i in 0..10 {
        w.push(0, i as f64, 1e308).unwrap();
    }
    let r = Reader::open(Bytes(w.finish().unwrap())).unwrap();
    let s = pltx::stats(&r, 0, f64::NEG_INFINITY, f64::INFINITY).unwrap();
    assert_eq!(s.mean, Some(1e308));
}

#[test]
fn stored_overview_matches_a_scan() {
    let (file, _) = sample(1000);
    let path = std::env::temp_dir().join(format!("pltx-ovscan-{}.pltx", std::process::id()));
    std::fs::write(&path, &file).unwrap();
    finalize(&path, false).unwrap();
    let r = Reader::open(Bytes(std::fs::read(&path).unwrap())).unwrap();
    std::fs::remove_file(&path).unwrap();
    // The same recording without an overview: answered by reading every sample.
    let raw = Reader::open(Bytes(file)).unwrap();
    let (lo, hi) = r.span().unwrap();
    for count in [1024, 512, 256, 1] {
        for id in 0..3 {
            let idx = pltx::overview(&r, id, lo, hi, count, false)
                .unwrap()
                .unwrap();
            assert_eq!(idx.source, pltx::OverviewSource::Index);
            let scan = pltx::overview(&raw, id, lo, hi, count, true)
                .unwrap()
                .unwrap();
            assert_eq!(scan.source, pltx::OverviewSource::Scan);
            assert_eq!(
                idx.bins.len(),
                scan.bins.len(),
                "channel {id}, {count} bins"
            );
            for (a, b) in idx.bins.iter().zip(&scan.bins) {
                assert_eq!(a, b);
            }
        }
    }
}

/// Start offsets of the CRC-valid commit blocks in a file.
fn commits(file: &[u8]) -> Vec<usize> {
    (0..file.len().saturating_sub(39))
        .filter(|&i| {
            &file[i + 4..i + 8] == b"CMT3"
                && crc32fast::hash(&file[i + 4..i + 40]).to_le_bytes() == file[i..i + 4]
        })
        .collect()
}

#[test]
fn finalize_keeps_a_damaged_tail_unless_forced() {
    let ch = [numeric_channel("a", None)];
    let opts = WriterOptions {
        segment_samples: 10,
        ..Default::default()
    };
    let mut w = Writer::new(vec![], &ch, &opts).unwrap();
    for i in 0..1000 {
        w.push(0, i as f64, i as f64).unwrap();
    }
    let file = w.finish().unwrap();
    let cs = commits(&file);
    assert_eq!(cs.len(), 100);
    // As a logger leaves it: no root index. Then break the commit of segment 50.
    let mut raw = file[..cs[99] + 40].to_vec();
    raw[cs[50] + 20] ^= 0xff;
    let r = Reader::open(Bytes(raw.clone())).unwrap();
    assert_eq!(r.segments().len(), 50);
    assert!(!verify(Bytes(raw.clone())).ok());
    let path = std::env::temp_dir().join(format!("pltx-damaged-{}.pltx", std::process::id()));
    std::fs::write(&path, &raw).unwrap();
    let e = finalize(&path, false).unwrap_err().to_string();
    assert!(e.contains("intact commit blocks"), "{e}");
    assert_eq!(std::fs::read(&path).unwrap(), raw);
    let forced = pltx::finalize_with(
        &path,
        &pltx::FinalizeOptions {
            force: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(forced.dropped > 0);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn a_damaged_first_commit_opens_in_linear_time() {
    let ch = [numeric_channel("a", None)];
    let opts = WriterOptions {
        segment_samples: 1,
        ..Default::default()
    };
    let mut w = Writer::new(vec![], &ch, &opts).unwrap();
    for i in 0..20_000 {
        w.push(0, i as f64, 0.0).unwrap();
    }
    let file = w.finish().unwrap();
    let cs = commits(&file);
    let mut raw = file[..cs[cs.len() - 1] + 40].to_vec();
    // Segment 0's commit gets a NaN start time with a valid CRC: every chain through it fails a late check.
    let c = cs[0];
    raw[c + 8..c + 16].copy_from_slice(&f64::NAN.to_le_bytes());
    let crc = crc32fast::hash(&raw[c + 4..c + 40]);
    raw[c..c + 4].copy_from_slice(&crc.to_le_bytes());
    let t = std::time::Instant::now();
    let _ = Reader::open(Bytes(raw));
    assert!(t.elapsed().as_secs() < 5, "{:?}", t.elapsed());
}

#[test]
fn enum_rules_are_enforced_on_write() {
    use pltx::serde_json::json;
    let o = WriterOptions::default();
    assert!(Writer::new(
        vec![],
        &[json!({"name": "e", "enum": [[0, "a"], [0, "b"]]})],
        &o
    )
    .is_err());
    assert!(Writer::new(
        vec![],
        &[json!({"name": "c", "kind": "can", "enum": [[1, "x"]]})],
        &o
    )
    .is_err());
    assert!(Writer::new(
        vec![],
        &[json!({"name": "e", "enum": [[0, "a"], [1, "b"]]})],
        &o
    )
    .is_ok());
}

#[test]
fn writer_checks_meta_and_text_marks() {
    use serde_json::{json, Value};
    let ok =
        |c: Value| Writer::new(vec![], c.as_array().unwrap(), &WriterOptions::default()).is_ok();
    assert!(ok(
        json!([{"name": "a", "meta": {"rig": "2"}}, {"name": "n", "text": true}])
    ));
    assert!(!ok(
        json!([{"name": "a"}, {"name": "b", "meta": {"rig": "2"}}])
    ));
    assert!(!ok(json!([{"name": "a", "meta": {"rig": 2}}])));
    assert!(!ok(json!([{"name": "a", "meta": {"": "x"}}])));
    assert!(!ok(json!([{"name": "a", "meta": "x"}])));
    assert!(!ok(json!([{"name": "n", "text": 1}])));
    assert!(!ok(json!([{"name": "n", "text": true, "kind": "can"}])));
    assert!(!ok(
        json!([{"name": "n", "text": true, "enum": [[0, "x"]]}])
    ));
}

#[test]
fn tolerance_percent_rounds_within_its_limit_and_is_recorded() {
    use pltx::serde_json::json;
    let channels = [
        numeric_channel("temp", None),
        numeric_channel("count", None),
        json!({"name": "state", "enum": [[0.5, "half"]]}),
        json!({"name": "note", "text": true}),
        can_channel("can0"),
    ];
    let n = 5000;
    let noise = |i: usize| ((i as u64 * 2654435761) % 10007) as f64 / 10007.0;
    let t: Vec<f64> = (0..n).map(|i| T0 + i as f64 / 1000.0).collect();
    let temp: Vec<f64> = (0..n).map(|i| 65.0 + noise(i)).collect();
    let count: Vec<f64> = (0..n).map(|i| 1e6 + i as f64).collect();
    let state: Vec<f64> = (0..n).map(|i| noise(i / 100)).collect();
    let file = |tolerance_percent| {
        let opts = WriterOptions {
            tolerance_percent,
            ..Default::default()
        };
        let mut w = Writer::new(vec![], &channels, &opts)?;
        w.push_many(0, &t, &temp)?;
        w.push_many(1, &t, &count)?;
        w.push_many(2, &t, &state)?;
        w.push_many(3, &[T0; 3], &[0.1, 0.77, 0.0])?;
        w.push_can(4, T0, &frame(3))?;
        w.finish()
    };
    let read = |f: &[u8], id| {
        let r = Reader::open(Bytes(f.to_vec())).unwrap();
        r.read(id, T0, T0 + 10.0).unwrap()
    };
    let exact = file(None).unwrap();
    let small = file(Some(0.1)).unwrap();
    let r = Reader::open(Bytes(exact.clone())).unwrap();
    assert_eq!(r.tolerance_percent(), None);
    assert!(r.channels()[0].json.get("tolerance_percent").is_none());
    assert_eq!(read(&exact, 0).1, temp);
    let r = Reader::open(Bytes(small.clone())).unwrap();
    assert_eq!(r.tolerance_percent(), Some(0.1));
    assert!(verify(Bytes(small.clone())).ok());
    assert!(small.len() < exact.len() * 2 / 3);
    let (times, v) = read(&small, 0);
    assert_eq!(times, t);
    assert!(v != temp && v.iter().zip(&temp).all(|(a, b)| (a - b).abs() <= 0.001));
    assert_eq!(read(&small, 1).1, count);
    assert_eq!(read(&small, 2).1, state);
    assert_eq!(read(&small, 3).1, [0.1, 0.77, 0.0]);
    for bad in [0.0, -0.1, 1.01, f64::NAN, f64::INFINITY] {
        assert!(file(Some(bad)).is_err(), "{bad}");
    }
}

#[test]
fn rounded_values_are_not_rounded_again() {
    use pltx::serde_json::json;
    let marked = |mark: serde_json::Value, tolerance_percent| {
        let c = [
            json!({"name": "a", "tolerance_percent": mark}),
            numeric_channel("b", None),
        ];
        let opts = WriterOptions {
            tolerance_percent,
            ..Default::default()
        };
        Writer::new(vec![], &c, &opts).and_then(|w| w.finish())
    };
    // A copied catalog keeps its mark, and the writer then rounds nothing.
    let f = marked(0.5.into(), None).unwrap();
    assert_eq!(
        Reader::open(Bytes(f)).unwrap().tolerance_percent(),
        Some(0.5)
    );
    assert!(marked(0.5.into(), Some(0.1)).is_err());
    assert!(marked("0.5%".into(), None).is_err() && marked((-1).into(), None).is_err());
    let second = [
        numeric_channel("a", None),
        json!({"name": "b", "tolerance_percent": 0.1}),
    ];
    assert!(Writer::new(vec![], &second, &WriterOptions::default()).is_err());
}
