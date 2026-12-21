mod common;

use common::*;
use pltx::{verify, Bytes, Kind, Reader};

const T0: f64 = 1767225600.0;

#[test]
fn reads_every_codec() {
    let (file, _) = sample(5, 1200, 100.0, true);
    let r = Reader::open(Bytes(file)).unwrap();
    assert!(r.is_finalized());
    assert!(r.has_directory_copy());
    assert_eq!(r.channels().len(), 4);
    assert_eq!(r.channels()[3].kind, Kind::Can);
    assert_eq!(
        r.channels()[1].labels,
        vec![(0.0, "Off".to_string()), (1.0, "On".to_string())]
    );
    assert_eq!(r.created(), Some(T0));
    let (a, b) = r.span().unwrap();
    assert_eq!(a, T0);
    assert_eq!(b, T0 + 5999.0 / 100.0);
    let (t, v) = r.read(0, a, b).unwrap();
    assert_eq!(t.len(), 6000);
    for (i, (t, v)) in t.iter().zip(&v).enumerate() {
        assert_eq!(*t, T0 + i as f64 / 100.0);
        assert_eq!(v.to_bits(), (((t - T0) * 0.5).sin() * 3.0).to_bits());
    }
    let (_, c) = r.read(1, a, b).unwrap();
    assert!(c.iter().enumerate().all(|(i, x)| *x == (i % 1000) as f64));
    let (_, k) = r.read(2, a, b).unwrap();
    assert!(k.iter().all(|x| *x == 2.5));
    let can = r.read_can(3, a, b).unwrap();
    assert_eq!(can.len(), 600);
    assert_eq!(can[4].1.data, vec![4u8; 8]);
    assert_eq!(can[5].1.data, vec![5u8; 12]);
    assert_eq!(can[5].1.id, 0x102);
    assert_eq!(can[5].1.bus, 1);
}

#[test]
fn windows_are_inclusive() {
    let (file, _) = sample(3, 1000, 100.0, true);
    let r = Reader::open(Bytes(file)).unwrap();
    let a = T0 + 9.99;
    let b = T0 + 10.01;
    let (t, _) = r.read(0, a, b).unwrap();
    assert_eq!(
        t,
        vec![T0 + 999.0 / 100.0, T0 + 1000.0 / 100.0, T0 + 1001.0 / 100.0]
    );
    assert_eq!(r.count(0, a, b).unwrap(), 3);
    assert_eq!(r.count(0, T0, T0 + 100.0).unwrap(), 3000);
}

