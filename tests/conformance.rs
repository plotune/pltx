//! Builds the files in conformance/ and checks that the reader gives the expected results.
//! Regenerate with: PLTX_WRITE_CONFORMANCE=1 cargo test --test conformance
mod common;

use common::*;
use pltx::{Bytes, Kind, Reader};
use serde_json::{json, Value};
use std::path::PathBuf;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Every channel's samples, as JSON: numbers as [t, v], CAN as [t, id, bus, flags, hex].
fn dump(r: &Reader<Bytes>) -> std::io::Result<Value> {
    let mut out = serde_json::Map::new();
    for (i, c) in r.channels().iter().enumerate() {
        let rows: Vec<Value> = match c.kind {
            Kind::Numeric => {
                let (t, v) = r.read(i, f64::MIN, f64::MAX)?;
                // JSON has no infinities or NaN: those are written as strings.
                let val = |v: f64| {
                    if v.is_finite() {
                        json!(v)
                    } else if v.is_nan() {
                        json!("NaN")
                    } else if v > 0.0 {
                        json!("Infinity")
                    } else {
                        json!("-Infinity")
                    }
                };
                t.iter().zip(&v).map(|(t, v)| json!([t, val(*v)])).collect()
            }
            Kind::Can => r
                .read_can(i, f64::MIN, f64::MAX)?
                .iter()
                .map(|(t, f)| json!([t, f.id, f.bus, f.flags, hex(&f.data)]))
                .collect(),
        };
        out.insert(c.name.clone(), Value::Array(rows));
    }
    Ok(Value::Object(out))
}

fn numeric() -> Vec<u8> {
    let cat = json!([
        {"name": "temperature", "unit": "degC", "created": 1767225600.0, "description": "Synthetic ramp"},
        {"name": "state", "enum": [[0, "Idle"], [1, "Run"], [2, "Fault"]]},
        {"name": "pressure", "unit": "bar"},
        {"name": "flag"}
    ]);
    // 100 bytes of filler between the catalog and the first block: readers must ignore them.
    let mut g = Gen::new(&cat, 100);
    g.page = 16;
    let t0 = 1767225600.0;
    for s in 0..2 {
        let t: Vec<f64> = (0..40).map(|i| t0 + (s * 40 + i) as f64 * 0.25).collect();
        g.segment(&[
            Series {
                channel: 0,
                times: t.clone(),
                data: Data::Num(t.iter().map(|x| 20.0 + (x - t0) * 0.125).collect()),
                tcodec: Codec::D,
                vcodec: Codec::Z,
            },
            Series {
                channel: 1,
                times: t.clone(),
                data: Data::Num((0..40).map(|i| ((s * 40 + i) / 30) as f64).collect()),
                tcodec: Codec::Z,
                vcodec: Codec::I,
            },
            Series {
                channel: 2,
                times: t.iter().step_by(4).copied().collect(),
                data: Data::Num(vec![1.5; 10]),
                tcodec: Codec::R,
                vcodec: Codec::C,
            },
            Series {
                channel: 3,
                times: vec![t[0]; 3],
                data: Data::Num(vec![0.0, f64::INFINITY, -0.0]),
                tcodec: Codec::C,
                vcodec: Codec::R,
            },
        ]);
    }
    g.finish(true, &[])
}

fn can() -> Vec<u8> {
    let cat = json!([{"name": "bus", "kind": "can", "description": "Classic and FD frames"}]);
    let mut g = Gen::new(&cat, 0);
    g.page = 8;
    let frames: Vec<Frame> = (0..20u32)
        .map(|i| {
            let fd = i % 3 == 0;
            let len = if fd {
                [12, 16, 64][(i % 9 / 3) as usize]
            } else {
                (i % 9) as usize
            };
            let id = if i % 5 == 0 {
                0x18DA_F110 + (i % 4)
            } else {
                0x100 + i
            };
            let flags = (fd as u8) << 1 | ((id > 0x7ff) as u8) << 2 | (i % 2) as u8;
            (
                id,
                (i % 2) as u16,
                flags,
                (0..len).map(|k| (k as u32 * 7 + i) as u8).collect(),
            )
        })
        .collect();
    let t: Vec<f64> = (0..20).map(|i| 10.0 + i as f64 * 0.001).collect();
    // First segment: frames that fit F; second: Z and R.
    let same: Vec<Frame> = (0..8u32)
        .map(|i| (0x200 + i, 0, 0, vec![i as u8; 8]))
        .collect();
    g.segment(&[Series {
        channel: 0,
        times: (0..8).map(|i| 9.0 + i as f64 * 0.01).collect(),
        data: Data::Can(same),
        tcodec: Codec::D,
        vcodec: Codec::F,
    }]);
    g.segment(&[Series {
        channel: 0,
        times: t,
        data: Data::Can(frames),
        tcodec: Codec::R,
        vcodec: Codec::Z,
    }]);
    g.finish(false, &[])
}

