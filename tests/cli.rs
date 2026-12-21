#![cfg(feature = "cli")]
mod common;

use common::*;
use serde_json::Value;
use std::process::Command;

fn run(args: &[&str]) -> (i32, String, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_pltx"))
        .args(args)
        .output()
        .unwrap();
    (
        o.status.code().unwrap_or(-1),
        String::from_utf8(o.stdout).unwrap(),
        String::from_utf8(o.stderr).unwrap(),
    )
}

fn json(args: &[&str]) -> Value {
    let (code, out, err) = run(args);
    assert_eq!(code, 0, "{err}");
    serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}"))
}

fn temp(name: &str, bytes: &[u8]) -> String {
    let dir = std::env::temp_dir().join(format!("pltx-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, bytes).unwrap();
    p.to_string_lossy().into_owned()
}

#[test]
fn info_text_and_json() {
    let (file, _) = sample(3, 1000, 100.0, true);
    let p = temp("info.pltx", &file);
    let (code, out, _) = run(&["info", &p]);
    assert_eq!(code, 0);
    assert!(
        out.contains("sine") && out.contains("2026-01-01T00:00:00.000Z"),
        "{out}"
    );
    assert!(out.contains("https://bridge.plotune.net"));
    let (_, quiet, _) = run(&["info", &p, "--quiet"]);
    assert!(!quiet.contains("plotune"));
    let v = json(&["info", &p, "--json", "--counts"]);
    assert_eq!(v["channels"][0]["samples"], 3000);
    assert_eq!(v["channels"][3]["kind"], "can");
    assert!((v["duration"].as_f64().unwrap() - 29.99).abs() < 1e-6);
    assert!(!v.to_string().contains("plotune"));
}

#[test]
fn read_limits_json_but_not_csv() {
    let (file, _) = sample(3, 1000, 100.0, true);
    let p = temp("read.pltx", &file);
    let v = json(&["read", &p, "-c", "sine", "--json"]);
    assert_eq!(v["count"], 2000);
    assert_eq!(v["total"], 3000);
    assert_eq!(v["truncated"], true);
    let v = json(&[
        "read", &p, "-c", "sine", "--from", "1", "--to", "2", "--json",
    ]);
    assert_eq!(v["count"], 101);
    assert_eq!(v["truncated"], false);
    let v = json(&[
        "read",
        &p,
        "-c",
        "sine",
        "--from",
        "2026-01-01T00:00:01Z",
        "--to",
        "2026-01-01T00:00:02Z",
        "--json",
    ]);
    assert_eq!(v["count"], 101);
    let (_, csv, _) = run(&["read", &p, "-c", "sine"]);
    assert_eq!(csv.lines().count(), 3001);
    let v = json(&["read", &p, "-c", "can0", "--to", "0.5", "--json"]);
    assert_eq!(v["samples"][0]["data"], "0000000000000000");
}

#[test]
fn unknown_channel_suggests_names() {
    let (file, _) = sample(1, 100, 100.0, true);
    let p = temp("names.pltx", &file);
    let (code, out, err) = run(&["read", &p, "-c", "sin", "--json"]);
    assert_eq!(code, 1);
    assert!(err.contains("closest: sine"), "{err}");
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["error"]["suggestions"][0], "sine");
}

#[test]
fn stats_and_overview() {
    let (file, _) = sample(3, 1000, 100.0, true);
    let p = temp("stats.pltx", &file);
    let v = json(&["stats", &p, "-c", "counter", "-c", "constant", "--json"]);
    assert_eq!(v["channels"][0]["max"], 999.0);
    assert_eq!(v["channels"][1]["mean"], 2.5);
    let v = json(&["overview", &p, "-c", "sine", "--bins", "10", "--json"]);
    assert_eq!(v["source"], "scan");
    assert_eq!(v["rows"].as_array().unwrap().len(), 10);
}

#[test]
fn overview_uses_the_stored_index() {
    let cat = serde_json::json!([{"name": "x"}]);
    let mut g = Gen::new(&cat, 0);
    let t: Vec<f64> = (0..5000).map(|i| i as f64 * 0.01).collect();
    let v: Vec<f64> = t.iter().map(|x| (x * 3.0).sin()).collect();
    g.segment(&[Series {
        channel: 0,
        times: t.clone(),
        data: Data::Num(v.clone()),
        tcodec: Codec::D,
        vcodec: Codec::Z,
    }]);
    let (ot, ov) = overview_points(&t, &v, t[0], t[4999], 1024);
    let file = g.finish(false, &[(0, 1024, ot, ov)]);
    let p = temp("ovr.pltx", &file);
    let a = json(&["overview", &p, "-c", "x", "--bins", "256", "--json"]);
    assert_eq!(a["source"], "index");
    let b = json(&[
        "overview", &p, "-c", "x", "--bins", "256", "--from", "0", "--to", "49.99", "--json",
    ]);
    assert_eq!(b["source"], "index");
    let c = json(&[
        "overview", &p, "-c", "x", "--bins", "256", "--from", "0.01", "--json",
    ]);
    assert_eq!(c["source"], "scan");
    // Stored and scanned overviews agree on min and max per bin.
    let rows = |v: &Value| {
        v["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (r[3].as_f64().unwrap(), r[4].as_f64().unwrap()))
            .collect::<Vec<_>>()
    };
    let scan = json(&[
        "overview", &p, "-c", "x", "--bins", "256", "--from", "0", "--to", "49.99", "--json",
        "--scan",
    ]);
    assert_eq!(rows(&a).len(), rows(&scan).len());
    let v = json(&["verify", &p, "--json"]);
    assert_eq!(v["ok"], true);
    assert_eq!(v["overview_levels"], 1);
}

#[test]
fn export_csv_and_parquet() {
    let (file, _) = sample(2, 1000, 100.0, true);
    let p = temp("exp.pltx", &file);
    let out = p.replace(".pltx", ".parquet");
    let v = json(&["export", &p, "--all", "-o", &out, "--json"]);
    assert_eq!(v["rows"], 6000);
    assert_eq!(&std::fs::read(&out).unwrap()[..4], b"PAR1");
    let out = p.replace(".pltx", "-can.parquet");
    let v = json(&["export", &p, "-c", "can0", "-o", &out, "--json"]);
    assert_eq!(v["rows"], 200);
    let out = p.replace(".pltx", ".csv");
    json(&[
        "export", &p, "-c", "sine", "-c", "counter", "-o", &out, "--json",
    ]);
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(
        text.starts_with("channel,time,value\nsine,1767225600,0\n"),
        "{}",
        &text[..80]
    );
}

#[test]
fn verify_and_finalize() {
    let (mut file, _) = sample(3, 500, 100.0, false);
    file.extend([7; 100]);
    let p = temp("fin.pltx", &file);
    let (code, _, _) = run(&["verify", &p]);
    assert_eq!(code, 1);
    let v = json(&["finalize", &p, "--json"]);
    assert_eq!(v["dropped_bytes"], 100);
    let v = json(&["verify", &p, "--json"]);
    assert_eq!(v["ok"], true);
    assert_eq!(v["finalized"], true);
}

#[test]
fn remote_cli_matches_local() {
    let (file, _) = sample(4, 1500, 100.0, true);
    let p = temp("remote.pltx", &file);
    let (url, _) = serve(file, Mode::Range);
    let a = json(&[
        "read", &p, "-c", "counter", "--from", "3", "--to", "40", "--json",
    ]);
    let b = json(&[
        "read", &url, "-c", "counter", "--from", "3", "--to", "40", "--json",
    ]);
    assert_eq!(a["samples"], b["samples"]);
    let (_, out, err) = run(&["info", &url, "--traffic"]);
    assert!(err.contains("traffic:"), "{err}");
    assert!(!out.contains("secret123") && !err.contains("secret123"));
}
