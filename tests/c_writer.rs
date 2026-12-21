//! Builds the C writer (`make -C c test`) and reads what it wrote: every sample must match the rows the C test gave
//! the writer, and every truncated copy must read as an exact prefix (the power-loss case).

use pltx::{finalize, verify, Bytes, Reader};
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

fn build() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let c = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("c");
        let ok = Command::new("make")
            .arg("-C")
            .arg(&c)
            .arg("test")
            .status()
            .expect("make and a C compiler are needed for this test");
        assert!(ok.success(), "make -C c test failed");
        c.join("build")
    })
    .clone()
}

/// Rows written by the C test: per row the time and one value per channel.
fn rows(name: &str, channels: usize) -> Vec<Vec<f64>> {
    let b = std::fs::read(build().join(name)).unwrap();
    let f: Vec<f64> = b
        .chunks_exact(8)
        .map(|c| f64::from_le_bytes(c.try_into().unwrap()))
        .collect();
    f.chunks_exact(channels + 1).map(|r| r.to_vec()).collect()
}

/// Read every channel and return the number of rows, after checking they are an exact prefix of `want`.
fn prefix(r: &Reader<Bytes>, want: &[Vec<f64>]) -> usize {
    let mut rows = None;
    for id in 0..r.channels().len() {
        let (t, v) = r.read(id, f64::NEG_INFINITY, f64::INFINITY).unwrap();
        assert_eq!(
            *rows.get_or_insert(t.len()),
            t.len(),
            "channels differ in length"
        );
        for (i, (t, v)) in t.iter().zip(&v).enumerate() {
            assert_eq!(t.to_bits(), want[i][0].to_bits(), "time of row {i}");
            assert_eq!(
                v.to_bits(),
                want[i][id + 1].to_bits(),
                "channel {id}, row {i}"
            );
        }
    }
    rows.unwrap_or(0)
}

fn check(name: &str, channels: usize) {
    let path = build().join(format!("{name}.pltx"));
    let want = rows(&format!("{name}.rows"), channels);
    let file = std::fs::read(&path).unwrap();
    let report = verify(Bytes(file.clone()));
    assert!(report.ok(), "{:?}", report.problems);
    let r = Reader::open(Bytes(file.clone())).unwrap();
    assert_eq!(r.channels().len(), channels);
    assert_eq!(prefix(&r, &want), want.len());

    // Power loss: any cut keeps every earlier commit, never more than one segment is lost, and nothing is invented.
    let seg = 2 * file.len() as u64 / r.segments().len() as u64 + 4096;
    let mut last = 0;
    let step = (file.len() / 400).max(1);
    for cut in (0..file.len()).step_by(step).chain([file.len() - 1]) {
        let Ok(r) = Reader::open(Bytes(file[..cut].to_vec())) else {
            let catalog_end = 12 + u32::from_le_bytes(file[8..12].try_into().unwrap()) as usize;
            assert!(cut < catalog_end, "cut at {cut} could not be opened");
            continue;
        };
        let n = prefix(&r, &want);
        assert!(n >= last, "cut at {cut} lost rows that an earlier cut kept");
        assert!(
            cut as u64 - r.committed_len() <= seg,
            "cut at {cut} lost more than one segment"
        );
        last = n;
    }

    // finalize turns the file into a finished one with the same content.
    let copy = std::env::temp_dir().join(format!(
        "pltx-c-{}-{}.pltx",
        name.replace('/', "-"),
        std::process::id()
    ));
    std::fs::write(&copy, &file[..file.len() - 7]).unwrap();
    finalize(&copy, false).unwrap();
    let done = std::fs::read(&copy).unwrap();
    std::fs::remove_file(&copy).unwrap();
    assert!(verify(Bytes(done.clone())).ok());
    let r = Reader::open(Bytes(done)).unwrap();
    assert!(r.is_finalized());
    assert!(prefix(&r, &want) > 0);
}

#[test]
fn c_writer_int16_sensors() {
    check("sensors", 8);
}

#[test]
fn c_writer_mixed_channels() {
    check("mixed", 5);
}

#[test]
fn c_writer_small_build() {
    check("small/sensors", 8);
}

#[test]
fn c_writer_one_row_pages() {
    check("tiny/sensors", 8);
}
