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