#[test]
fn unfinished_and_finalized_read_the_same() {
    let (done, _) = sample(4, 800, 50.0, true);
    let (open, _) = sample(4, 800, 50.0, false);
    let mut cut = open.clone();
    cut.extend([1, 2, 3, 4, 5, 6, 7]); // a half-written page
    let a = Reader::open(Bytes(done)).unwrap();
    let warned = std::cell::Cell::new(false);
    let b = Reader::open_with(
        Bytes(cut),
        &pltx::Options {
            warn: &|_| warned.set(true),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(warned.get());
    assert!(!b.is_finalized());
    assert_eq!(b.ignored_tail(), 7);
    for id in 0..3 {
        assert_eq!(
            a.read(id, T0, T0 + 1e3).unwrap(),
            b.read(id, T0, T0 + 1e3).unwrap()
        );
    }
    assert_eq!(
        a.read_can(3, T0, T0 + 1e3).unwrap(),
        b.read_can(3, T0, T0 + 1e3).unwrap()
    );
    // live_since skips old segments
    let c = Reader::open_with(
        Bytes(open),
        &pltx::Options {
            live_since: T0 + 40.0,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(c.segments().len(), 2);
    assert!(c.read(0, T0, T0 + 1.0).is_err());
}

#[test]
fn finalize_adds_root_and_matches() {
    let (open, _) = sample(6, 700, 70.0, false);
    let dir = std::env::temp_dir().join(format!("pltx-fin-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.pltx");
    let mut cut = open.clone();
    cut.extend(vec![9u8; 333]);
    std::fs::write(&path, &cut).unwrap();
    let dry = pltx::finalize(&path, true).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), cut);
    let done = pltx::finalize(&path, false).unwrap();
    assert_eq!(dry, done);
    assert_eq!(done.dropped, 333);
    assert!(done.directory_copy);
    let again = pltx::finalize(&path, false).unwrap();
    assert!(again.already);
    let a = Reader::open(pltx::LocalFile::open(&path).unwrap()).unwrap();
    let b = Reader::open(Bytes(open)).unwrap();
    assert!(a.is_finalized());
    assert_eq!(a.segments(), b.segments());
    assert_eq!(
        a.read(0, T0, T0 + 1e3).unwrap(),
        b.read(0, T0, T0 + 1e3).unwrap()
    );
    let rep = verify(pltx::LocalFile::open(&path).unwrap());
    assert!(rep.ok(), "{:?}", rep.problems);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn revision_errors_are_clear() {
    let mut v2 = b"PLTX\x02\x01".to_vec();
    v2.extend([0; 60]);
    let e = Reader::open(Bytes(v2)).err().unwrap().to_string();
    assert!(e.contains("revision 2") && e.contains("Desk 1.x"), "{e}");
    let mut v9 = b"PLTX\x09\0\0\0".to_vec();
    v9.extend([0; 60]);
    let e = Reader::open(Bytes(v9)).err().unwrap().to_string();
    assert!(e.contains("unsupported PLTX revision 9"), "{e}");
    let e = Reader::open(Bytes(b"PK\x03\x04 not pltx at all......".to_vec()))
        .err()
        .unwrap()
        .to_string();
    assert!(e.contains("not a PLTX file"), "{e}");
}

#[test]
fn verify_accepts_valid_and_reports_damage() {
    let (file, _) = sample(3, 900, 90.0, true);
    let rep = verify(Bytes(file.clone()));
    assert!(rep.ok(), "{:?}", rep.problems);
    assert_eq!(rep.segments, 3);
    // Damage a byte inside a page in the middle of the file.
    let mut bad = file;
    let at = bad.len() / 2;
    bad[at] ^= 0x40;
    let rep = verify(Bytes(bad));
    assert!(!rep.ok());
}

/// Read everything a file offers. Errors are fine; panics and wrong data are not.
fn read_all(b: Vec<u8>) -> Result<Vec<(Vec<f64>, Vec<f64>)>, std::io::Error> {
    let r = Reader::open(Bytes(b))?;
    let mut out = vec![];
    for id in 0..3 {
        out.push(r.read(id, f64::MIN, f64::MAX)?);
    }
    let can = r.read_can(3, f64::MIN, f64::MAX)?;
    out.push((
        can.iter().map(|x| x.0).collect(),
        can.iter().map(|x| x.1.data.len() as f64).collect(),
    ));
    Ok(out)
}

#[test]
fn truncation_never_panics_or_lies() {
    let (file, _) = sample(3, 300, 30.0, true);
    let full = read_all(file.clone()).unwrap();
    for n in 0..file.len() {
        if let Ok(got) = read_all(file[..n].to_vec()) {
            // A truncated file can only give whole committed segments: a prefix of every channel.
            for (g, f) in got.iter().zip(&full) {
                assert!(g.0.len() <= f.0.len());
                assert_eq!(g.0[..], f.0[..g.0.len()], "cut at {n}");
                assert_eq!(g.1[..], f.1[..g.1.len()], "cut at {n}");
            }
        }
    }
}

#[test]
fn corruption_never_panics_or_lies() {
    let (file, _) = sample(3, 300, 30.0, true);
    let full = read_all(file.clone()).unwrap();
    let mut seed = 0x1234_5678_9abc_def0u64;
    let mut rnd = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut silent = 0;
    for _ in 0..20000 {
        let mut b = file.clone();
        let at = (rnd() % b.len() as u64) as usize;
        b[at] ^= 1 << (rnd() % 8);
        if let Ok(got) = read_all(b) {
            // The only harmless flips are in ignored bytes (the catalog gap) or bits no reader looks at.
            if got != full {
                silent += 1;
                eprintln!("silent change at byte {at}");
            }
        }
    }
    assert_eq!(silent, 0);
}