fn unfinished() -> Vec<u8> {
    let cat = json!([{"name": "x", "unit": "m"}]);
    let mut g = Gen::new(&cat, 0);
    for s in 0..3 {
        let t: Vec<f64> = (0..10).map(|i| (s * 10 + i) as f64).collect();
        g.segment(&[Series {
            channel: 0,
            times: t.clone(),
            data: Data::Num(t.iter().map(|x| x * x).collect()),
            tcodec: Codec::R,
            vcodec: Codec::R,
        }]);
    }
    let mut b = g.out;
    b.extend([0x52, 0x00, 0x11, 0x22, 0x33]); // the start of a page that was never committed
    b
}

fn overview() -> Vec<u8> {
    let cat = json!([{"name": "wave"}]);
    let mut g = Gen::new(&cat, 0);
    g.page = 512;
    let t: Vec<f64> = (0..1200).map(|i| i as f64 * 0.025).collect();
    let v: Vec<f64> = t
        .iter()
        .map(|x| ((x * 2.0).sin() * 100.0).round())
        .collect();
    g.segment(&[Series {
        channel: 0,
        times: t.clone(),
        data: Data::Num(v.clone()),
        tcodec: Codec::D,
        vcodec: Codec::I,
    }]);
    let (ot, ov) = overview_points(&t, &v, t[0], t[1199], 1024);
    g.finish(false, &[(0, 1024, ot, ov)])
}

fn invalid() -> Vec<(&'static str, Vec<u8>, &'static str)> {
    let good = unfinished();
    let mut crc = numeric();
    let at = crc.len() / 3;
    crc[at] ^= 0x01;
    let mut v2 = b"PLTX\x02\x00".to_vec();
    v2.extend([0u8; 58]);
    let mut v4 = b"PLTX\x04\x00\x00\x00".to_vec();
    v4.extend([0u8; 56]);
    let catalog_only =
        good[..12 + u32::from_le_bytes(good[8..12].try_into().unwrap()) as usize].to_vec();
    vec![
        (
            "invalid-checksum.pltx",
            crc,
            "a flipped bit inside a block: reading or verifying must fail with a checksum error",
        ),
        (
            "invalid-revision-2.pltx",
            v2,
            "a revision 2 header (Plotune Desk 1.x): must fail and say so",
        ),
        (
            "invalid-revision-4.pltx",
            v4,
            "an unknown revision: must fail",
        ),
        (
            "catalog-only.pltx",
            catalog_only,
            "header and catalog, nothing committed: valid, no samples",
        ),
    ]
}

#[test]
fn conformance_files() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("conformance");
    let write = std::env::var_os("PLTX_WRITE_CONFORMANCE").is_some();
    let valid = [
        ("numeric.pltx", numeric()),
        ("can.pltx", can()),
        ("unfinished.pltx", unfinished()),
        ("overview.pltx", overview()),
    ];
    for (name, bytes) in &valid {
        let r = Reader::open(Bytes(bytes.clone())).unwrap();
        let expected = json!({
            "finalized": r.is_finalized(),
            "ignored_tail_bytes": r.ignored_tail(),
            "channels": r.channels().iter().map(|c| c.json.clone()).collect::<Vec<_>>(),
            "samples": dump(&r).unwrap(),
        });
        let rep = pltx::verify(Bytes(bytes.clone()));
        assert!(
            rep.ok() || r.ignored_tail() > 0,
            "{name}: {:?}",
            rep.problems
        );
        let json_name = name.replace(".pltx", ".json");
        if write {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(name), bytes).unwrap();
            std::fs::write(
                dir.join(&json_name),
                serde_json::to_string_pretty(&expected).unwrap() + "\n",
            )
            .unwrap();
        } else {
            assert_eq!(
                &std::fs::read(dir.join(name)).unwrap(),
                bytes,
                "{name} differs from the generator"
            );
            // Compare text: parsing floats back can differ by one unit in the last place between serde_json builds.
            let want = std::fs::read_to_string(dir.join(&json_name)).unwrap();
            assert!(
                want == serde_json::to_string_pretty(&expected).unwrap() + "\n",
                "{name}: results differ from {json_name}"
            );
        }
    }
    for (name, bytes, _) in invalid() {
        let res =
            Reader::open(Bytes(bytes.clone())).and_then(|r| dump(&r).map(|_| r.segments().len()));
        match name {
            "catalog-only.pltx" => assert_eq!(res.unwrap(), 0),
            "invalid-checksum.pltx" => {
                assert!(res.is_err());
                assert!(!pltx::verify(Bytes(bytes.clone())).ok());
            }
            _ => assert!(res.is_err(), "{name}"),
        }
        if write {
            std::fs::write(dir.join(name), &bytes).unwrap();
        } else {
            assert_eq!(
                std::fs::read(dir.join(name)).unwrap(),
                bytes,
                "{name} differs from the generator"
            );
        }
    }
}
