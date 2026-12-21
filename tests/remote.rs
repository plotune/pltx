#![cfg(feature = "remote")]
mod common;

use common::*;
use pltx::remote::Http;
use pltx::{Bytes, Reader, Source};

#[test]
fn http_reads_match_local_reads() {
    let (file, _) = sample(6, 2000, 100.0, true);
    let (url, _) = serve(file.clone(), Mode::Range);
    let local = Reader::open(Bytes(file)).unwrap();
    let remote = Reader::open(Http::open(&url).unwrap()).unwrap();
    assert_eq!(local.segments(), remote.segments());
    for id in 0..3 {
        for (a, b) in [
            (f64::MIN, f64::MAX),
            (1767225610.0, 1767225633.3),
            (1767225600.0, 1767225600.0),
        ] {
            assert_eq!(
                local.read(id, a, b).unwrap(),
                remote.read(id, a, b).unwrap()
            );
        }
    }
    assert_eq!(
        local.read_can(3, f64::MIN, f64::MAX).unwrap(),
        remote.read_can(3, f64::MIN, f64::MAX).unwrap()
    );
    let rep = pltx::verify(Http::open(&url).unwrap());
    assert!(rep.ok(), "{:?}", rep.problems);
}

#[test]
fn server_without_ranges_is_refused() {
    let (file, _) = sample(2, 500, 100.0, true);
    let (url, _) = serve(file, Mode::NoRange);
    let e = Http::open(&url).err().unwrap().to_string();
    assert!(e.contains("ignored the byte range"), "{e}");
    assert!(!e.contains("secret123"), "{e}");
}

#[test]
fn changed_file_is_detected() {
    // Large enough that reads go past the first 64 KiB.
    let (file, _) = sample(12, 4000, 100.0, true);
    assert!(file.len() > 200_000);
    let (url, _) = serve(file, Mode::Changing);
    let h = Http::open(&url).unwrap();
    let e = h.read_at(150_000, 100).err().unwrap().to_string();
    assert!(e.contains("changed while it was being read"), "{e}");
    assert!(!e.contains("secret123"), "{e}");
}
